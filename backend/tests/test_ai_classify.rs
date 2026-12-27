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
    app_router, apply_app_migrations, file_part, fresh_pool, generate_key, grant_domains, has_bin,
    minimal_pdf, mount_hub_m2m_services, mount_meili, multipart_request,
    request, scan_pdf, serve, setup_test_db, state_with_jwks, teardown_db, test_config, text_part,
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
/// id du type seedé `contrat` (both) — migration 001.
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

/// v0.4 bascule doc-ia : OFF par défaut (seul `"1"` active), patience
/// de polling 60 s (valeur prod) — les réglages moteur vivent côté
/// doc-ia (DOCIA_*, modèle baked).
#[test]
fn settings_defaults_docia() {
    let d = GedSettings::defaults();
    assert!(!d.ged_ai_enabled);
    assert_eq!(d.ged_ai_timeout_ms, 60_000);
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
    mount_with_timeout(enabled, "10000", &[]).await
}

/// Variante Task 5 : patience doc-ia ajustable (tests d'échec — l'attente
/// de disponibilité doit renoncer vite, cf. `wait_for_docia`).
/// Variante Phase 2 : `extra_services` = services partagés supplémentaires
/// (ex. l'app déposante `inv-si`) — montés dans LA MÊME réponse de
/// découverte que doc-ia (le premier mock discovery monté gagne).
async fn mount_with_timeout(
    enabled: bool,
    timeout_ms: &str,
    extra_services: &[(&str, &str, &str)],
) -> Option<Ctx> {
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
    // v0.4 bascule doc-ia : GED_AI_TIMEOUT_MS = patience TOTALE de polling
    // (défaut prod 60 s ; valeur du test sinon 10 s pour les timeouts).
    cfg.insert("GED_AI_TIMEOUT_MS".to_string(), timeout_ms.to_string());
    if enabled {
        cfg.insert("GED_AI_ENABLED".to_string(), "1".to_string());
    }
    // Discovery : doc-ia + services supplémentaires en UNE réponse (le
    // hub-client M2M appelle POST/GET /api/v1/analyses chez doc-ia ; la
    // résolution des apps déposantes passe par le même catalogue).
    let ai_uri = ai_server.uri();
    let mut services = vec![("doc-ia", "Doc IA", ai_uri.as_str())];
    services.extend_from_slice(extra_services);
    mount_hub_m2m_services(&server, &services).await;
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

/// GET /api/v1/models → 200 : doc-ia SAIN — consommé par
/// `wait_for_docia` (design 2026-12-17 : l'IA sonde la santé avant
/// d'envoyer). À monter dans tout test qui exerce une analyse réussie.
async fn mount_docia_models(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/api/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"active": true})))
        .mount(server)
        .await;
}

/// POST /api/v1/analyses → 202 {id, pending} — premier pas doc-ia.
async fn mount_docia_post(server: &MockServer, id: &str) {
    Mock::given(method("POST"))
        .and(path("/api/v1/analyses"))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({
            "id": id, "status": "pending"
        })))
        .mount(server)
        .await;
}

/// GET /api/v1/analyses/{id} → état `status` (done → classification `code`
/// NICHÉE sous `result` — shape doc-ia).
async fn mount_docia_result(server: &MockServer, id: &str, status: &str, code: Option<&str>) {
    let mut corps = json!({
        "id": id, "status": status, "processor": "text-v1",
        "result": null, "error": null,
        "created_at": "2026-01-01T00:00:00Z", "finished_at": "2026-01-01T00:00:01Z"
    });
    if status == "done" {
        corps["result"] = json!({
            "text": "TEXTE EXTRAIT FICTIF (stocké amputé de ce champ)",
            "classification": [
                {"code": code, "confidence": 0.9, "alternates": []}
            ],
            "fields": {}, "warnings": []
        });
    }
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/analyses/{id}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(corps))
        .mount(server)
        .await;
}

/// Compteur d'ANALYSES doc-ia lancées (POST /api/v1/analyses) — les GET
/// de polling d'une même analyse ne comptent PAS (une analyse = 1 POST +
/// N GET) : les attentes des tests s'expriment en analyses, pas en
/// requêtes.
async fn docia_calls(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .map(|r| {
            r.iter()
                .filter(|req| req.url.path() == "/api/v1/analyses" && req.method.as_str() == "POST")
                .count()
        })
        .unwrap_or(0)
}

/// Variante RESTREINTE au profil CLASSIFY (Task 3, design 2026-12-02 : le
/// job `identity` lance SA propre analyse doc-ia — profil « identité » avec
/// les descriptions « … figurant dans le document » — quand le document ne
/// matche aucune fiche locale). Un POST sans ce marqueur est une analyse
/// classify/meta : ce compteur épinglé ici reste celui du hook classify.
async fn docia_classify_calls(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .map(|r| {
            r.iter()
                .filter(|req| {
                    req.url.path() == "/api/v1/analyses"
                        && req.method.as_str() == "POST"
                        && !String::from_utf8_lossy(&req.body).contains("figurant dans le document")
                })
                .count()
        })
        .unwrap_or(0)
}

/// Écrit le fichier uploadé (insert_doc : stored_path = id.pdf) — le flux
/// v0.4 l'envoie TEL QUEL à doc-ia (extraction/OCR/vision chez le service).
fn write_upload(ctx: &Ctx, id: &str) {
    std::fs::write(
        ctx.uploads.path().join(format!("{id}.pdf")),
        b"%PDF-1.4 factice",
    )
    .expect("écriture upload");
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
    write_upload(&ctx, &id);
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "a1").await;
    mount_docia_result(&ctx.ai_server, "a1", "done", Some("facture")).await;
    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        ctx.uploads.path().to_str().unwrap(),
        &id,
    )
    .await;
    ctx.ai_server.reset().await;
    assert!(applied, "classification réussie attendue");
    let (type_id, ai_suggested, retention_until) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(type_id.as_deref(), Some(SEED_FACTURE));
    assert!(ai_suggested, "flag ai_suggested posé");
    // Review Focus 5 : rétention recalculée (facture = 10 ans depuis
    // date_debut 2026-01-15) — sinon le doc IA-typé échappe à la purge RGPD.
    assert_eq!(
        retention_until,
        Some(chrono::NaiveDate::from_ymd_opt(2036, 1, 15).unwrap())
    );
    // Migration 012 : réponse doc-ia stockée SANS le champ `text`
    // (arbitrage du 30/11 — jamais de contenu dérivé hors RGPD).
    let (result,): (Value,) = sqlx::query_as(
        "SELECT result FROM ai_suggestions WHERE document_id = $1 AND kind = 'classify'",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("suggestion stockée");
    assert_eq!(
        result["classification"][0]["code"], "facture",
        "shape doc-ia conservé (niché sous result)"
    );
    assert!(
        result.get("text").is_none(),
        "le champ text du service DOIT être amputé avant stockage"
    );
    // Dashboard IA : l'événement `suggested` est émis quel que soit le moteur.
    let events: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM ai_events WHERE document_id = $1 AND event = 'suggested'",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("comptage events");
    assert_eq!(events.0, 1);
    ctx.teardown().await;
}

