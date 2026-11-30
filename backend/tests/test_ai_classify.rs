// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests classification IA v1 (design 2026-11-29-ged-ia-classification) —
//! settings `GED_AI_*`, client `classify_document` (wiremock), hook worker
//! première extraction, API `aiSuggested`. IA mockée PAR test (jamais
//! d'Ollama en test) ; PostgreSQL réel jetable, skip gracieux sans
//! `HUB_TEST_DATABASE_URL`.

mod common;

use std::sync::Arc;

use common::{
    app_router, apply_app_migrations, file_part, fresh_pool, generate_key, grant_domains,
    has_bin, minimal_pdf, mount_meili, multipart_request, request, serve, setup_test_db,
    state_with_jwks, teardown_db, test_config, text_part,
};
use ged_am::settings::GedSettings;
use ged_am::worker::run_once;
use hub_client::state::AppState;
use serde_json::{json, Value};
use sqlx::PgPool;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// id du type seedé `facture` (both, rétention 10 ans) — migration 006.
const SEED_FACTURE: &str = "85b08343-8246-4b7a-a371-a4559e5b5e82";
/// id du type seedé `bulletin_salaire` (applies_to `salarie`) — migration 006.
const SEED_BULLETIN: &str = "20765de9-8f07-4dc3-b91e-90a311edf334";
/// id du type seedé `contrat` (both) — migration 001.
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

/// Task 1 — défauts `GED_AI_*` : OFF par défaut (seul `"1"` active), URL/
/// modèle/timeout/extrait conformes au design ; `GED_AI_ENABLED=1` active.
/// IA v2 (design 2026-11-29-ged-corrections-ia-liste, Task 1) : modèle
/// 7B vision `qwen2.5vl:7b` par défaut + fenêtre texte 8000.
#[test]
fn settings_defaults_ai_off() {
    let d = GedSettings::defaults();
    assert!(!d.ged_ai_enabled);
    assert_eq!(d.ged_ai_url, "http://ai:11434");
    assert_eq!(d.ged_ai_model, "qwen2.5vl:7b");
    assert_eq!(d.ged_ai_timeout_ms, 10_000);
    assert_eq!(d.ged_ai_max_text_bytes, 8_000);
    let on = GedSettings::from_map(&common::map(&[("GED_AI_ENABLED", "1")]));
    assert!(on.ged_ai_enabled);
}

// ---------------------------------------------------------------------------
// Task 2 — classify_document (wiremock, AUCUN Ollama en test)
// ---------------------------------------------------------------------------

/// Contexte IA : DB jetable + Meili/hub simulés (`server`) + serveur IA
/// DÉDIÉ (`ai_server` — miroir test_worker, isolation par test) + router
/// API (tokens chef manager / alice user, habilitations complètes).
struct Ctx {
    state: Arc<AppState>,
    router: axum::Router,
    manager: String,
    user: String,
    ged: Arc<GedSettings>,
    ai_server: MockServer,
    uploads: tempfile::TempDir,
    db_name: String,
}

async fn mount(enabled: bool) -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    mount_meili(&server).await;
    let key = generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let uploads = tempfile::tempdir().expect("tempdir uploads");
    let ai_server = MockServer::start().await;
    let mut cfg = test_config(&server);
    cfg.insert(
        "UPLOADS_DIR".to_string(),
        uploads.path().to_string_lossy().to_string(),
    );
    cfg.insert("MEILI_URL".to_string(), server.uri());
    cfg.insert("GED_AI_URL".to_string(), ai_server.uri());
    if enabled {
        cfg.insert("GED_AI_ENABLED".to_string(), "1".to_string());
    }
    // Settings AVANT le move de cfg (miroir test_worker).
    let ged = Arc::new(GedSettings::from_map(&cfg));
    let state = state_with_jwks(&server, pool, &key, cfg).await;
    // Habilitations complètes (le cloisonnement v2 rend les types « both »
    // invisibles d'un user sans habilitation) + tokens métier.
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    let router = app_router(state.clone());
    Some(Ctx {
        state,
        router,
        manager,
        user,
        ged,
        ai_server,
        uploads,
        db_name: db.name,
    })
}

