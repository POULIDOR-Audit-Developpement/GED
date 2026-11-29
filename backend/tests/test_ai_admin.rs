// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests tableau de bord IA admin (design 2026-11-29-ged-ia-dashboard) —
//! migration 008 `ai_events`, helper `record_event`, events worker/PUT,
//! endpoints `/api/admin/ai/status` + `/api/admin/ai/stats` (garde ADMIN).
//! IA mockée PAR test (wiremock — jamais d'Ollama en test) ; PostgreSQL
//! réel jetable, skip gracieux sans `HUB_TEST_DATABASE_URL`.

mod common;

use std::sync::Arc;

use common::{
    apply_app_migrations, fresh_pool, generate_key, grant_domains, mount_meili,
    setup_test_db, state_with_jwks, teardown_db, test_config,
};
use ged_am::settings::GedSettings;
use hub_client::state::AppState;
use serde_json::{json, Value};
use sqlx::PgPool;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Contexte dashboard : DB jetable + Meili/hub simulés (`server`) + serveur
/// IA DÉDIÉ (`ai_server`) + router API avec tokens manager/admin/user.
struct Ctx {
    state: Arc<AppState>,
    ged: Arc<GedSettings>,
    manager: String,
    admin: String,
    user: String,
    ai_server: MockServer,
    db_name: String,
}

async fn mount(enabled: bool) -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    mount_meili(&server).await;
    let key = generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let ai_server = MockServer::start().await;
    let mut cfg = test_config(&server);
    cfg.insert("MEILI_URL".to_string(), server.uri());
    cfg.insert("GED_AI_URL".to_string(), ai_server.uri());
    if enabled {
        cfg.insert("GED_AI_ENABLED".to_string(), "1".to_string());
    }
    let ged = Arc::new(GedSettings::from_map(&cfg));
    let state = state_with_jwks(&server, pool, &key, cfg).await;
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    Some(Ctx {
        manager: common::token_for(&key, "chef", "manager"),
        admin: common::token_for(&key, "chef", "admin"),
        user: common::token_for(&key, "alice", "user"),
        ged,
        ai_server,
        state,
        db_name: db.name,
    })
}

impl Ctx {
    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// INSERT direct d'un document (type/flag IA/soft-delete paramétrables) —
/// texte posé : `classify_document` exige un `text_content` non vide.
async fn insert_doc(
    pool: &PgPool,
    type_id: Option<&str>,
    ai_suggested: bool,
    deleted: bool,
) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, ai_suggested, deleted_at, text_content) \
         VALUES ($1, $2, 'Doc IA', 'doc.pdf', $1 || '.pdf', 'application/pdf', 10, $3, \
         'tester', $4, CASE WHEN $5 THEN NOW() ELSE NULL END, 'Facture EDF janvier montant 89,50 euros')",
    )
    .bind(&id)
    .bind(type_id)
    .bind("0".repeat(64))
    .bind(ai_suggested)
    .bind(deleted)
    .execute(pool)
    .await
    .expect("INSERT doc dashboard");
    id
}

// ---------------------------------------------------------------------------
// Task 1 — migration 008 + record_event
// ---------------------------------------------------------------------------

/// Table `ai_events` présente (migration 008 au boot du ctx) et
/// `record_event` insère une ligne relachable.
#[tokio::test]
async fn migration_008_and_record_event() {
    let Some(ctx) = mount(true).await else { return };
    let exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM information_schema.tables \
         WHERE table_name = 'ai_events'",
    )
    .fetch_one(&ctx.state.pool)
    .await
    .expect("SELECT table");
    assert_eq!(exists, 1, "table ai_events créée par la migration 008");

    let doc = insert_doc(&ctx.state.pool, None, false, false).await;
    ged_am::ai::record_event(&ctx.state.pool, &doc, "suggested", Some("facture")).await;
    let row: (String, Option<String>) = sqlx::query_as(
        "SELECT event, type_code FROM ai_events WHERE document_id = $1",
    )
    .bind(&doc)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("SELECT event");
    assert_eq!(row, ("suggested".to_string(), Some("facture".to_string())));
    ctx.teardown().await;
}

/// FK violée (document_id inexistant) → `record_event` ne panique PAS et
/// ne remonte rien (best-effort, Review Focus 3).
#[tokio::test]
async fn record_event_missing_doc_is_quiet() {
    let Some(ctx) = mount(true).await else { return };
    // Ne doit PAS paniquer ni propager d'erreur :
    ged_am::ai::record_event(
        &ctx.state.pool,
        "ffffffff-0000-4000-8000-000000000000",
        "suggested",
        Some("facture"),
    )
    .await;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ai_events")
        .fetch_one(&ctx.state.pool)
        .await
        .expect("COUNT events");
    assert_eq!(count, 0, "aucune ligne insérée (FK violée, loggée)");
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 2 — event `suggested` côté worker
// ---------------------------------------------------------------------------

/// id du type seedé `facture` (both) — migration 006.
const SEED_FACTURE: &str = "85b08343-8246-4b7a-a371-a4559e5b5e82";

/// Chaque classification réussie trace exactement 1 event `suggested` avec
/// le code appliqué.
#[tokio::test]
async fn classify_traces_suggested_event() {
    let Some(ctx) = mount(true).await else { return };
    let doc = insert_doc(&ctx.state.pool, None, false, false).await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": r#"{"type_code":"facture"}"#}}]
        })))
        .mount(&ctx.ai_server)
        .await;

    let applied = ged_am::ai::classify_document(&ctx.state.pool, &ctx.ged, &doc).await;
    assert!(applied, "classification réussie attendue");

    let events: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT event, type_code FROM ai_events WHERE document_id = $1",
    )
    .bind(&doc)
    .fetch_all(&ctx.state.pool)
    .await
    .expect("SELECT events");
    assert_eq!(
        events,
        vec![("suggested".to_string(), Some("facture".to_string()))],
        "exactement 1 event suggested avec le code appliqué"
    );
    ctx.teardown().await;
}