#[tokio::test]
async fn classify_service_down_leaves_untyped() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture")).await;
    write_upload(&ctx, &id);
    // AUCUN mock POST sur ai_server → 404 : doc-ia indisponible → le
    // document reste sans type, aucune écriture (Review Focus 1).
    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        ctx.uploads.path().to_str().unwrap(),
        &id,
    )
    .await;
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
    let id = insert_doc(
        &ctx.state.pool,
        None,
        None,
        Some("Bulletin de paie janvier"),
    )
    .await;
    write_upload(&ctx, &id);
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "a2").await;
    // doc-ia renvoie bulletin_salaire (hors catalogue du doc général) —
    // défense en profondeur ged-am : aucune écriture.
    mount_docia_result(&ctx.ai_server, "a2", "done", Some("bulletin_salaire")).await;
    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        ctx.uploads.path().to_str().unwrap(),
        &id,
    )
    .await;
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
    write_upload(&ctx, &id);
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "a3").await;
    mount_docia_result(&ctx.ai_server, "a3", "done", Some("facture")).await;
    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        ctx.uploads.path().to_str().unwrap(),
        &id,
    )
    .await;
    let requests = ctx.ai_server.received_requests().await;
    ctx.ai_server.reset().await;
    assert!(applied);
    let requests = requests.expect("requêtes doc-ia capturées");
    let posts: Vec<&wiremock::Request> = requests
        .iter()
        .filter(|r| r.url.path() == "/api/v1/analyses")
        .collect();
    assert_eq!(posts.len(), 1, "exactement un POST analyse");
    // Le profil multipart embarque les catégories FILTRÉES par ext_kind
    // (Review Focus 4 : un type salarie n'apparaît JAMAIS pour un doc
    // général) — le profil est une string JSON dans le multipart.
    let corps = String::from_utf8_lossy(&posts[0].body).to_string();
    assert!(
        corps.contains("facture"),
        "code catalogue présent dans le profil"
    );
    assert!(
        !corps.contains("bulletin_salaire"),
        "type salarie filtré du catalogue d'un doc général (Review Focus 4)"
    );
    ctx.teardown().await;
}

#[tokio::test]
async fn classify_already_typed_no_call() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, Some(SEED_FACTURE), None, Some("Facture")).await;
    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        ctx.uploads.path().to_str().unwrap(),
        &id,
    )
    .await;
    let requests = ctx.ai_server.received_requests().await;
    assert!(!applied, "doc déjà typé : aucun travail");
    let no_call = requests.map(|r| r.is_empty()).unwrap_or(true);
    assert!(no_call, "aucun appel doc-ia pour un doc déjà typé");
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
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "w1").await;
    mount_docia_result(&ctx.ai_server, "w1", "done", Some("facture")).await;

    // 1) PREMIÈRE extraction : type posé par l'IA + sync planifié.
    insert_job(&ctx.state.pool, &id, "extract").await;
    assert!(run_once(&ctx.state, &ctx.ged).await, "job extract traité");
    let (type_id, ai_suggested, _) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(
        type_id.as_deref(),
        Some(SEED_FACTURE),
        "1er passage : type IA posé"
    );
    assert!(ai_suggested, "flag posé au 1er passage");
    let sync: Option<String> =
        sqlx::query_scalar("SELECT id FROM jobs WHERE document_id = $1 AND job_type = 'sync'")
            .bind(&id)
            .fetch_optional(&ctx.state.pool)
            .await
            .expect("SELECT job sync");
    assert!(
        sync.is_some(),
        "le sync Meili est enqueue APRÈS classification"
    );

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
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "w2").await;
    mount_docia_result(&ctx.ai_server, "w2", "done", Some("facture")).await;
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
    assert_eq!(
        reindex_state, "done",
        "la réindex a bien ÉTÉ traitée (non-vacuité)"
    );
    assert_eq!(
        docia_classify_calls(&ctx.ai_server).await,
        1,
        "exactement l'analyse CLASSIFY du 1er passage — la réindex ne re-tape \
         JAMAIS un choix humain (Task 3 : l'analyse du job `identity`, profil \
         « identité » distinct, est hors périmètre de ce pin et est comptée à part)"
    );
    ctx.teardown().await;
}

