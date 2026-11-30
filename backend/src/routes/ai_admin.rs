// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Endpoints admin IA (design 2026-11-29-ged-ia-dashboard) — statut du
//! conteneur Ollama (sonde best-effort, JAMAIS 500 : injoignable → 200 +
//! `up:false`) et stats de classification (vrais taux via `ai_events`).
//!
//! Garde `RoleLevel::ADMIN` (miroir `documents_admin_router`) : la
//! supervision IA ne fuit pas sur les endpoints publics (`health/deps`
//! inchangé). Seul le worker PARLE à Ollama pour classer — ici l'api ne
//! fait que SONDER (`/api/ps`, `/api/tags`) sous timeout 2 s (miroir
//! `PROBE_TIMEOUT_MS` de health.rs).

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde_json::{json, Value};
use tracing::warn;

use hub_client::auth::{require_role, RoleGuard, RoleLevel};
use hub_client::state::AppState;

use super::detail_response;
use crate::settings::GedSettings;

/// Timeout de chaque sonde Ollama (miroir `health.rs::PROBE_TIMEOUT_MS`).
const PROBE_TIMEOUT_MS: u64 = 2000;

/// Routeur admin IA — fusionné dans [`super::ged_router`].
pub fn ai_admin_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/admin/ai/status", get(ai_status))
        .route("/api/admin/ai/stats", get(ai_stats))
        .route_layer(Extension(require_role(RoleLevel::ADMIN)))
        .with_state(state)
}

