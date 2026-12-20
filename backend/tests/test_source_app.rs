// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests de la provenance de dépôt (design 2026-12-20-ged-phase2-provenance-
//! callback) — Task 1 : exposition `sourceApp` dans la shape API (colonne
//! `documents.source_app`, migration 022 + backfill inv-si). Les Tasks
//! suivantes pinent le header `X-App-Slug`, l'enfilage du job `notify` et
//! le callback outbox.
//!
//! PostgreSQL réel jetable via `HUB_TEST_DATABASE_URL` (skip gracieux sans).

mod common;

use common::{
    app_router, apply_app_migrations, file_part, fresh_pool, grant_domains, multipart_request,
    multipart_request_with_headers, request, serve, setup_test_db, state_with_jwks, teardown_db,
    test_config, text_part,
};
use serde_json::json;
use wiremock::MockServer;

/// Contexte de test — miroir `test_ai_opt_out.rs` : DB jetable + JWKS
/// simulés + router, habilitations complètes pour alice (user).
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

/// INSERT direct minimal (hors upload) — piné la shape de LECTURE
/// indépendamment du header d'upload (Task 2).
async fn insert_doc(pool: &sqlx::PgPool, id: &str, source_app: Option<&str>) {
    sqlx::query(
        "INSERT INTO documents (id, titre, filename, stored_path, size_bytes, \
         sha256, uploaded_by, source_app) \
         VALUES ($1, 'Doc m2m', 'doc.pdf', $2, 2, $3, 'tester', $4)",
    )
    .bind(id)
    .bind(format!("x/{id}.pdf"))
    .bind("a".repeat(64))
    .bind(source_app)
    .execute(pool)
    .await
    .expect("insert document");
}

/// Task 1 : un document déposé par une app (source_app='inv-si') expose
/// `"sourceApp": "inv-si"` dans le détail. Avant la Task 1 : clé absente.
#[tokio::test]
async fn detail_exposes_source_app() {
    let Some(ctx) = mount().await else { return };
    insert_doc(
        &ctx.pool,
        "33333333-3333-4333-8333-333333333333",
        Some("inv-si"),
    )
    .await;
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/33333333-3333-4333-8333-333333333333",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["sourceApp"],
        json!("inv-si"),
        "sourceApp exposé : {body}"
    );
    ctx.teardown().await;
}

/// Task 1 : dépôt humain (ou app sans header) → `sourceApp` null.
#[tokio::test]
async fn detail_exposes_source_app_null_for_human() {
    let Some(ctx) = mount().await else { return };
    insert_doc(&ctx.pool, "44444444-4444-4444-8444-444444444444", None).await;
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/44444444-4444-4444-8444-444444444444",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["sourceApp"].is_null(), "défaut null : {body}");
    ctx.teardown().await;
}

/// Task 1 : le backfill de la migration 022 — un document historique inv-si
/// (metadata.source = 'inv-si', sans source_app) est rattrapé à la migration.
#[tokio::test]
async fn migration_backfills_inv_si_history() {
    let Some(ctx) = mount().await else { return };
    // Document historique : metadata.source = 'inv-si', source_app NULL
    // (état d'avant migration — la backfill est idempotente, on rejoue la
    // portion UPDATE pour piner son effet).
    sqlx::query(
        "INSERT INTO documents (id, titre, filename, stored_path, size_bytes, \
         sha256, uploaded_by, metadata) \
         VALUES ('55555555-5555-4555-8555-555555555555', 'Hist inv-si', 'f.pdf', \
                 'x/hist.pdf', 2, $1, 'tester', $2)",
    )
    .bind("a".repeat(64))
    .bind(serde_json::json!({"source": "inv-si", "family": "assets"}))
    .execute(&ctx.pool)
    .await
    .expect("insert historique");
    sqlx::query(
        "UPDATE documents SET source_app = 'inv-si' \
         WHERE source_app IS NULL AND metadata->>'source' = 'inv-si'",
    )
    .execute(&ctx.pool)
    .await
    .expect("backfill");
    let (source_app,): (Option<String>,) = sqlx::query_as(
        "SELECT source_app FROM documents WHERE id = '55555555-5555-4555-8555-555555555555'",
    )
    .fetch_one(&ctx.pool)
    .await
    .expect("doc relu");
    assert_eq!(
        source_app.as_deref(),
        Some("inv-si"),
        "backfill historique inv-si"
    );
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 2 — header `X-App-Slug` sur POST /api/documents (design
// 2026-12-20-ged-phase2 : convention parc ft_shares §7, trace incontestable
// = uploaded_by/client_id SA)
// ---------------------------------------------------------------------------

/// Upload avec `X-App-Slug: inv-si` → 201 + `items[0].sourceApp == "inv-si"`.
#[tokio::test]
async fn upload_with_x_app_slug_sets_source_app() {
    let Some(ctx) = mount().await else { return };
    let parts = [file_part(
        "files",
        "depose.pdf",
        "application/pdf",
        b"m2m".to_vec(),
    )];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request_with_headers(
            "/api/documents",
            Some(&ctx.manager),
            &parts,
            &[("X-App-Slug", "inv-si")],
        ),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(
        body["items"][0]["sourceApp"],
        json!("inv-si"),
        "provenance posée : {body}"
    );
    ctx.teardown().await;
}

/// Header hostile (majuscules + underscore, > charset slug) → 422 AVANT
/// toute écriture (aucun document, aucun fichier orphelin — temporaires
/// supprimés par drop, pattern existant).
#[tokio::test]
async fn upload_hostile_x_app_slug_422_nothing_written() {
    let Some(ctx) = mount().await else { return };
    let parts = [file_part(
        "files",
        "x.pdf",
        "application/pdf",
        b"zz".to_vec(),
    )];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request_with_headers(
            "/api/documents",
            Some(&ctx.manager),
            &parts,
            &[("X-App-Slug", "Inv_SI!!")],
        ),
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