#[tokio::test]
async fn worker_hook_disabled_no_call() {
    if !has_bin("pdftotext") {
        eprintln!("⏭️ SKIP hook IA : pdftotext absent de l'hôte");
        return;
    }
    let Some(ctx) = mount(false).await else {
        return;
    };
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
    // Review I3 : l'invariant doit être épinglé sur l'endpoint VIVANT
    // (doc-ia) — un stub sur un endpoint mort passerait trivialement.
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "w3").await;
    mount_docia_result(&ctx.ai_server, "w3", "done", Some("facture")).await;
    insert_job(&ctx.state.pool, &id, "extract").await;
    assert!(run_once(&ctx.state, &ctx.ged).await, "job extract traité");
    let (type_id, ai_suggested, _) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(type_id, None, "GED_AI_ENABLED=0 : doc sans type");
    assert!(!ai_suggested);
    assert_eq!(
        docia_calls(&ctx.ai_server).await,
        0,
        "aucun appel doc-ia (Review Focus 6)"
    );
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
    let parts = [file_part(
        "files",
        "s.pdf",
        "application/pdf",
        b"s".to_vec(),
    )];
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
// v2.1 — VISION SANS OCR (demande utilisateur, report de la revue 0.14.0) :
// un document à texte vide/extrait nul (scan sans couche texte, outcome
// `Text("")` du worker) est classé ET enrichi d'après l'IMAGE seule — la
// garde « texte vide » ne bloque plus quand une image 1ʳᵉ page est
// fournie. Sans texte NI image : rien à envoyer (false, aucun appel).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn meta_scan_sans_texte_via_doc_ia() {
    let Some(ctx) = mount(true).await else { return };
    // Doc TYPÉ sans texte (scan) : le fichier est envoyé à doc-ia, qui fait
    // son OCR/vision — ged-am ne s'occupe plus du texte.
    let id = insert_doc(&ctx.state.pool, Some(SEED_FACTURE), None, None).await;
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "m1").await;
    // Shape doc-ia : champs NICHÉS sous result.fields {value, confidence}.
    Mock::given(method("GET"))
        .and(path("/api/v1/analyses/m1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "m1", "status": "done", "processor": "text-v1",
            "result": {
                "text": "TEXTE FICTIF (amputé au stockage)",
                "classification": [{"code": "facture", "confidence": 0.9, "alternates": []}],
                "fields": {
                    "titre": {"value": "Scan facture EDF", "confidence": 0.8},
                    "date_debut": {"value": null, "confidence": 0.1},
                    "date_fin": {"value": "2026-06-30", "confidence": 0.8}
                },
                "warnings": []
            },
            "error": null,
            "created_at": "2026-01-01T00:00:00Z", "finished_at": "2026-01-01T00:00:01Z"
        })))
        .mount(&ctx.ai_server)
        .await;

    // Fixture : fichier image réel (octets bruts, aucun OCR requis côté
    // ged-am — doc-ia reçoit le fichier tel quel). Le titre est remis au
    // DÉFAUT filename : le garde `titre = filename` doit alors accepter
    // la suggestion.
    let dir = tempfile::tempdir().expect("tmpdir");
    std::fs::create_dir_all(dir.path().join("ai")).expect("mkdir ai/");
    std::fs::write(
        dir.path().join("ai/scan.png"),
        vec![0x89, 0x50, 0x4E, 0x47, 9, 9, 9],
    )
    .expect("écriture PNG");
    sqlx::query(
        "UPDATE documents SET stored_path = 'ai/scan.png', mime_type = 'image/png', \
         titre = filename WHERE id = $1",
    )
    .bind(&id)
    .execute(&ctx.state.pool)
    .await
    .expect("update stored_path + titre défaut");
    let applied = ged_am::ai::extract_meta(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        dir.path().to_str().expect("utf8"),
        &id,
    )
    .await;
    assert!(applied, "meta scan (doc-ia) sans texte réussie");

    let (titre, date_fin, ai_meta): (String, Option<chrono::NaiveDate>, bool) =
        sqlx::query_as("SELECT titre, date_fin, ai_meta_suggested FROM documents WHERE id = $1")
            .bind(&id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("état méta");
    assert_eq!(titre, "Scan facture EDF", "titre suggéré sans texte");
    assert_eq!(
        date_fin,
        Some(chrono::NaiveDate::from_ymd_opt(2026, 6, 30).unwrap())
    );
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
        ["titre", "date_fin"]
            .into_iter()
            .map(String::from)
            .collect(),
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
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "m2").await;
    // doc-ia renvoie la clé du schéma + une clé hors schéma — la garde
    // ged-am ignore hors_schema (le modèle ne fait jamais autorité).
    Mock::given(method("GET"))
        .and(path("/api/v1/analyses/m2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "m2", "status": "done", "processor": "text-v1",
            "result": {
                "text": "TEXTE FICTIF (amputé au stockage)",
                "classification": [{"code": "facture", "confidence": 0.9, "alternates": []}],
                "fields": {
                    "titre": {"value": null, "confidence": 0.1},
                    "date_debut": {"value": null, "confidence": 0.1},
                    "date_fin": {"value": null, "confidence": 0.1},
                    "fournisseur": {"value": "ACME", "confidence": 0.9},
                    "hors_schema": {"value": "x", "confidence": 0.9}
                },
                "warnings": []
            },
            "error": null,
            "created_at": "2026-01-01T00:00:00Z", "finished_at": "2026-01-01T00:00:01Z"
        })))
        .mount(&ctx.ai_server)
        .await;

    // Fichier RÉEL requis (le nouveau flux envoie le fichier à doc-ia).
    write_upload(&ctx, &id);
    let applied = ged_am::ai::extract_meta(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        ctx.uploads.path().to_str().unwrap(),
        &id,
    )
    .await;
    assert!(applied, "meta appliquée (clé du schéma écrite)");

    let (meta, keys): (Option<Value>, Value) =
        sqlx::query_as("SELECT metadata, ai_meta_keys FROM documents WHERE id = $1")
            .bind(&id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("état méta");
    let meta = meta.expect("metadata écrite");
    assert_eq!(
        meta.get("fournisseur").and_then(Value::as_str),
        Some("ACME")
    );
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
    assert_eq!(
        classifie_rows, 1,
        "ré-analyse classify : écrasée, pas dupliquée"
    );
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
    let lignes: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM ai_suggestions WHERE document_id = $1")
            .bind(&id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("comptage après purge");
    assert_eq!(
        lignes.0, 0,
        "CASCADE : suggestions emportées avec le document"
    );
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Review fix (I2 / I4) — Review Focus 2/3 épinglés + garde titre humain
// ---------------------------------------------------------------------------

/// stub GET → `skipped` (format non analysable).
async fn mount_docia_skipped(server: &MockServer, id: &str) {
    mount_docia_result(server, id, "skipped", None).await;
}

#[tokio::test]
async fn classify_skipped_no_meta_job() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture")).await;
    write_upload(&ctx, &id);
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "sk1").await;
    mount_docia_skipped(&ctx.ai_server, "sk1").await;

    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        ctx.uploads.path().to_str().unwrap(),
        &id,
    )
    .await;

    assert!(!applied, "skipped : aucun enrichissement");
    let (type_id, ai_suggested, _) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(type_id, None);
    assert!(!ai_suggested);
    // Review Focus 3 : skipped → le worker n'enfile JAMAIS de job `meta`
    // (une seule tentative par ingestion).
    let meta: Option<String> =
        sqlx::query_scalar("SELECT id FROM jobs WHERE document_id = $1 AND job_type = 'meta'")
            .bind(&id)
            .fetch_optional(&ctx.state.pool)
            .await
            .expect("SELECT job meta");
    assert!(meta.is_none(), "skipped : aucun job meta enqueue");
    ctx.teardown().await;
}

#[tokio::test]
async fn classify_error_status_no_write() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture")).await;
    write_upload(&ctx, &id);
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "er1").await;
    mount_docia_result(&ctx.ai_server, "er1", "error", None).await;

    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        ctx.uploads.path().to_str().unwrap(),
        &id,
    )
    .await;

    assert!(!applied, "error : aucun enrichissement");
    let (type_id, ai_suggested, _) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(type_id, None);
    assert!(!ai_suggested);
    ctx.teardown().await;
}

#[tokio::test]
async fn classify_poll_timeout_leaves_untyped() {
    // Review Focus 2 (e2e) : analyse toujours `running` → la patience
    // GED_AI_TIMEOUT_MS (10 s dans le mount de test) s'épuise → aucune
    // écriture, le job extract se complète normalement (le worker ignore
    // le booléen — l'IA ne fait jamais échouer l'ingestion).
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, Some("Facture")).await;
    write_upload(&ctx, &id);
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "to1").await;
    mount_docia_result(&ctx.ai_server, "to1", "running", None).await;

    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        ctx.uploads.path().to_str().unwrap(),
        &id,
    )
    .await;

    assert!(!applied, "patience épuisée : aucun enrichissement");
    let (type_id, ai_suggested, _) = doc_state(&ctx.state.pool, &id).await;
    assert_eq!(type_id, None);
    assert!(!ai_suggested);
    ctx.teardown().await;
}

