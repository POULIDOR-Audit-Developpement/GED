// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Sondes de dépendances — `GET /api/health/deps` (vague 1 supervision).
//!
//! Pourquoi : `/api/health(detailed)` (socle) ne sonde NI PostgreSQL NI
//! Meilisearch — une panne de l'index de recherche est MASQUÉE côté
//! utilisateur par le repli SQL dégradé (`degraded: true`), et aucun
//! superviseur externe ne peut la voir. Cette route app-side (jamais le
//! socle : hub-client vendu dans le repo, éviter la divergence template)
//! sonde les deux dépendances et répond **toujours 200** avec
//! `status: healthy | degraded` — un cron / uptime-kuma / uptime robot
//! s'y branche sans token (convention socle : `/api/health*` est public,
//! le healthcheck container du compose l'exige).
//!
//! Shape :
//! ```json
//! {
//!   "status": "healthy" | "degraded",
//!   "app": "ged-am",
//!   "timestamp": "…",
//!   "checks": {
//!     "postgres":    { "status": "up" | "down", "latency_ms": 1 },
//!     "meilisearch": { "status": "up" | "down", "latency_ms": 3 }
//!   }
//! }
//! ```
//! Dégradé dès qu'UNE sonde est `down` (jamais 500, jamais de panic).

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};
use tracing::error;

use hub_client::state::AppState;

use crate::settings::GedSettings;

/// Timeout d'UNE sonde — une dépendance suspendue ne doit pas retenir la
/// réponse au-delà (le superviseur a ses propres seuils, l'app reste
/// serviable).
const PROBE_TIMEOUT_MS: u64 = 2000;

/// Routeur sondes — fusionné dans [`super::ged_router`].
pub fn health_deps_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/health/deps", get(health_deps))
        .with_state(state)
}

fn probe(status: &str, started: Instant) -> Value {
    json!({
        "status": status,
        "latency_ms": started.elapsed().as_millis() as u64,
    })
}

async fn health_deps(
    State(state): State<Arc<AppState>>,
    axum::Extension(ged): axum::Extension<Arc<GedSettings>>,
) -> Json<Value> {
    // Sonde PostgreSQL — SELECT 1 sous timeout court (pool fermé/injoignable
    // → down, jamais panic).
    let started = Instant::now();
    let postgres = match tokio::time::timeout(
        Duration::from_millis(PROBE_TIMEOUT_MS),
        sqlx::query_as::<_, (i32,)>("SELECT 1").fetch_one(&state.pool),
    )
    .await
    {
        Ok(Ok(_)) => probe("up", started),
        Ok(Err(err)) => {
            error!("❌ Sonde postgres : {err}");
            probe("down", started)
        }
        Err(_) => {
            error!("❌ Sonde postgres : timeout {} ms", PROBE_TIMEOUT_MS);
            probe("down", started)
        }
    };

    // Sonde Meilisearch — GET /health best-effort (bool pur, timeout
    // MEILI_TIMEOUT_MS côté client).
    let started = Instant::now();
    let meili_ok = crate::meili::MeiliClient::from_settings(&ged)
        .healthy()
        .await;
    let meilisearch = probe(if meili_ok { "up" } else { "down" }, started);

    let degraded = postgres["status"] == "down" || meilisearch["status"] == "down";
    Json(json!({
        "status": if degraded { "degraded" } else { "healthy" },
        "app": state.cfg.app_slug,
        "timestamp": state.clock.now_utc().to_rfc3339(),
        "checks": { "postgres": postgres, "meilisearch": meilisearch },
    }))
}