impl Ctx {
    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// INSERT direct d'un document (type/identité/texte paramétrables) —
/// `classify_document` lit la LIGNE en base : aucun fichier requis.
/// `text = None` = état PRÉ-extraction (`text_content` NULL, porté par le
/// garde première-extraction du hook worker).
async fn insert_doc(
    pool: &PgPool,
    type_id: Option<&str>,
    ext_kind: Option<&str>,
    text: Option<&str>,
) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, ext_kind, text_content, date_debut) \
         VALUES ($1, $2, 'Doc IA', 'doc.pdf', $1 || '.pdf', 'application/pdf', 10, $3, \
         'tester', $4, $5, '2026-01-15')",
    )
    .bind(&id)
    .bind(type_id)
    .bind("0".repeat(64))
    .bind(ext_kind)
    .bind(text)
    .execute(pool)
    .await
    .expect("INSERT doc IA");
    id
}

/// INSERT direct d'un job (state='pending').
async fn insert_job(pool: &PgPool, document_id: &str, job_type: &str) {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, $3)")
        .bind(&id)
        .bind(document_id)
        .bind(job_type)
        .execute(pool)
        .await
        .expect("INSERT job IA");
}

/// Nombre d'appels reçus sur l'endpoint chat du serveur IA.
async fn chat_calls(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .map(|r| {
            r.iter()
                .filter(|req| req.url.path() == "/v1/chat/completions")
                .count()
        })
        .unwrap_or(0)
}

/// Mock de la réponse OpenAI-compatible du serveur IA (contenu du message
/// assistant, tel quel).
async fn mount_chat(server: &MockServer, content: &str) {
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": content}}]
        })))
        .mount(server)
        .await;
}

/// Lecture (type_id, ai_suggested, retention_until) d'une ligne document.
async fn doc_state(pool: &PgPool, id: &str) -> (Option<String>, bool, Option<chrono::NaiveDate>) {
    sqlx::query_as::<_, (Option<String>, bool, Option<chrono::NaiveDate>)>(
        "SELECT type_id, ai_suggested, retention_until FROM documents WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .expect("SELECT doc IA")
}

#[tokio::test]
async fn classify_happy_path_applies_type_and_retention() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture 150 euros")).await;
    mount_chat(&ctx.ai_server, r#"{"type_code":"facture"}"#).await;
    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &id, None).await;
    ctx.ai_server.reset().await;
    assert!(applied, "classification réussie attendue");
    let (type_id, ai_suggested, retention_until) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(type_id.as_deref(), Some(SEED_FACTURE));
    assert!(ai_suggested, "flag ai_suggested posé");
    // Review Focus 5 : rétention recalculée (facture = 10 ans depuis
    // date_debut 2026-01-15) — sinon le doc IA-typé échappe à la purge RGPD.
    assert_eq!(retention_until, Some(chrono::NaiveDate::from_ymd_opt(2036, 1, 15).unwrap()));
    ctx.teardown().await;
}

#[tokio::test]
async fn classify_ai_down_leaves_untyped() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture")).await;
    // AUCUN mock sur ai_server → 404 : l'IA ne fait jamais échouer, ni typer.
    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &id, None).await;
    ctx.ai_server.reset().await;
    assert!(!applied);
    let (type_id, ai_suggested, _) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(type_id, None);
    assert!(!ai_suggested);
    ctx.teardown().await;
}

#[tokio::test]
async fn classify_bad_json_no_write() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture")).await;
    mount_chat(&ctx.ai_server, "voici mon avis: facture").await;
    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &id, None).await;
    ctx.ai_server.reset().await;
    assert!(!applied);
    let (type_id, ai_suggested, _) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(type_id, None);
    assert!(!ai_suggested);
    ctx.teardown().await;
}

#[tokio::test]
async fn classify_unknown_code_no_write() {
    let Some(ctx) = mount(true).await else { return };
    // Doc général (ext_kind NULL) : le catalogue proposé ne contient que les
    // types `both` — `bulletin_salaire` (salarie) hors catalogue = le modèle
    // ne fait pas autorité, aucune écriture.
    let id = insert_doc(&ctx.state.pool, None, None, Some("Bulletin de paie janvier")).await;
    mount_chat(&ctx.ai_server, r#"{"type_code":"bulletin_salaire"}"#).await;
    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &id, None).await;
    ctx.ai_server.reset().await;
    assert!(!applied);
    let (type_id, ai_suggested, _) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(type_id, None);
    assert!(!ai_suggested);
    ctx.teardown().await;
}