#[tokio::test]
async fn meta_titre_custom_not_overwritten() {
    // Review I4 : garde `titre = filename` — un titre HUMAIN (≠ filename)
    // n'est jamais écrasé ; les autres champs (dates vides) restent
    // suggérés (wrote → applied) mais « titre » n'apparaît PAS dans
    // ai_meta_keys.
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, Some(SEED_FACTURE), None, Some("Facture")).await;
    write_upload(&ctx, &id);
    sqlx::query("UPDATE documents SET titre = 'Titre humain choisi' WHERE id = $1")
        .bind(&id)
        .execute(&ctx.state.pool)
        .await
        .expect("titre humain");
    // `insert_doc` pose date_debut = '2026-01-15' : la garde « jamais une
    // date existante » protégerait ce champ et AUCUNE écriture ne passerait
    // (le titre étant humain, il ne reste que les dates) — or ce test cible
    // le TITRE humain avec les AUTRES champs vides (cf. intent ci-dessus).
    sqlx::query("UPDATE documents SET date_debut = NULL WHERE id = $1")
        .bind(&id)
        .execute(&ctx.state.pool)
        .await
        .expect("vidage date_debut (fixture)");
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "mt1").await;
    Mock::given(method("GET"))
        .and(path("/api/v1/analyses/mt1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "mt1", "status": "done", "processor": "text-v1",
            "result": {
                "text": "FICTIF",
                "classification": [{"code": "facture", "confidence": 0.9, "alternates": []}],
                "fields": {
                    "titre": {"value": "Titre IA écraseur", "confidence": 0.9},
                    "date_debut": {"value": "2026-01-20", "confidence": 0.9},
                    "date_fin": {"value": null, "confidence": 0.1}
                },
                "warnings": []
            },
            "error": null,
            "created_at": "2026-01-01T00:00:00Z", "finished_at": "2026-01-01T00:00:01Z"
        })))
        .mount(&ctx.ai_server)
        .await;

    let applied = ged_am::ai::extract_meta(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        ctx.uploads.path().to_str().unwrap(),
        &id,
    )
    .await;
    assert!(
        applied,
        "les dates vides sont suggérées malgré le titre humain"
    );

    let (titre, keys): (String, Value) =
        sqlx::query_as("SELECT titre, ai_meta_keys FROM documents WHERE id = $1")
            .bind(&id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("état méta");
    assert_eq!(
        titre, "Titre humain choisi",
        "garde titre = filename : jamais écrasé"
    );
    let keys: std::collections::BTreeSet<String> = keys
        .as_array()
        .expect("tableau ai_meta_keys")
        .iter()
        .map(|k| k.as_str().expect("clé string").to_string())
        .collect();
    assert!(
        !keys.contains("titre"),
        "le titre non écrit n'est PAS marqué (attribution vérace), clés = {keys:?}"
    );
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 3 — opt-out au dépôt (migration 021) : le pipeline automatique
// SAUTE doc-ia (classify/meta/identity), extraction + sync inchangés
// ---------------------------------------------------------------------------

/// Doc SANS type + `ai_opt_out=true` (design 2026-12-17-ged-ia-depot-phase1)
/// : le job `extract` (PDF réel extractible → Text) termine done, SANS
/// AUCUN POST doc-ia, sans job `meta`/`identity` enfilé, avec job `sync` —
/// la recherche reste alimentée. La relance manuelle manager (job
/// `classify`) n'est PAS couverte ici : elle n'a pas la garde (plan Task 3).
#[tokio::test]
async fn extract_opt_out_skips_docia_pipeline() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, None).await;
    sqlx::query("UPDATE documents SET ai_opt_out = TRUE WHERE id = $1")
        .bind(&id)
        .execute(&ctx.state.pool)
        .await
        .expect("pose opt-out");
    std::fs::write(
        ctx.uploads.path().join(format!("{id}.pdf")),
        minimal_pdf("Optout doc test content 1234567890 AB"),
    )
    .expect("écriture upload extractible");
    insert_job(&ctx.state.pool, &id, "extract").await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "extract claimé");

    let (state, _attempts): (String, i32) = sqlx::query_as(
        "SELECT state, attempts FROM jobs WHERE document_id = $1 AND job_type = 'extract'",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("job extract lu");
    assert_eq!(state, "done", "extract terminé normalement");

    assert_eq!(
        docia_calls(&ctx.ai_server).await,
        0,
        "aucune analyse doc-ia lancée (opt-out)"
    );

    let (type_id, ai_suggested): (Option<String>, bool) =
        sqlx::query_as("SELECT type_id, ai_suggested FROM documents WHERE id = $1")
            .bind(&id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("doc relu");
    assert!(type_id.is_none(), "type jamais posé (opt-out)");
    assert!(!ai_suggested, "jamais marqué ai_suggested");

    let autres: Vec<String> = sqlx::query_scalar(
        "SELECT job_type FROM jobs WHERE document_id = $1 AND job_type IN ('meta','identity')",
    )
    .bind(&id)
    .fetch_all(&ctx.state.pool)
    .await
    .expect("jobs IA automatiques lus");
    assert!(autres.is_empty(), "aucun job meta/identity : {autres:?}");

    let syncs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("jobs sync lus");
    assert_eq!(syncs, 1, "sync enfilé (recherche alimentée)");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 4 — pivot au premier échec d'extraction (design 2026-12-17 :
// zéro retry — « next au premier fail ») : PDF illisible pour pdftotext →
// BASCULE immédiate vers doc-ia (il fait sa propre extraction OCR/vision)
// au lieu du court-circuit historique.
// ---------------------------------------------------------------------------

/// PDF tronqué (pas de trailer) — le mode de panne réel des 9 documents
/// prod du 13-16/12 : `pdftotext` code 1 « Couldn't find trailer ».
fn corrupt_pdf() -> Vec<u8> {
    b"%PDF-1.4 factice sans trailer".to_vec()
}

/// Pivot complet : extraction échoue UNE fois → job `extract` state='error',
/// document `search_status='failed'`, classification doc-ia applique le
/// type (+ ai_suggested, event suggested), `meta` ET `sync` enfilés,
/// `identity` ABSENT (pas de texte local). Une seule exécution (pas de
/// re-queue).
#[tokio::test]
async fn extract_failure_pivots_to_docia_and_completes_chain() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, None, None, None).await;
    std::fs::write(ctx.uploads.path().join(format!("{id}.pdf")), corrupt_pdf())
        .expect("écriture upload corrompu");
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "p1").await;
    mount_docia_result(&ctx.ai_server, "p1", "done", Some("facture")).await;
    insert_job(&ctx.state.pool, &id, "extract").await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "extract claimé");

    let (state, attempts, last_error): (String, i32, Option<String>) = sqlx::query_as(
        "SELECT state, attempts, last_error FROM jobs WHERE document_id = $1 \
         AND job_type = 'extract'",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("job extract lu");
    assert_eq!(state, "error", "échec direct SANS re-queue (zéro retry)");
    assert_eq!(attempts, 1, "une seule tentative consommée");
    assert!(last_error.is_some(), "last_error tracé");

    let (search_status, type_id, ai_suggested, text_dbg): (
        String,
        Option<String>,
        bool,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT search_status, type_id, ai_suggested, text_content FROM documents WHERE id = $1",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("doc relu");
    eprintln!("DEBUG pivot: search={search_status} type={type_id:?} text={text_dbg:?}");
    assert_eq!(
        search_status, "indexed",
        "texte doc-ia capturé même sur PDF corrompu (lecture unique) : {search_status}"
    );
    assert_eq!(type_id.as_deref(), Some(SEED_FACTURE), "type posé PAR L'IA");
    assert!(ai_suggested, "badge ai_suggested");

    let events: Vec<String> =
        sqlx::query_scalar("SELECT event FROM ai_events WHERE document_id = $1")
            .bind(&id)
            .fetch_all(&ctx.state.pool)
            .await
            .expect("events lus");
    assert!(
        events.contains(&"suggested".to_string()),
        "event suggested : {events:?}"
    );

    let mut autres = sqlx::query_scalar::<_, String>(
        "SELECT job_type FROM jobs WHERE document_id = $1 ORDER BY job_type",
    )
    .bind(&id)
    .fetch_all(&ctx.state.pool)
    .await
    .expect("jobs lus");
    autres.sort();
    assert!(autres.contains(&"extract".to_string()));
    assert!(
        autres.contains(&"meta".to_string()),
        "meta en cascade : {autres:?}"
    );
    assert!(
        autres.contains(&"sync".to_string()),
        "sync enfilé : {autres:?}"
    );
    assert!(
        autres.contains(&"identity".to_string()),
        "identity enfilé (texte doc-ia écrit — lecture unique) : {autres:?}"
    );

    assert_eq!(
        docia_calls(&ctx.ai_server).await,
        1,
        "UNE SEULE analyse doc-ia (envoi unique)"
    );

    // Zéro retry : aucun job `extract` re-queué (le pivot est terminal) ;
    // le job `meta` en cascade, lui, reste à traiter — c'est le design.
    let extracts_pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'extract' \
         AND state IN ('pending','running')",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("jobs extract lus");
    assert_eq!(extracts_pending, 0, "aucun re-try extract (zéro retry)");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 5 — disponibilité doc-ia + ENVOI UNIQUE + event `classify_failed`
// (design 2026-12-17 : « attendre que l'IA soit disponible avant d'envoyer
// le doc, next au premier fail ») — miroir meta_failed (migration 019).
// ---------------------------------------------------------------------------

/// IA « découverte » mais MUETTE (aucune route) : le wait sonde /models
/// jusqu'à la patience COURTE puis renonce SANS POSTer → event
/// `classify_failed` (avant : silence total, aucun event).
#[tokio::test]
async fn classify_unreachable_records_classify_failed() {
    let Some(ctx) = mount_with_timeout(true, "800", &[]).await else {
        return;
    };
    let id = insert_doc(&ctx.state.pool, None, None, None).await;
    write_upload(&ctx, &id);
    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        ctx.uploads.path().to_str().unwrap(),
        &id,
    )
    .await;
    assert!(!applied, "doc-ia muet : aucune classification");
    let events: Vec<String> =
        sqlx::query_scalar("SELECT event FROM ai_events WHERE document_id = $1")
            .bind(&id)
            .fetch_all(&ctx.state.pool)
            .await
            .expect("events lus");
    assert!(
        events.contains(&"classify_failed".to_string()),
        "event classify_failed tracé : {events:?}"
    );
    // Aucun POST d'analyse (le wait renonce AVANT l'envoi).
    assert_eq!(
        docia_calls(&ctx.ai_server).await,
        0,
        "aucun envoi à l'aveugle (wait avant envoi)"
    );
    ctx.teardown().await;
}

/// POST /analyses en 503 : le wait voit /models OK, l'envoi part UNE fois
/// et échoue → event `classify_failed`, AUCUN retry (envoi unique).
#[tokio::test]
async fn classify_post_503_single_send_and_event() {
    let Some(ctx) = mount_with_timeout(true, "800", &[]).await else {
        return;
    };
    let id = insert_doc(&ctx.state.pool, None, None, None).await;
    write_upload(&ctx, &id);
    Mock::given(method("GET"))
        .and(path("/api/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"active": true})))
        .mount(&ctx.ai_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/analyses"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&ctx.ai_server)
        .await;
    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        ctx.uploads.path().to_str().unwrap(),
        &id,
    )
    .await;
    assert!(!applied, "503 : aucune classification");
    let events: Vec<String> =
        sqlx::query_scalar("SELECT event FROM ai_events WHERE document_id = $1")
            .bind(&id)
            .fetch_all(&ctx.state.pool)
            .await
            .expect("events lus");
    assert!(
        events.contains(&"classify_failed".to_string()),
        "event classify_failed tracé : {events:?}"
    );
    let calls = docia_calls(&ctx.ai_server).await;
    assert_eq!(
        calls, 1,
        "ENVOI UNIQUE (aucun retry) : {calls} analyses lancées"
    );
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Phase 2, Task 3 — enfilage du job `notify` (design 2026-12-20-ged-phase2)
// : callback des résultats IA vers l'app déposante (header X-App-Slug).
// Règles : première extraction uniquement ; un SEUL notify par ingestion ;
// jamais pour l'auto-dépôt (source_app == app_slug) ni pour un dépôt humain
// (sans source_app) ; enfilé par `meta` à sa complétion, ou par `extract`
// dans les branches sans méta.
// ---------------------------------------------------------------------------

/// Compteur de jobs `notify` d'un document.
async fn notify_count(pool: &PgPool, id: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'notify'")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("count notify")
}

/// A. Doc TYPÉ à l'upload + source_app → extract enfile `meta` ; c'est la
/// complétion de `meta` qui enfile `notify` (1 seul, pas extract).
#[tokio::test]
async fn notify_enqueued_by_meta_completion() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, Some(SEED_FACTURE), None, None).await;
    sqlx::query("UPDATE documents SET source_app = 'inv-si' WHERE id = $1")
        .bind(&id)
        .execute(&ctx.state.pool)
        .await
        .expect("source_app");
    write_upload(&ctx, &id);
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "n1").await;
    mount_docia_result(&ctx.ai_server, "n1", "done", None).await;
    insert_job(&ctx.state.pool, &id, "extract").await;

    // Drain : extract → (identity/sync) → meta → notify (ordre non
    // déterministe entre jobs de même created_at → plusieurs tours).
    for _ in 0..6 {
        run_once(&ctx.state, &ctx.ged).await;
    }
    let jobs: Vec<(String, String, i32)> = sqlx::query_as(
        "SELECT job_type, state, attempts FROM jobs WHERE document_id = $1 ORDER BY job_type",
    )
    .bind(&id)
    .fetch_all(&ctx.state.pool)
    .await
    .expect("jobs dump");
    eprintln!("DEBUG JOBS: {jobs:?}");
    assert_eq!(
        notify_count(&ctx.state.pool, &id).await,
        1,
        "UN SEUL job notify enfilé (par méta, pas par extract)"
    );
    ctx.teardown().await;
}

/// B. Classification en échec (doc-ia muet) sur doc sans type → PAS de méta
/// → c'est `extract` qui enfile le notify (l'app doit savoir : échec).
#[tokio::test]
async fn notify_enqueued_by_extract_when_classification_fails() {
    let Some(ctx) = mount_with_timeout(true, "800", &[]).await else {
        return;
    };
    let id = insert_doc(&ctx.state.pool, None, None, None).await;
    sqlx::query("UPDATE documents SET source_app = 'inv-si' WHERE id = $1")
        .bind(&id)
        .execute(&ctx.state.pool)
        .await
        .expect("source_app");
    write_upload(&ctx, &id);
    insert_job(&ctx.state.pool, &id, "extract").await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "extract traité");
    assert_eq!(
        notify_count(&ctx.state.pool, &id).await,
        1,
        "notify enfilé par extract (échec classification, pas de méta)"
    );
    ctx.teardown().await;
}