/// `GET /api/admin/ai/status` — santé du conteneur + modèles (chargés /
/// disponibles) + `url` sondée (affichée par le panneau admin, garde
/// ADMIN uniquement). `enabled=false` → réponse immédiate SANS sonde ;
/// sonde injoignable → 200 + `up:false` (jamais 500, miroir health/deps).
async fn ai_status(
    State(_state): State<Arc<AppState>>,
    Extension(ged): Extension<Arc<GedSettings>>,
    _guard: RoleGuard,
) -> Json<Value> {
    let base = ged.ged_ai_url.trim_end_matches('/');
    if !ged.ged_ai_enabled {
        return Json(json!({
            "enabled": false,
            "model": ged.ged_ai_model,
            "url": base,
            "container": {"up": false, "latency_ms": Value::Null},
            "loaded": [],
            "available": [],
        }));
    }

    let http = match reqwest::Client::builder()
        .timeout(Duration::from_millis(PROBE_TIMEOUT_MS))
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            warn!("🤖 status : client HTTP : {err}");
            return Json(down_status(&ged.ged_ai_model, base));
        }
    };
    let started = Instant::now();
    let ps = http.get(format!("{base}/api/ps")).send().await;
    let latency_ms = started.elapsed().as_millis() as u64;

    let Ok(resp) = ps else {
        return Json(down_status(&ged.ged_ai_model, base));
    };
    if !resp.status().is_success() {
        return Json(down_status(&ged.ged_ai_model, base));
    }
    let body: Value = match resp.json().await {
        Ok(v) => v,
        Err(err) => {
            warn!("🤖 status : /api/ps non JSON : {err}");
            return Json(down_status(&ged.ged_ai_model, base));
        }
    };
    let loaded: Vec<Value> = body["models"]
        .as_array()
        .map(|models| {
            models
                .iter()
                .map(|m| {
                    json!({
                        "name": m["name"].as_str().unwrap_or(""),
                        "size_vram_bytes": m["size_vram"].as_i64().unwrap_or(0),
                        "expires_in_seconds": expires_in_seconds(m["expires_at"].as_str()),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let available: Vec<Value> = match http.get(format!("{base}/api/tags")).send().await {
        Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
            Ok(tags) => tags["models"]
                .as_array()
                .map(|models| {
                    models
                        .iter()
                        .map(|m| {
                            json!({
                                "name": m["name"].as_str().unwrap_or(""),
                                "size_bytes": m["size"].as_i64().unwrap_or(0),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            Err(err) => {
                warn!("🤖 status : /api/tags non JSON : {err}");
                Vec::new()
            }
        },
        Ok(resp) => {
            warn!("🤖 status : /api/tags statut {}", resp.status());
            Vec::new()
        }
        Err(err) => {
            warn!("🤖 status : /api/tags : {err}");
            Vec::new()
        }
    };

    Json(json!({
        "enabled": true,
        "model": ged.ged_ai_model,
        "url": base,
        "container": {"up": true, "latency_ms": latency_ms},
        "loaded": loaded,
        "available": available,
    }))
}

/// Réponse « conteneur down » homogène (jamais 500).
fn down_status(model: &str, url: &str) -> Value {
    json!({
        "enabled": true,
        "model": model,
        "url": url,
        "container": {"up": false, "latency_ms": Value::Null},
        "loaded": [],
        "available": [],
    })
}

/// `expires_at` ISO → secondes restantes (null si absent/passé/illisible).
fn expires_in_seconds(raw: Option<&str>) -> Value {
    let Some(raw) = raw else { return Value::Null };
    match chrono::DateTime::parse_from_rfc3339(raw) {
        Ok(t) => {
            let secs = (t.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_seconds();
            if secs > 0 {
                json!(secs)
            } else {
                Value::Null
            }
        }
        Err(_) => Value::Null,
    }
}

/// `GET /api/admin/ai/stats` — agrégats classification, documents VIVANTS
/// uniquement (ruling builder-check : JOIN documents `deleted_at IS NULL`,
/// périmètre homogène avec `pending` et les listes). Erreur SQL → 500
/// `detail_response` (convention des endpoints DB — revue I1 : JAMAIS de
/// zéros fabriqués ; le « jamais 500 » du design ne concerne que la sonde
/// Ollama du status, dépendance externe).
async fn ai_stats(
    State(state): State<Arc<AppState>>,
    Extension(_ged): Extension<Arc<GedSettings>>,
    _guard: RoleGuard,
) -> Response {
    let pool = &state.pool;
    let (pending, untyped, total): (i64, i64, i64) =
        match sqlx::query_as(
            "SELECT \
           COUNT(*) FILTER (WHERE ai_suggested), \
           COUNT(*) FILTER (WHERE type_id IS NULL), \
           COUNT(*) \
         FROM documents WHERE deleted_at IS NULL",
        )
        .fetch_one(pool)
        .await
        {
            Ok(v) => v,
            Err(err) => {
                return detail_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Stats IA indisponibles : {err}"),
                )
            }
        };

    let mut suggested = 0i64;
    let mut accepted = 0i64;
    let mut corrected = 0i64;
    let mut cleared = 0i64;
    let events = match sqlx::query_as::<_, (String, i64)>(
        "SELECT e.event, COUNT(*) FROM ai_events e \
         JOIN documents d ON d.id = e.document_id \
         WHERE d.deleted_at IS NULL GROUP BY e.event",
    )
    .fetch_all(pool)
    .await
    {
        Ok(v) => v,
        Err(err) => {
            return detail_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Stats IA indisponibles : {err}"),
            )
        }
    };
    for (event, count) in events {
        match event.as_str() {
            "suggested" => suggested = count,
            "accepted" => accepted = count,
            "corrected" => corrected = count,
            "cleared" => cleared = count,
            _ => {}
        }
    }
    let acceptance_rate = if accepted + corrected > 0 {
        json!(accepted as f64 / (accepted + corrected) as f64)
    } else {
        Value::Null
    };

    let by_type_rows = match sqlx::query_as::<_, (String, i64, i64, i64)>(
        "SELECT e.type_code, \
           COUNT(*) FILTER (WHERE e.event = 'suggested'), \
           COUNT(*) FILTER (WHERE e.event = 'accepted'), \
           COUNT(*) FILTER (WHERE e.event = 'corrected') \
         FROM ai_events e \
         JOIN documents d ON d.id = e.document_id \
         WHERE d.deleted_at IS NULL AND e.type_code IS NOT NULL \
           AND e.event IN ('suggested', 'accepted', 'corrected') \
         GROUP BY e.type_code ORDER BY 2 DESC, e.type_code",
    )
    .fetch_all(pool)
    .await
    {
        Ok(v) => v,
        Err(err) => {
            return detail_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Stats IA indisponibles : {err}"),
            )
        }
    };
    let by_type: Vec<Value> = by_type_rows
        .into_iter()
        .map(|(code, sugg, acc, corr)| {
            json!({"type_code": code, "suggested": sugg, "accepted": acc, "corrected": corr})
        })
        .collect();

    Json(json!({
        "documents": {"pending": pending, "untyped": untyped, "total": total},
        "events": {
            "suggested": suggested,
            "accepted": accepted,
            "corrected": corrected,
            "cleared": cleared,
            "acceptance_rate": acceptance_rate,
        },
        "by_type": by_type,
    }))
    .into_response()
}
