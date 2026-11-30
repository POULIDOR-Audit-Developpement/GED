// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Endpoints admin IA (design 2026-11-29-ged-ia-dashboard) — statut du
//! service IA **doc-ia** (sonde best-effort, JAMAIS 500 : injoignable →
//! 200 + `up:false`) et stats de classification (vrais taux via
//! `ai_events`).
//!
//! Garde `RoleLevel::ADMIN` (miroir `documents_admin_router`) : la
//! supervision IA ne fuit pas sur les endpoints publics (`health/deps`
//! inchangé). Seul le worker PARLE à doc-ia pour analyser — ici l'api ne
//! fait que SONDER (`GET /api/v1/models` du service, shape
//! `{active, installed, ollama_ok}`) sous timeout 2 s (miroir
//! `PROBE_TIMEOUT_MS` de health.rs).

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde_json::{json, Value};

use hub_client::auth::{require_role, RoleGuard, RoleLevel};
use hub_client::state::AppState;

use super::detail_response;
use crate::docia;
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

/// `GET /api/admin/ai/status` — santé du service doc-ia (modèle actif /
/// installés / Ollama joignable) + `url` découverte (affichée par le
/// panneau admin, garde ADMIN uniquement). `enabled=false` → réponse
/// immédiate SANS sonde ; sonde injoignable → 200 + `up:false` (jamais
/// 500, miroir health/deps). Shape conservé côté frontend :
/// `{enabled, model, url, container, loaded, available}`.
async fn ai_status(
    State(state): State<Arc<AppState>>,
    Extension(ged): Extension<Arc<GedSettings>>,
    _guard: RoleGuard,
) -> Json<Value> {
    if !ged.ged_ai_enabled {
        return Json(json!({
            "enabled": false,
            "model": Value::Null,
            "url": Value::Null,
            "container": {"up": false, "latency_ms": Value::Null},
            "loaded": [],
            "available": [],
        }));
    }
    // Résolution du service doc-ia : découverte M2M LOCALE (cache — aucun
    // réseau lent). Absent de la découverte → down homogène avec url null.
    let Ok(target) = docia::resolve_docia(&state).await else {
        return Json(down_status(None));
    };
    let base = target.base_url.clone();
    let started = Instant::now();
    let models = match docia::get_models_with_timeout(
        &state,
        Duration::from_millis(PROBE_TIMEOUT_MS),
    )
    .await
    {
        Some(v) => v,
        None => return Json(down_status(Some(&base))),
    };
    let latency_ms = started.elapsed().as_millis() as u64;

    let ollama_ok = models["ollama_ok"].as_bool().unwrap_or(false);
    let active = models["active"].as_str().unwrap_or("").to_string();
    let available: Vec<Value> = models["installed"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|m| {
                    json!({
                        "name": m.as_str().unwrap_or(""),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let loaded: Vec<Value> = if ollama_ok && !active.is_empty() {
        vec![json!({"name": active})]
    } else {
        Vec::new()
    };

    Json(json!({
        "enabled": true,
        "model": models["active"],
        "url": base,
        "container": {"up": ollama_ok, "latency_ms": latency_ms},
        "loaded": loaded,
        "available": available,
    }))
}

/// Réponse « service down » homogène (jamais 500). `url` : api_url
/// découverte du service si connue, sinon null.
fn down_status(url: Option<&str>) -> Value {
    json!({
        "enabled": true,
        "model": Value::Null,
        "url": url.map(|u| json!(u)).unwrap_or(Value::Null),
        "container": {"up": false, "latency_ms": Value::Null},
        "loaded": [],
        "available": [],
    })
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