#[tokio::test]
async fn classify_catalogue_filtered_by_ext_kind() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture 150 euros")).await;
    mount_chat(&ctx.ai_server, r#"{"type_code":"facture"}"#).await;
    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &id, None).await;
    let requests = ctx.ai_server.received_requests().await;
    ctx.ai_server.reset().await;
    assert!(applied);
    let requests = requests.expect("requête IA capturée");
    let chat: Vec<&wiremock::Request> = requests
        .iter()
        .filter(|r| r.url.path() == "/v1/chat/completions")
        .collect();
    assert_eq!(chat.len(), 1, "exactement un appel IA");
    let body: Value = serde_json::from_slice(&chat[0].body).expect("body JSON");
    assert_eq!(body["model"], json!(ctx.ged.ged_ai_model));
    assert_eq!(body["temperature"], json!(0));
    let prompt = body["messages"][1]["content"].as_str().expect("user content");
    assert!(prompt.contains("facture — Facture"), "libellé catalogue présent");
    assert!(
        !prompt.contains("bulletin_salaire"),
        "type salarie filtré du catalogue d'un doc général (Review Focus 4)"
    );
    ctx.teardown().await;
}

#[tokio::test]
async fn classify_already_typed_no_call() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, Some(SEED_FACTURE), None, Some("Facture")).await;
    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &id, None).await;
    let requests = ctx.ai_server.received_requests().await;
    ctx.ai_server.reset().await;
    assert!(!applied, "doc déjà typé : aucun travail");
    let no_call = requests.map(|r| r.is_empty()).unwrap_or(true);
    assert!(no_call, "aucun appel IA pour un doc déjà typé");
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 3 — hook worker : classification à la PREMIÈRE extraction seulement
// ---------------------------------------------------------------------------

