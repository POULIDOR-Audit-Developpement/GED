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
    apply_app_migrations, fresh_pool, generate_key, mount_meili, setup_test_db,
    state_with_jwks, teardown_db, test_config,
};
use ged_am::settings::GedSettings;
use hub_client::state::AppState;
use serde_json::{json, Value};
use sqlx::PgPool;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// id du type seedé `facture` (both, rétention 10 ans) — migration 006.
const SEED_FACTURE: &str = "85b08343-8246-4b7a-a371-a4559e5b5e82";
/// id du type seedé `bulletin_salaire` (applies_to `salarie`) — migration 006.
const SEED_BULLETIN: &str = "20765de9-8f07-4dc3-b91e-90a311edf334";

/// Task 1 — défauts `GED_AI_*` : OFF par défaut (seul `"1"` active), URL/
/// modèle/timeout/extrait conformes au design ; `GED_AI_ENABLED=1` active.
#[test]
fn settings_defaults_ai_off() {
    let d = GedSettings::defaults();
    assert!(!d.ged_ai_enabled);
    assert_eq!(d.ged_ai_url, "http://ai:11434");
    assert_eq!(d.ged_ai_model, "qwen2.5:3b-instruct");
    assert_eq!(d.ged_ai_timeout_ms, 10_000);
    assert_eq!(d.ged_ai_max_text_bytes, 4_000);
    let on = GedSettings::from_map(&common::map(&[("GED_AI_ENABLED", "1")]));
    assert!(on.ged_ai_enabled);
}

// ---------------------------------------------------------------------------
// Task 2 — classify_document (wiremock, AUCUN Ollama en test)
// ---------------------------------------------------------------------------

/// Contexte IA : DB jetable + Meili/hub simulés (`server`) + serveur IA
/// DÉDIÉ (`ai_server` — miroir test_worker, isolation par test).
struct Ctx {
    state: Arc<AppState>,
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
    Some(Ctx {
        state,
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
async fn insert_doc(
    pool: &PgPool,
    type_id: Option<&str>,
    ext_kind: Option<&str>,
    text: &str,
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
    let id = insert_doc(&ctx.state.pool, None, None, "Facture 150 euros").await;
    mount_chat(&ctx.ai_server, r#"{"type_code":"facture"}"#).await;
    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &id).await;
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
    let id = insert_doc(&ctx.state.pool, None, None, "Facture").await;
    // AUCUN mock sur ai_server → 404 : l'IA ne fait jamais échouer, ni typer.
    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &id).await;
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
    let id = insert_doc(&ctx.state.pool, None, None, "Facture").await;
    mount_chat(&ctx.ai_server, "voici mon avis: facture").await;
    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &id).await;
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
    let id = insert_doc(&ctx.state.pool, None, None, "Bulletin de paie janvier").await;
    mount_chat(&ctx.ai_server, r#"{"type_code":"bulletin_salaire"}"#).await;
    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &id).await;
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
    let id = insert_doc(&ctx.state.pool, None, None, "Facture 150 euros").await;
    mount_chat(&ctx.ai_server, r#"{"type_code":"facture"}"#).await;
    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &id).await;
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
    let id = insert_doc(&ctx.state.pool, Some(SEED_FACTURE), None, "Facture").await;
    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &id).await;
    let requests = ctx.ai_server.received_requests().await;
    ctx.ai_server.reset().await;
    assert!(!applied, "doc déjà typé : aucun travail");
    let no_call = requests.map(|r| r.is_empty()).unwrap_or(true);
    assert!(no_call, "aucun appel IA pour un doc déjà typé");
    ctx.teardown().await;
}