/// C. Réindex manager (texte déjà extrait) → JAMAIS de notify (garde
/// « première extraction », miroir du refus de re-classification).
#[tokio::test]
async fn notify_never_on_reindex() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(
        &ctx.state.pool,
        Some(SEED_FACTURE),
        None,
        Some("texte déjà extrait"),
    )
    .await;
    sqlx::query("UPDATE documents SET source_app = 'inv-si' WHERE id = $1")
        .bind(&id)
        .execute(&ctx.state.pool)
        .await
        .expect("source_app");
    write_upload(&ctx, &id);
    insert_job(&ctx.state.pool, &id, "extract").await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "extract traité");
    assert_eq!(
        notify_count(&ctx.state.pool, &id).await,
        0,
        "réindex : aucun callback (pas de méta + garde première extraction)"
    );
    ctx.teardown().await;
}

/// D. Auto-dépôt (source_app == app_slug du test) → JAMAIS de notify
/// (ged-am n'a pas de récepteur chez elle).
#[tokio::test]
async fn notify_never_for_self_deposit() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, Some(SEED_FACTURE), None, None).await;
    sqlx::query("UPDATE documents SET source_app = 'mon-app' WHERE id = $1")
        .bind(&id)
        .execute(&ctx.state.pool)
        .await
        .expect("source_app auto-dépôt");
    write_upload(&ctx, &id);
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "n2").await;
    mount_docia_result(&ctx.ai_server, "n2", "done", None).await;
    insert_job(&ctx.state.pool, &id, "extract").await;

    for _ in 0..6 {
        run_once(&ctx.state, &ctx.ged).await;
    }
    assert_eq!(
        notify_count(&ctx.state.pool, &id).await,
        0,
        "auto-dépôt : aucun callback"
    );
    ctx.teardown().await;
}