#[tokio::test]
async fn worker_hook_first_extraction_only() {
    if !has_bin("pdftotext") {
        eprintln!("⏭️ SKIP hook IA : pdftotext absent de l'hôte");
        return;
    }
    let Some(ctx) = mount(true).await else { return };
    let stored_path = format!("ia/{}.pdf", uuid::Uuid::new_v4());
    let dir = ctx.uploads.path().join("ia");
    std::fs::create_dir_all(&dir).expect("répertoire ia/");
    std::fs::write(
        ctx.uploads.path().join(&stored_path),
        minimal_pdf("Facture janvier ref IATEST2026"),
    )
    .expect("écriture PDF");
    let id = insert_doc(&ctx.state.pool, None, None, None).await;
    sqlx::query("UPDATE documents SET stored_path = $2 WHERE id = $1")
        .bind(&id)
        .bind(&stored_path)
        .execute(&ctx.state.pool)
        .await
        .expect("UPDATE stored_path");
    mount_chat(&ctx.ai_server, r#"{"type_code":"facture"}"#).await;

    // 1) PREMIÈRE extraction : type posé par l'IA + sync planifié.
    insert_job(&ctx.state.pool, &id, "extract").await;
    assert!(run_once(&ctx.state, &ctx.ged).await, "job extract traité");
    let (type_id, ai_suggested, _) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(type_id.as_deref(), Some(SEED_FACTURE), "1er passage : type IA posé");
    assert!(ai_suggested, "flag posé au 1er passage");
    let sync: Option<String> = sqlx::query_scalar(
        "SELECT id FROM jobs WHERE document_id = $1 AND job_type = 'sync'",
    )
    .bind(&id)
    .fetch_optional(&ctx.state.pool)
    .await
    .expect("SELECT job sync");
    assert!(sync.is_some(), "le sync Meili est enqueue APRÈS classification");

    // 2) GARDE (Review Focus 1) : type vidé par PUT → réindex (job extract)
    // → l'IA ne re-tape JAMAIS un choix humain (text_content déjà présent).
    // Non-vacuité : on DRAINE d'abord le sync hérité de l'étape 1 (claim
    // created_at ASC sinon), on RE-MONTE le mock après reset (sinon même
    // une garde cassée ne typerait pas — 404), et on épingle le traitement
    // EFFECTIF du job réindex (state='done').
    sqlx::query(
        "UPDATE documents SET type_id = NULL, ai_suggested = FALSE, updated_at = NOW() \
         WHERE id = $1",
    )
    .bind(&id)
    .execute(&ctx.state.pool)
    .await
    .expect("UPDATE vidage type");
    mount_chat(&ctx.ai_server, r#"{"type_code":"facture"}"#).await;
    insert_job(&ctx.state.pool, &id, "extract").await;
    // Draine TOUTE la file (sync hérité PUIS réindex) — le dernier tour
    // ne trouve plus rien.
    while run_once(&ctx.state, &ctx.ged).await {}
    let (type_id, ai_suggested, _) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(type_id, None, "réindex traitée : le doc reste SANS type");
    assert!(!ai_suggested);
    let reindex_state: String = sqlx::query_scalar(
        "SELECT state FROM jobs WHERE document_id = $1 AND job_type = 'extract' \
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("SELECT job réindex");
    assert_eq!(reindex_state, "done", "la réindex a bien ÉTÉ traitée (non-vacuité)");
    assert_eq!(
        chat_calls(&ctx.ai_server).await,
        1,
        "exactement l'appel du 1er passage — la réindex n'appelle PAS l'IA"
    );
    ctx.teardown().await;
}

#[tokio::test]
async fn worker_hook_disabled_no_call() {
    if !has_bin("pdftotext") {
        eprintln!("⏭️ SKIP hook IA : pdftotext absent de l'hôte");
        return;
    }
    let Some(ctx) = mount(false).await else { return };
    let stored_path = format!("ia/{}.pdf", uuid::Uuid::new_v4());
    let dir = ctx.uploads.path().join("ia");
    std::fs::create_dir_all(&dir).expect("répertoire ia/");
    std::fs::write(
        ctx.uploads.path().join(&stored_path),
        minimal_pdf("Facture février ref IATEST2026"),
    )
    .expect("écriture PDF");
    let id = insert_doc(&ctx.state.pool, None, None, None).await;
    sqlx::query("UPDATE documents SET stored_path = $2 WHERE id = $1")
        .bind(&id)
        .bind(&stored_path)
        .execute(&ctx.state.pool)
        .await
        .expect("UPDATE stored_path");
    mount_chat(&ctx.ai_server, r#"{"type_code":"facture"}"#).await;
    insert_job(&ctx.state.pool, &id, "extract").await;
    assert!(run_once(&ctx.state, &ctx.ged).await, "job extract traité");
    let (type_id, ai_suggested, _) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(type_id, None, "GED_AI_ENABLED=0 : doc sans type");
    assert!(!ai_suggested);
    assert_eq!(chat_calls(&ctx.ai_server).await, 0, "aucun appel IA (Review Focus 6)");
    ctx.teardown().await;
}


// ---------------------------------------------------------------------------
// Task 4 — API : `aiSuggested` exposé, PUT type fait tomber le flag
// ---------------------------------------------------------------------------

/// PUT avec `type_id` (changement OU vidage) → `aiSuggested: false` ;
/// PUT SANS `type_id` → flag inchangé (sémantique `dual_option`).
#[tokio::test]
async fn put_type_id_resets_ai_flag() {
    let Some(ctx) = mount(true).await else { return };
    let parts = [
        file_part("files", "f.pdf", "application/pdf", b"f".to_vec()),
        text_part("type_id", SEED_FACTURE),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let item = &body["items"].as_array().expect("tableau nu : {body}")[0];
    assert_eq!(
        item["aiSuggested"],
        json!(false),
        "201 expose aiSuggested:false : {item}"
    );
    let doc_id = item["id"].as_str().unwrap().to_string();

    // Simule la classification IA du worker : flag posé en base.
    sqlx::query("UPDATE documents SET ai_suggested = TRUE WHERE id = $1")
        .bind(&doc_id)
        .execute(&ctx.state.pool)
        .await
        .expect("UPDATE ai_suggested");

    // PUT SANS type_id → flag INCHANGÉ (Review Focus dual_option).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"titre": "Retitré"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["aiSuggested"],
        json!(true),
        "PUT sans type_id : flag inchangé : {body}"
    );

    // PUT CHANGEMENT de type → flag tombé.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"type_id": SEED_CONTRAT})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["aiSuggested"],
        json!(false),
        "changement de type : flag tombé : {body}"
    );

    // Flag re-posé + PUT VIDAGE (`type_id: null`) → tombé aussi.
    sqlx::query("UPDATE documents SET ai_suggested = TRUE WHERE id = $1")
        .bind(&doc_id)
        .execute(&ctx.state.pool)
        .await
        .expect("UPDATE ai_suggested 2");
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"type_id": null})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["aiSuggested"],
        json!(false),
        "vidage de type : flag tombé : {body}"
    );
    ctx.teardown().await;
}

