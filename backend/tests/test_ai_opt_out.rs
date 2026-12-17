// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests de l'opt-out de détection IA (design 2026-12-17-ged-ia-depot-phase1)
//! — Task 1 : exposition `aiOptOut` dans la shape API (`document_item_json`,
//! colonne `documents.ai_opt_out` migration 021). Les Tasks suivantes pinent
//! le champ d'upload `ai_detect`, la garde worker, le pivot d'échec
//! d'extraction et le ticker `ai_failed`.
//!
//! PostgreSQL réel jetable via `HUB_TEST_DATABASE_URL` (skip gracieux sans).

mod common;

use common::{
    app_router, apply_app_migrations, file_part, fresh_pool, grant_domains, multipart_request,
    request, serve, setup_test_db, state_with_jwks, teardown_db, test_config, text_part,
};
use serde_json::json;
use wiremock::MockServer;

/// Contexte de test — miroir de `test_type_optional.rs` : DB jetable +
/// JWKS simulés + router, habilitations complètes pour alice (user).
struct Ctx {
    router: axum::Router,
    pool: sqlx::PgPool,
    manager: String,
    user: String,
    db_name: String,
}

async fn mount() -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    Some(Ctx {
        router: app_router(state.clone()),
        pool: state.pool.clone(),
        manager,
        user,
        db_name: db.name,
    })
}

impl Ctx {
    async fn teardown(self) {
        self.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// INSERT direct minimal (miroir des schémas de test worker) — hors upload,
/// pour piner la shape de LECTURE indépendamment du champ multipart.
async fn insert_doc(pool: &sqlx::PgPool, id: &str, ai_opt_out: bool) {
    sqlx::query(
        "INSERT INTO documents (id, titre, filename, stored_path, size_bytes, \
         sha256, uploaded_by, ai_opt_out) \
         VALUES ($1, 'Doc optout', 'doc.pdf', $2, 2, $3, 'alice', $4)",
    )
    .bind(id)
    .bind(format!("x/{id}.pdf"))
    .bind("a".repeat(64))
    .bind(ai_opt_out)
    .execute(pool)
    .await
    .expect("insert document");
}

/// Task 1 : un document `ai_opt_out=true` expose `"aiOptOut": true` dans le
/// détail (shape `document_item_json`). Avant la Task 1 : clé absente.
#[tokio::test]
async fn detail_exposes_ai_opt_out_true() {
    let Some(ctx) = mount().await else { return };
    insert_doc(&ctx.pool, "11111111-1111-4111-8111-111111111111", true).await;
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/11111111-1111-4111-8111-111111111111",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["aiOptOut"], json!(true), "aiOptOut exposé : {body}");
    ctx.teardown().await;
}

/// Task 1 : le défaut de la colonne (dépôt sans opt-out) reste `false` —
/// la shape n'invente pas d'état.
#[tokio::test]
async fn detail_exposes_ai_opt_out_default_false() {
    let Some(ctx) = mount().await else { return };
    insert_doc(&ctx.pool, "22222222-2222-4222-8222-222222222222", false).await;
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/22222222-2222-4222-8222-222222222222",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["aiOptOut"], json!(false), "défaut false : {body}");
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 2 — champ multipart `ai_detect` (défaut true, lot entier)
// ---------------------------------------------------------------------------

/// `ai_detect=false` → 201 + `items[].aiOptOut == true` (lot entier).
#[tokio::test]
async fn upload_ai_detect_false_opt_out() {
    let Some(ctx) = mount().await else { return };
    let parts = [
        file_part("files", "sans-ia.pdf", "application/pdf", b"st".to_vec()),
        text_part("ai_detect", "false"),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let items = body["items"].as_array().expect("items : {body}");
    assert_eq!(
        items[0]["aiOptOut"],
        json!(true),
        "opt-out appliqué : {body}"
    );
    ctx.teardown().await;
}

/// `ai_detect=true` explicite = comportement par défaut (IA demandée).
#[tokio::test]
async fn upload_ai_detect_true_explicit() {
    let Some(ctx) = mount().await else { return };
    let parts = [
        file_part("files", "avec-ia.pdf", "application/pdf", b"ai".to_vec()),
        text_part("ai_detect", "true"),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(
        body["items"][0]["aiOptOut"],
        json!(false),
        "true explicite : {body}"
    );
    ctx.teardown().await;
}

/// Champ `ai_detect` invalide → 422 AVANT toute écriture : aucun document
/// en base (le temporaire est supprimé par drop, pattern existant).
#[tokio::test]
async fn upload_ai_detect_invalid_422_nothing_written() {
    let Some(ctx) = mount().await else { return };
    let parts = [
        file_part("files", "corrupt.pdf", "application/pdf", b"zz".to_vec()),
        text_part("ai_detect", "peut-être"),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 422, "422 attendu : {body}");
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM documents")
        .fetch_one(&ctx.pool)
        .await
        .expect("count");
    assert_eq!(count, 0, "aucun document écrit : {body}");
    ctx.teardown().await;
}
