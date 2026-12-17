// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests `/api/health/deps` (vague 1 supervision) — sonde PostgreSQL +
//! Meilisearch, toujours 200. Pinés :
//! - tout va bien → `healthy`, checks `up` avec `latency_ms` numériques ;
//! - Meili absent (404 sur /health) → `degraded` + meilisearch `down` +
//!   postgres `up` — la panne d'index ne doit plus être masquée par le
//!   repli SQL dégradé côté utilisateur ;
//! - pool PostgreSQL fermé → `degraded` + postgres `down` + meili `up` ;
//! - SANS token → 200 (convention socle `/api/health*` public : le
//!   healthcheck container du compose et les superviseurs externes sont
//!   sans authentification).
//!
//! PostgreSQL réel jetable, skip gracieux sans `DATABASE_URL`.

mod common;

use common::{
    app_router_with_ged, apply_app_migrations, fresh_pool, mount_meili, request, serve,
    setup_test_db, state_with_jwks, teardown_db, test_config,
};
use ged_am::settings::GedSettings;
use hub_client::state::AppState;
use rsa::RsaPrivateKey;
use std::sync::Arc;
use wiremock::MockServer;

/// Contexte de test : state (pool réel + MEILI_URL simulée), router, clé
/// RSA des tokens, nom de base jetable pour le teardown.
struct Ctx {
    state: Arc<AppState>,
    router: axum::Router,
    key: RsaPrivateKey,
    db_name: String,
}

/// DB jetable + serveur wiremock (`with_meili` : mocks Meili neutres —
/// ABSENTS pour le test « Meili en panne », qui répond 404 sur /health).
async fn mount_standard(with_meili: bool) -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    if with_meili {
        mount_meili(&server).await;
    }
    let pool = fresh_pool(&db.url).await;
    Some(build_ctx(&server, db, pool, true).await)
}

impl Ctx {
    fn token(&self, sub: &str, role: &str) -> String {
        common::token_for(&self.key, sub, role)
    }

    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// Assemblage du state + router — `migrate: false` pour un pool DÉJÀ
/// fermé (test « postgres down » : les migrations ont été appliquées avant
/// la fermeture).
async fn build_ctx(
    server: &MockServer,
    db: common::TestDb,
    pool: sqlx::PgPool,
    migrate: bool,
) -> Ctx {
    if migrate {
        apply_app_migrations(&pool).await;
    }
    let key = common::generate_key();
    let mut cfg = test_config(server);
    cfg.insert("MEILI_URL".to_string(), server.uri());
    // Settings AVANT le move de cfg (Task 7b) : la sonde Meili de
    // /api/health/deps lit ged (MEILI_URL du mock), pas state.cfg.
    let ged = Arc::new(GedSettings::from_map(&cfg));
    let state = state_with_jwks(server, pool, &key, cfg).await;
    let router = app_router_with_ged(state.clone(), ged);
    Ctx {
        state,
        router,
        key,
        db_name: db.name,
    }
}

#[tokio::test]
async fn health_deps_all_up() {
    let Some(ctx) = mount_standard(true).await else {
        return;
    };
    let admin = ctx.token("root", "admin");
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/health/deps", Some(&admin), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["status"], "healthy", "{body}");
    assert_eq!(body["checks"]["postgres"]["status"], "up", "{body}");
    assert_eq!(body["checks"]["meilisearch"]["status"], "up", "{body}");
    assert!(
        body["checks"]["postgres"]["latency_ms"].is_u64(),
        "latence numérique : {body}"
    );
    assert!(
        body["checks"]["meilisearch"]["latency_ms"].is_u64(),
        "latence numérique : {body}"
    );
    ctx.teardown().await;
}

/// Le cas visé par la vague 1 : Meili en panne → `degraded` VISIBLE par un
/// superviseur externe (pendant que `/api/documents/search` continue de
/// répondre en repli SQL — côté utilisateur, seul un chip discret le
/// signale).
#[tokio::test]
async fn health_deps_meili_down_is_degraded() {
    // Serveur NU : mount_meili volontairement ABSENT → /health répond 404.
    let Some(ctx) = mount_standard(false).await else {
        return;
    };
    let admin = ctx.token("root", "admin");
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/health/deps", Some(&admin), None),
    )
    .await;
    assert_eq!(status, 200, "jamais 500, même en panne : {body}");
    assert_eq!(body["status"], "degraded", "{body}");
    assert_eq!(body["checks"]["meilisearch"]["status"], "down", "{body}");
    assert_eq!(body["checks"]["postgres"]["status"], "up", "{body}");
    ctx.teardown().await;
}

#[tokio::test]
async fn health_deps_postgres_down_is_degraded() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    mount_meili(&server).await;
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    // Pool FERMÉ : la sonde SELECT 1 doit échouer PROPREMENT (down, pas de
    // panic) pendant que Meili reste up.
    pool.close().await;
    let ctx = build_ctx(&server, db, pool, false).await;
    let admin = ctx.token("root", "admin");
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/health/deps", Some(&admin), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["status"], "degraded", "{body}");
    assert_eq!(body["checks"]["postgres"]["status"], "down", "{body}");
    assert_eq!(body["checks"]["meilisearch"]["status"], "up", "{body}");
    ctx.teardown().await;
}

/// Convention socle : `/api/health*` est PUBLIC — le healthcheck container
/// (`curl -sf http://localhost:8000/api/health`) et les superviseurs
/// externes n'ont pas de JWT.
#[tokio::test]
async fn health_deps_public_without_token() {
    let Some(ctx) = mount_standard(true).await else {
        return;
    };
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/health/deps", None, None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["checks"]["postgres"].is_object(), "{body}");
    ctx.teardown().await;
}