/// 201 upload + GET liste/détail exposent `aiSuggested` (false à création).
#[tokio::test]
async fn upload_and_list_expose_ai_suggested_false() {
    let Some(ctx) = mount(true).await else { return };
    let parts = [file_part("files", "s.pdf", "application/pdf", b"s".to_vec())];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let item = &body["items"].as_array().expect("tableau nu : {body}")[0];
    assert_eq!(item["aiSuggested"], json!(false), "201 : {item}");
    let doc_id = item["id"].as_str().unwrap().to_string();

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["aiSuggested"], json!(false), "détail : {body}");

    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let items = body["items"].as_array().expect("items : {body}");
    assert!(
        items.iter().all(|i| i["aiSuggested"] == json!(false)),
        "liste : tous aiSuggested:false : {body}"
    );
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 4 (design 2026-11-29-ged-corrections-ia-liste) — classification
// VISION : image 1ʳᵉ page jointe au payload (API OpenAI-compatible) ;
// fallback TEXTE SEUL UNIQUEMENT sur rejet d'image 4xx (modèle texte seul)
// ; timeout/5xx = arrêt SANS retry (pas de double attente GPU, Review
// Focus 4). `first_page_image` : PDF → pdftoppm 100 DPI page 1, image/* →
// octets bruts, autre/échec → None (best-effort).
// ---------------------------------------------------------------------------


/// Corps JSON du N-ième appel chat (ordre d'arrivée).
async fn chat_bodies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|req| req.url.path() == "/v1/chat/completions")
        .map(|req| serde_json::from_slice(&req.body).expect("corps chat JSON"))
        .collect()
}

#[tokio::test]
async fn classify_payload_carries_image_when_provided() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture 150 euros")).await;
    mount_chat(&ctx.ai_server, r#"{"type_code":"facture"}"#).await;
    let png = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &id,
        Some(&("image/png".to_string(), png)),
    )
    .await;
    assert!(applied, "classification avec image réussie");

    let bodies = chat_bodies(&ctx.ai_server).await;
    let user = &bodies[0]["messages"][1]["content"];
    assert!(user.is_array(), "contenu vision = tableau : {user}");
    assert_eq!(user[0]["type"], "text", "{user}");
    assert_eq!(user[1]["type"], "image_url", "{user}");
    let url = user[1]["image_url"]["url"].as_str().expect("url data:");
    assert!(
        url.starts_with("data:image/png;base64,"),
        "url data: attendue : {url}"
    );
    ctx.teardown().await;
}

#[tokio::test]
async fn classify_image_4xx_retries_text_only() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture 150 euros")).await;
    // wiremock essaie les mocks DANS L'ORDRE DE MONTAGE : le 400 (une seule
    // fois) attrape la 1ʳᵉ requête (avec image), le 200 la 2ᵉ (texte seul).
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "no vision"})))
        .up_to_n_times(1)
        .mount(&ctx.ai_server)
        .await;
    mount_chat(&ctx.ai_server, r#"{"type_code":"facture"}"#).await;

    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &id,
        Some(&("image/png".to_string(), vec![1, 2, 3])),
    )
    .await;
    assert!(applied, "retry texte seul réussi");
    assert_eq!(chat_calls(&ctx.ai_server).await, 2, "exactement 2 appels");

    let bodies = chat_bodies(&ctx.ai_server).await;
    assert!(
        bodies[0]["messages"][1]["content"].is_array(),
        "1ᵉʳ appel AVEC image"
    );
    assert!(
        bodies[1]["messages"][1]["content"].is_string(),
        "2ᵉ appel texte seul : {}",
        bodies[1]["messages"][1]["content"]
    );
    ctx.teardown().await;
}