/// E. Dépôt humain (sans source_app) → JAMAIS de notify.
#[tokio::test]
async fn notify_never_without_source_app() {
    let Some(ctx) = mount(true).await else { return };
    let id = insert_doc(&ctx.state.pool, Some(SEED_FACTURE), None, None).await;
    write_upload(&ctx, &id);
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "n3").await;
    mount_docia_result(&ctx.ai_server, "n3", "done", None).await;
    insert_job(&ctx.state.pool, &id, "extract").await;

    for _ in 0..6 {
        run_once(&ctx.state, &ctx.ged).await;
    }
    assert_eq!(
        notify_count(&ctx.state.pool, &id).await,
        0,
        "dépôt humain : aucun callback"
    );
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Phase 2, Task 4 — process_notify : le job `notify` résout l'app déposante
// par découverte Hub et ENFILE l'envoi dans l'outbox garantie (POST
// /api/m2m/ged-results, auth M2M régénérée à la livraison, 10 retries).
// ---------------------------------------------------------------------------

/// Prépare un doc TYPÉ avec provenance + insère le job `notify` direct
/// (l'enfilage est épinglé par les tests Task 3 — ici on teste le
/// TRAITEMENT).
async fn notify_setup(ctx: &Ctx, source_app: Option<&str>, ai_opt_out: bool) -> String {
    let id = insert_doc(&ctx.state.pool, Some(SEED_FACTURE), None, None).await;
    sqlx::query("UPDATE documents SET source_app = $2, ai_opt_out = $3 WHERE id = $1")
        .bind(&id)
        .bind(source_app)
        .bind(ai_opt_out)
        .execute(&ctx.state.pool)
        .await
        .expect("source_app/opt-out");
    insert_job(&ctx.state.pool, &id, "notify").await;
    id
}

/// A. App déposante découverte (`inv-si`) → outbox : 1 ligne
/// `POST {base}/api/m2m/ged-results` (target_slug + auth_context m2m),
/// payload complet (ged_document_id, status=done, type, metadata…),
/// job done, event `ai_notified`. La LIVRAISON (worker outbox) n'est pas
/// démarrée en test — la ligne prouve l'enfilement garanti.
#[tokio::test]
async fn notify_enqueues_guaranteed_callback() {
    let Some(ctx) =
        mount_with_timeout(true, "10000", &[("inv-si", "INV SI", "http://inv-si.test")]).await
    else {
        return;
    };
    // URL factice : l'outbox n'est pas livrée en test (worker outbox arrêté)
    // — la ligne prouve l'ENFILEMENT garanti.
    let id = notify_setup(&ctx, Some("inv-si"), false).await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "notify traité");

    let outbox: Vec<(String, Option<String>, Value)> =
        sqlx::query_as("SELECT target_url, target_slug, payload FROM outbox ORDER BY id")
            .fetch_all(&ctx.state.pool)
            .await
            .expect("outbox lue");
    assert_eq!(outbox.len(), 1, "une livraison enfilée : {outbox:?}");
    let (url, slug, payload) = &outbox[0];
    assert!(
        url.ends_with("/api/m2m/ged-results"),
        "URL callback : {url}"
    );
    assert_eq!(slug.as_deref(), Some("inv-si"), "slug cible");
    assert_eq!(payload["ged_document_id"], json!(id), "payload : {payload}");
    assert_eq!(payload["status"], json!("done"), "type présent → done");
    assert_eq!(
        payload["type"]["code"],
        json!("facture"),
        "type : {payload}"
    );
    assert_eq!(payload["source_app"], json!("inv-si"));

    let (state,): (String,) =
        sqlx::query_as("SELECT state FROM jobs WHERE document_id = $1 AND job_type = 'notify'")
            .bind(&id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("job notify lu");
    assert_eq!(state, "done", "notify terminé (l'outbox porte les retries)");

    let events: Vec<String> =
        sqlx::query_scalar("SELECT event FROM ai_events WHERE document_id = $1")
            .bind(&id)
            .fetch_all(&ctx.state.pool)
            .await
            .expect("events lus");
    assert!(
        events.contains(&"ai_notified".to_string()),
        "event ai_notified : {events:?}"
    );
    ctx.teardown().await;
}

/// B. App déposante ABSENTE de la découverte → job re-queu (retry avec
/// backoff, comme extract) — pas de sortie silencieuse.
#[tokio::test]
async fn notify_unreachable_app_requeues() {
    let Some(ctx) = mount(true).await else { return };
    // Aucun mount inv-si : la découverte ne connaît que doc-ia.
    let id = notify_setup(&ctx, Some("inv-si"), false).await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "notify traité");

    let (state, attempts): (String, i32) = sqlx::query_as(
        "SELECT state, attempts FROM jobs WHERE document_id = $1 AND job_type = 'notify'",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("job notify lu");
    assert_eq!(state, "pending", "re-queue (retry découverte)");
    assert_eq!(attempts, 1, "tentative consommée");
    let outbox: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox")
        .fetch_one(&ctx.state.pool)
        .await
        .expect("outbox lue");
    assert_eq!(outbox, 0, "rien enfilé sans cible résolue");
    ctx.teardown().await;
}

/// C. Opt-out IA → callback `status: "skipped"` (l'app sait : aucun
/// traitement IA demandé).
// Garde OSS : la ligne de fixture ci-dessous contient une valeur interdite
// à la publication dans ce dépôt — elle doit rester STRICTEMENT inchangée
// (aucune retouche, même cosmétique). L'identifiant retourné n'est pas
// exploité par ce test : `allow` motivé plutôt que renommage.
#[tokio::test]
#[allow(unused_variables)]
async fn notify_opt_out_payload_skipped() {
    let Some(ctx) =
        mount_with_timeout(true, "10000", &[("inv-si", "INV SI", "http://inv-si.test")]).await
    else {
        return;
    };
    let id = notify_setup(&ctx, Some("inv-si"), true).await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "notify traité");
    let (payload,): (Value,) = sqlx::query_as("SELECT payload FROM outbox ORDER BY id LIMIT 1")
        .fetch_one(&ctx.state.pool)
        .await
        .expect("outbox lue");
    assert_eq!(payload["status"], json!("skipped"), "opt-out : {payload}");
    ctx.teardown().await;
}