#[tokio::test]
async fn classify_5xx_stops_without_retry() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture 150 euros")).await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_json(json!({"error": "boom"})))
        .mount(&ctx.ai_server)
        .await;

    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &id,
        Some(&("image/png".to_string(), vec![1, 2, 3])),
    )
    .await;
    assert!(!applied);
    assert_eq!(
        chat_calls(&ctx.ai_server).await,
        1,
        "5xx : UN SEUL appel (pas de double attente GPU)"
    );
    ctx.teardown().await;
}

#[tokio::test]
async fn classify_timeout_stops_without_retry() {
    // Timeout IA court + mock lent : reqwest timeout → arrêt immédiat,
    // UN SEUL appel (Review Focus 4). Le timeout est surchargé sur une
    // copie des settings (le Ctx garde le sien pour l'état).
    let Some(ctx) = mount(true).await else { return };
    let mut ged = (*ctx.ged).clone();
    ged.ged_ai_timeout_ms = 50;
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture 150 euros")).await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"choices": [{"message": {"content": "{}"}}]}))
                .set_delay(std::time::Duration::from_millis(800)),
        )
        .mount(&ctx.ai_server)
        .await;

    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ged,
        &id,
        Some(&("image/png".to_string(), vec![1, 2, 3])),
    )
    .await;
    assert!(!applied, "timeout = pas de type");
    assert_eq!(chat_calls(&ctx.ai_server).await, 1, "timeout : UN SEUL appel");
    ctx.teardown().await;
}

#[tokio::test]
async fn first_page_image_reads_image_files_directly() {
    let dir = tempfile::tempdir().expect("tmpdir");
    let path = dir.path().join("scan.png");
    let bytes = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4];
    std::fs::write(&path, &bytes).expect("écriture PNG");

    let got = ged_am::extraction::first_page_image(path.to_str().expect("utf8"), "image/png")
        .await;
    assert_eq!(
        got,
        Some(("image/png".to_string(), bytes)),
        "image/* : octets bruts"
    );

    let got = ged_am::extraction::first_page_image(path.to_str().expect("utf8"), "text/plain").await;
    assert_eq!(got, None, "mime non-image non-PDF : None");
}

#[tokio::test]
async fn first_page_image_rasterizes_pdf() {
    if !has_bin("pdftoppm") {
        eprintln!("⏭️ SKIP : pdftoppm absent");
        return;
    }
    let dir = tempfile::tempdir().expect("tmpdir");

    let pdf_path = dir.path().join("doc.pdf");
    std::fs::write(&pdf_path, common::minimal_pdf("Page une")).expect("écriture PDF");
    let got = ged_am::extraction::first_page_image(pdf_path.to_str().expect("utf8"), "application/pdf")
        .await;
    let (mime, bytes) = got.expect("PDF rasterisable");
    assert_eq!(mime, "image/png");
    assert!(
        bytes.starts_with(&[0x89, b'P', b'N', b'G']),
        "sortie PNG réelle ({} octets)",
        bytes.len()
    );

    // PDF corrompu → None (best-effort, fallback texte seul côté appelant).
    let bad_path = dir.path().join("bad.pdf");
    std::fs::write(&bad_path, b"pas un pdf du tout").expect("écriture bad");
    let got = ged_am::extraction::first_page_image(bad_path.to_str().expect("utf8"), "application/pdf")
        .await;
    assert_eq!(got, None, "PDF corrompu : None");
}

// ---------------------------------------------------------------------------
// v2.1 — VISION SANS OCR (demande utilisateur, report de la revue 0.14.0) :
// un document à texte vide/extrait nul (scan sans couche texte, outcome
// `Text("")` du worker) est classé ET enrichi d'après l'IMAGE seule — la
// garde « texte vide » ne bloque plus quand une image 1ʳᵉ page est
// fournie. Sans texte NI image : rien à envoyer (false, aucun appel).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn classify_vision_only_without_text() {
    let Some(ctx) = mount(true).await else { return };
    // Doc sans AUCUN texte (text_content NULL) : scan sans couche texte.
    let id = insert_doc(&ctx.state.pool, None, None, None).await;
    mount_chat(&ctx.ai_server, r#"{"type_code":"facture"}"#).await;
    let png = vec![0x89, 0x50, 0x4E, 0x47, 1, 2, 3, 4];
    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &id,
        Some(&("image/png".to_string(), png)),
    )
    .await;
    assert!(applied, "classification vision sans texte réussie");

    let bodies = chat_bodies(&ctx.ai_server).await;
    let user = &bodies[0]["messages"][1]["content"];
    assert!(user.is_array(), "contenu vision = tableau : {user}");
    let prompt_text = user[0]["text"].as_str().expect("texte du prompt");
    assert!(
        prompt_text.contains("Aucun texte extractible"),
        "prompt adapté sans texte : {prompt_text}"
    );
    assert!(!prompt_text.contains("Texte du document"), "{prompt_text}");
    assert_eq!(user[1]["type"], "image_url", "image présente : {user}");

    let (type_id, ai_suggested, _) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(type_id.as_deref(), Some(SEED_FACTURE));
    assert!(ai_suggested);
    ctx.teardown().await;
}

#[tokio::test]
async fn classify_no_text_no_image_returns_false() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, None).await;
    // AUCUN mock → tout appel serait compté ; aucun ne doit partir.
    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &id, None).await;
    assert!(!applied, "ni texte ni image : rien à envoyer");
    assert_eq!(chat_calls(&ctx.ai_server).await, 0, "zéro appel IA");
    ctx.teardown().await;
}

#[tokio::test]
async fn meta_vision_only_applies_without_text() {
    let Some(ctx) = mount(true).await else { return };
    // Doc TYPÉ sans texte (scan) : le job meta travaille sur l'image seule.
    let id = insert_doc(&ctx.state.pool, Some(SEED_FACTURE), None, None).await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": r#"{"titre_suggere": "Scan facture EDF", "date_fin": "2026-06-30", "meta": null}"#}}]
        })))
        .mount(&ctx.ai_server)
        .await;

    let png = vec![0x89, 0x50, 0x4E, 0x47, 9, 9, 9];
    // extract_meta rasterise/lit depuis uploads_dir + stored_path : fixture
    // fichier réel image/png (octets bruts, aucun OCR requis). Le titre est
    // remis au DÉFAUT filename (le garde `titre = filename` doit alors
    // accepter la suggestion — sinon il le refuse, comportement 0.14.0).
    let dir = tempfile::tempdir().expect("tmpdir");
    std::fs::create_dir_all(dir.path().join("ai")).expect("mkdir ai/");
    std::fs::write(dir.path().join("ai/scan.png"), &png).expect("écriture PNG");
    sqlx::query(
        "UPDATE documents SET stored_path = 'ai/scan.png', mime_type = 'image/png', \
         titre = filename WHERE id = $1",
    )
    .bind(&id)
    .execute(&ctx.state.pool)
    .await
    .expect("update stored_path + titre défaut");
    let applied = ged_am::ai::extract_meta(&ctx.state.pool, &ctx.ged, dir.path().to_str().expect("utf8"), &id).await;
    assert!(applied, "meta vision sans texte réussie");

    let (titre, date_fin, ai_meta): (String, Option<chrono::NaiveDate>, bool) = sqlx::query_as(
        "SELECT titre, date_fin, ai_meta_suggested FROM documents WHERE id = $1",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("état méta");
    assert_eq!(titre, "Scan facture EDF", "titre suggéré sans texte");
    assert_eq!(date_fin, Some(chrono::NaiveDate::from_ymd_opt(2026, 6, 30).unwrap()));
    assert!(ai_meta);
    // Task 2 (design 2026-11-30) : les clés ÉCRITES sont marquées dans
    // ai_meta_keys — titre + date_fin ici, metadata null (aucune clé).
    let (keys,): (Value,) = sqlx::query_as("SELECT ai_meta_keys FROM documents WHERE id = $1")
        .bind(&id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("ai_meta_keys");
    let keys: std::collections::BTreeSet<String> = keys
        .as_array()
        .expect("tableau ai_meta_keys")
        .iter()
        .map(|k| k.as_str().expect("clé string").to_string())
        .collect();
    assert_eq!(
        keys,
        ["titre", "date_fin"].into_iter().map(String::from).collect(),
        "clés écrites par l'IA marquées (meta null : aucune clé metadata)"
    );
    ctx.teardown().await;
}

/// Task 2 (design 2026-11-30) : seules les clés metadata ÉCRITES (dans le
/// schéma du type, non nulles/non vides) sont marquées — une clé mockée
/// hors schéma est ignorée (le modèle ne fait jamais autorité) et ne
/// laisse AUCUNE trace dans ai_meta_keys.
#[tokio::test]
async fn meta_marks_only_written_metadata_keys() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(
        &ctx.state.pool,
        Some(SEED_FACTURE),
        None,
        Some("Facture ACME — montant 1250 EUR"),
    )
    .await;
    // Schéma du type : UNE seule clé autorisée (« fournisseur »).
    sqlx::query("UPDATE document_types SET meta_schema = $1::jsonb WHERE id = $2")
        .bind(r#"[{"key": "fournisseur", "label": "Fournisseur"}]"#)
        .bind(SEED_FACTURE)
        .execute(&ctx.state.pool)
        .await
        .expect("meta_schema fixture");
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": r#"{"titre_suggere": null, "date_debut": null, "date_fin": null, "meta": {"fournisseur": "ACME", "hors_schema": "x"}}"#}}]
        })))
        .mount(&ctx.ai_server)
        .await;

    // stored_path pointe vers un fichier absent (insert_doc) :
    // first_page_image → None, l'appel part en TEXTE SEUL (fallback Task 4)
    // — le comportement marquage reste identique.
    let applied =
        ged_am::ai::extract_meta(&ctx.state.pool, &ctx.ged, "/nonexistent", &id).await;
    assert!(applied, "meta texte seul appliquée");

    let (meta, keys): (Option<Value>, Value) = sqlx::query_as(
        "SELECT metadata, ai_meta_keys FROM documents WHERE id = $1",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("état méta");
    let meta = meta.expect("metadata écrite");
    assert_eq!(meta.get("fournisseur").and_then(Value::as_str), Some("ACME"));
    assert!(meta.get("hors_schema").is_none(), "clé hors schéma ignorée");
    let keys: std::collections::BTreeSet<String> = keys
        .as_array()
        .expect("tableau ai_meta_keys")
        .iter()
        .map(|k| k.as_str().expect("clé string").to_string())
        .collect();
    assert_eq!(
        keys,
        ["fournisseur"].into_iter().map(String::from).collect(),
        "seule la clé écrite (dans le schéma) est marquée"
    );
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// ai_suggestions (v0.4 bascule doc-ia, design 2026-11-30 — migration 012)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ai_suggestions_stored_and_overwritten() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture 150 euros")).await;

    // Première analyse classify + écrasement (une ré-analyse écrase, spec
    // doc-ia §10 idempotence) : une SEULE ligne par (document, kind).
    ged_am::ai::store_suggestion(
        &ctx.state.pool,
        &id,
        "classify",
        &json!({"classification": [{"code": "facture"}], "confidence": 0.9}),
    )
    .await
    .expect("premier store");
    ged_am::ai::store_suggestion(
        &ctx.state.pool,
        &id,
        "classify",
        &json!({"classification": [{"code": "facture"}], "confidence": 0.95}),
    )
    .await
    .expect("écrasement");
    // kind distinct = ligne séparée (classify et meta coexistent).
    ged_am::ai::store_suggestion(&ctx.state.pool, &id, "meta", &json!({"fields": {}}))
        .await
        .expect("store meta");

    let (classifie_rows, meta_rows): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*) FILTER (WHERE kind='classify'), COUNT(*) FILTER (WHERE kind='meta') \
         FROM ai_suggestions WHERE document_id = $1",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("comptage");
    assert_eq!(classifie_rows, 1, "ré-analyse classify : écrasée, pas dupliquée");
    assert_eq!(meta_rows, 1, "meta : ligne séparée");
    ctx.teardown().await;
}

#[tokio::test]
async fn ai_suggestions_cascade_on_document_delete() {
    // RGPD (design §5.2.4) : la table suit la durée de vie du document —
    // le hard-delete du sweep RGPD emporte les suggestions (CASCADE).
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture 150 euros")).await;
    ged_am::ai::store_suggestion(&ctx.state.pool, &id, "classify", &json!({"ok": true}))
        .await
        .expect("store");
    sqlx::query("DELETE FROM documents WHERE id = $1")
        .bind(&id)
        .execute(&ctx.state.pool)
        .await
        .expect("hard-delete document");
    let lignes: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM ai_suggestions WHERE document_id = $1")
        .bind(&id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("comptage après purge");
    assert_eq!(lignes.0, 0, "CASCADE : suggestions emportées avec le document");
    ctx.teardown().await;
}