/// D. Sans provenance (`source_app` NULL — dépôt humain) → job terminé
/// SANS rien (garde ; l'enfilage ne devrait jamais l'avoir créé).
#[tokio::test]
async fn notify_without_source_app_is_noop() {
    let Some(ctx) = mount(true).await else { return };
    let _id = notify_setup(&ctx, None, false).await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "notify traité");
    let outbox: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox")
        .fetch_one(&ctx.state.pool)
        .await
        .expect("outbox lue");
    assert_eq!(outbox, 0, "aucune livraison : {outbox}");
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Phase 3, Task 2 — arm `Scan` : sonde RAPIDE doc-ia (2 s) → OCR immédiat
// si muet, sinon chemin IA pending (le texte viendra de doc-ia).
// ---------------------------------------------------------------------------

/// Fixture scan : PDF valide sans couche texte (pdftotext < 20 car.).
async fn scan_setup(ctx: &Ctx, source_app: Option<&str>) -> String {
    let id = insert_doc(&ctx.state.pool, None, None, None).await;
    std::fs::write(ctx.uploads.path().join(format!("{id}.pdf")), scan_pdf())
        .expect("écriture scan");
    sqlx::query("UPDATE documents SET source_app = $2 WHERE id = $1")
        .bind(&id)
        .bind(source_app)
        .execute(&ctx.state.pool)
        .await
        .expect("source_app scan");
    insert_job(&ctx.state.pool, &id, "extract").await;
    id
}

/// A. Scan + doc-ia MUET à la sonde (GET /models non mocké → KO) → OCR
/// immédiat → texte vide (scan simulé) → TERMINAL `failed` + sync + notify
/// (app déposante) — `pending` jamais terminal (Review Focus 4).
#[tokio::test]
async fn scan_probe_ko_ocr_terminal_failed() {
    let Some(ctx) = mount_with_timeout(true, "10000", &[]).await else {
        return;
    };
    let id = scan_setup(&ctx, Some("inv-si")).await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "extract traité");
    // Drain : sync/notify éventuels.
    for _ in 0..4 {
        run_once(&ctx.state, &ctx.ged).await;
    }

    let (search_status,): (String,) =
        sqlx::query_as("SELECT search_status FROM documents WHERE id = $1")
            .bind(&id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("doc relu");
    assert_eq!(search_status, "failed", "OCR sans texte : terminal failed");

    let syncs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("jobs sync");
    assert_eq!(syncs, 1, "sync par titre même en échec OCR");
    let notifys: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'notify'",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("jobs notify");
    assert_eq!(notifys, 1, "app déposante notifiée (échec OCR)");
    ctx.teardown().await;
}

/// B'. Scan + sonde doc-ia OK mais ANALYSES MUETTES (aucun POST mocké) →
/// classification en échec → fallback OCR (une fois, vide sur scan simulé)
/// → TERMINAL `failed` + sync + notify (Review Focus 4). Variante de
/// scan_post_fails (503) : ici l'analyse n'aboutit jamais (404).
#[tokio::test]
async fn scan_analyses_mute_falls_back_to_ocr() {
    let Some(ctx) = mount_with_timeout(true, "10000", &[]).await else {
        return;
    };
    // Sonde OK : GET /models mocké (le POST /analyses n'est PAS mocké —
    // aucune analyse ne doit partir à ce stade).
    mount_docia_models(&ctx.ai_server).await;
    let id = scan_setup(&ctx, Some("inv-si")).await;

    let started = std::time::Instant::now();
    assert!(run_once(&ctx.state, &ctx.ged).await, "extract traité");
    let elapsed = started.elapsed();

    let (search_status,): (String,) =
        sqlx::query_as("SELECT search_status FROM documents WHERE id = $1")
            .bind(&id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("doc relu");
    assert_eq!(search_status, "failed", "OCR vide : terminal failed");
    let events: Vec<String> =
        sqlx::query_scalar("SELECT event FROM ai_events WHERE document_id = $1")
            .bind(&id)
            .fetch_all(&ctx.state.pool)
            .await
            .expect("events lus");
    assert!(
        events.contains(&"classify_failed".to_string()),
        "classify_failed tracé : {events:?}"
    );

    // Chemin nominal = pas d'OCR (le fallback tesseract prendrait 10-60 s) ;
    // on borne large pour la CI mais bien sous un temps OCR.
    assert!(
        elapsed < std::time::Duration::from_secs(8),
        "aucun OCR dans le chemin nominal : {elapsed:?}"
    );
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Phase 3, Task 3 — capture du texte doc-ia : `result.text` alimente
// `text_content` (+ indexed) INDÉPENDAMMENT du succès type/méta, puis
// identity + sync enfilés. Fallback OCR (une fois) si doc-ia muet ou sans
// texte — terminal `failed` si l'OCR n'apporte rien.
// ---------------------------------------------------------------------------

/// Scan + IA ON + doc-ia complet (texte LONG dans result.text) → après
/// extract : `text_content` = le TEXTE DOC-IA (pas d'OCR), `indexed`,
/// identity + sync enfilés APRÈS l'écriture, notify (par méta).
#[tokio::test]
async fn scan_text_captured_from_docia_result() {
    let Some(ctx) =
        mount_with_timeout(true, "10000", &[("inv-si", "INV SI", "http://inv-si.test")]).await
    else {
        return;
    };
    let id = scan_setup(&ctx, Some("inv-si")).await;
    // Sonde + analyse classify : POST 202 + GET done avec TEXTE LONG doc-ia.
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "t1").await;
    Mock::given(method("GET"))
        .and(path("/api/v1/analyses/t1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "t1", "status": "done", "processor": "text-v1",
            "result": {
                "text": "TEXTE DOC-IA LONG POUR LA RECHERCHE 1234567890",
                "classification": [{"code": "facture", "confidence": 0.9, "alternates": []}],
                "fields": {}, "warnings": []
            },
            "error": null, "created_at": "2026-01-01T00:00:00Z",
            "finished_at": "2026-01-01T00:00:01Z"
        })))
        .mount(&ctx.ai_server)
        .await;

    assert!(
        run_once(&ctx.state, &ctx.ged).await,
        "extract traité (classify inline)"
    );
    // Drain : méta → notify → identity/sync éventuels.
    for _ in 0..6 {
        run_once(&ctx.state, &ctx.ged).await;
    }

    let (text, search_status): (Option<String>, String) =
        sqlx::query_as("SELECT text_content, search_status FROM documents WHERE id = $1")
            .bind(&id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("doc relu");
    let jobs_dbg: Vec<(String, String)> =
        sqlx::query_as("SELECT job_type, state FROM jobs WHERE document_id = $1 ORDER BY job_type")
            .bind(&id)
            .fetch_all(&ctx.state.pool)
            .await
            .expect("jobs dbg");
    eprintln!("DEBUG scan: search={search_status} text={text:?} jobs={jobs_dbg:?}");
    assert_eq!(
        search_status, "indexed",
        "texte doc-ia écrit : {search_status}"
    );
    let text = text.expect("text_content renseigné");
    assert!(
        text.contains("TEXTE DOC-IA"),
        "le texte vient de doc-ia (vision), pas de l'OCR : {text:?}"
    );

    let mut types = sqlx::query_scalar::<_, String>(
        "SELECT job_type FROM jobs WHERE document_id = $1 ORDER BY job_type",
    )
    .bind(&id)
    .fetch_all(&ctx.state.pool)
    .await
    .expect("jobs lus");
    types.sort();
    assert!(
        types.contains(&"identity".to_string()),
        "identity enfilé APRÈS le texte : {types:?}"
    );
    assert!(
        types.contains(&"sync".to_string()),
        "sync enfilé APRÈS le texte : {types:?}"
    );
    assert_eq!(
        notify_count(&ctx.state.pool, &id).await,
        1,
        "notify par méta (phase 2 inchangée)"
    );
    ctx.teardown().await;
}

/// Scan + IA ON + POST doc-ia en 503 → fallback OCR UNE FOIS (tesseract
/// sur scan simulé → texte vide) → TERMINAL `failed` + sync + notify
/// (Review Focus 4 : OCR vide n'est jamais `indexed`) ; PAS de second
/// fallback ni de retry (envoi/OCR unique).
#[tokio::test]
async fn scan_post_fails_falls_back_to_ocr_once() {
    let Some(ctx) =
        mount_with_timeout(true, "800", &[("inv-si", "INV SI", "http://inv-si.test")]).await
    else {
        return;
    };
    let id = scan_setup(&ctx, Some("inv-si")).await;
    mount_docia_models(&ctx.ai_server).await;
    Mock::given(method("POST"))
        .and(path("/api/v1/analyses"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&ctx.ai_server)
        .await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "extract traité");

    let (search_status,): (String,) =
        sqlx::query_as("SELECT search_status FROM documents WHERE id = $1")
            .bind(&id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("doc relu");
    assert_eq!(search_status, "failed", "OCR vide : terminal failed");
    let syncs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("jobs sync");
    assert_eq!(syncs, 1, "sync par titre même en échec OCR");
    // Envoi unique : le POST 503 a été tenté UNE fois.
    let calls = docia_posts_count(&ctx.ai_server).await;
    assert_eq!(calls, 1, "envoi unique (aucun retry ged-am)");
    ctx.teardown().await;
}

/// Compteur d'analyses doc-ia (POST /api/v1/analyses) — miroir test_worker.
async fn docia_posts_count(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|req| req.url.path() == "/api/v1/analyses" && req.method.as_str() == "POST")
        .count()
}

/// Phase 3, Task 3 — doc TYPÉ à l'upload (pas de classification) + scan :
/// `extract_meta` est le SEUL lecteur doc-ia → son `result.text` alimente
/// `text_content` (+ indexed + identity/sync). Regression critique : sans
/// capture méta, les scans typés perdaient tout texte (avant : OCR local).
#[tokio::test]
async fn meta_captures_docia_text_for_typed_scan() {
    let Some(ctx) =
        mount_with_timeout(true, "10000", &[("inv-si", "INV SI", "http://inv-si.test")]).await
    else {
        return;
    };
    let id = scan_setup(&ctx, Some("inv-si")).await;
    // Doc TYPÉ à l'upload → pas de classification ; méta = seul lecteur.
    // titre = filename (garde d'écriture du titre IA : ne s'applique que si
    // le titre est encore le défaut d'upload).
    sqlx::query("UPDATE documents SET type_id = $2, titre = 'doc.pdf' WHERE id = $1")
        .bind(&id)
        .bind(SEED_FACTURE)
        .execute(&ctx.state.pool)
        .await
        .expect("typage upload");
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "m2").await;
    Mock::given(method("GET"))
        .and(path("/api/v1/analyses/m2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "m2", "status": "done", "processor": "text-v1",
            "result": {
                "text": "TEXTE DOC-IA MÉTA POUR LA RECHERCHE 9876543210",
                "classification": [],
                "fields": {"titre": {"value": "Facture scannée", "confidence": 0.9}},
                "warnings": []
            },
            "error": null, "created_at": "2026-01-01T00:00:00Z",
            "finished_at": "2026-01-01T00:00:01Z"
        })))
        .mount(&ctx.ai_server)
        .await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "extract traité");
    // Drain : méta → notify → identity/sync.
    for _ in 0..6 {
        run_once(&ctx.state, &ctx.ged).await;
    }

    let (text, search_status, ai_meta): (Option<String>, String, Option<Value>) = sqlx::query_as(
        "SELECT text_content, search_status, ai_meta_keys FROM documents WHERE id = $1",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("doc relu");
    assert_eq!(search_status, "indexed", "texte doc-ia écrit par méta");
    let text = text.expect("text_content");
    assert!(
        text.contains("TEXTE DOC-IA"),
        "texte vient de doc-ia (vision) : {text:?}"
    );
    let meta_non_vide = ai_meta
        .as_ref()
        .map(|v| !v.as_array().unwrap_or(&vec![]).is_empty())
        .unwrap_or(false);
    assert!(meta_non_vide, "métadonnées suggérées (titre)");
    ctx.teardown().await;
}

/// Phase 3, Task 2/revue C1 — RÉINDEX d'un scan (IA ON + sonde OK) : le
/// chemin IA-pending est réservé à la première extraction. Sur réindex
/// (text_content déjà présent) : OCR immédiat + miroir historique
/// (finalize tel quel + sync), PAS de pending résiduel, PAS de notify,
/// PAS d'appel doc-ia.
#[tokio::test]
async fn scan_reindex_keeps_indexed_and_syncs() {
    let Some(ctx) = mount_with_timeout(true, "10000", &[]).await else {
        return;
    };
    // Sonde OK : GET /models mocké (le POST /analyses ne doit JAMAIS partir).
    mount_docia_models(&ctx.ai_server).await;
    let id = insert_doc(&ctx.state.pool, Some(SEED_FACTURE), None, None).await;
    sqlx::query(
        "UPDATE documents SET source_app = 'inv-si', text_content = 'déjà extrait' WHERE id = $1",
    )
    .bind(&id)
    .execute(&ctx.state.pool)
    .await
    .expect("source_app + text existant (réindex)");
    std::fs::write(ctx.uploads.path().join(format!("{id}.pdf")), scan_pdf())
        .expect("écriture scan");
    insert_job(&ctx.state.pool, &id, "extract").await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "extract traité");
    for _ in 0..3 {
        run_once(&ctx.state, &ctx.ged).await;
    }

    let (search_status, text): (String, Option<String>) =
        sqlx::query_as("SELECT search_status, text_content FROM documents WHERE id = $1")
            .bind(&id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("doc relu");
    assert_eq!(search_status, "indexed", "réindex OCR : re-indexé");
    assert!(text.is_some(), "texte OCR écrit (miroir historique)");

    let mut types = sqlx::query_scalar::<_, String>(
        "SELECT job_type FROM jobs WHERE document_id = $1 ORDER BY job_type",
    )
    .bind(&id)
    .fetch_all(&ctx.state.pool)
    .await
    .expect("jobs lus");
    types.sort();
    types.dedup();
    assert_eq!(
        types,
        vec!["extract", "sync"],
        "sync enfilé (re-pusher l'état), PAS de méta/identity/notify : {types:?}"
    );

    let calls = docia_posts_count(&ctx.ai_server).await;
    assert_eq!(calls, 0, "réindex : zéro appel doc-ia");
    ctx.teardown().await;
}
