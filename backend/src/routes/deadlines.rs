// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Échéances de contrats — `GET /api/deadlines?days=30` (Task 8, plan
//! 2026-11-20-ged-am), spec GED §5.
//!
//! - Rôle `user` (lecture) en `route_layer` — 401/403 byte-exact
//!   hub-client, jamais réécrits ici.
//! - Fenêtre : `date_fin IS NOT NULL AND deleted_at IS NULL AND
//!   date_fin <= today + days` — les échéances DÉPASSÉES sont INCLUSES
//!   (Review Focus 5 : regroupement « expirés » côté UI, jamais d'exclusion
//!   silencieuse). `days` défaut 30 ; hors 1..365 (0, négatif, non
//!   numérique, > 365) → défaut 30. Borne incluse.
//! - UNE seule requête JOIN (projection [`super::documents::SELECT_DOCUMENT`]
//!   : JOIN document_types — le LEFT JOIN fiches a disparu en Task 5), tri
//!   `date_fin` ASC, tableau nu de `DocumentItem` (shape unique Task 7).

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::error;

use hub_client::auth::{require_role, RoleLevel};
use hub_client::state::AppState;

use super::detail_response;
use super::documents::{document_item_json, DocumentRow, SELECT_DOCUMENT};
use super::domain::allowed_domains;

/// Routeur deadlines — fusionné dans [`super::ged_router`] (lecture seule).
pub fn deadlines_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/deadlines", get(list_deadlines))
        .route_layer(Extension(require_role(RoleLevel::USER)))
        .with_state(state)
}

/// Fenêtre par défaut (jours) — contrat du plan.
const DAYS_DEFAULT: i64 = 30;

/// `days` accepté : 1..=365 bornes comprises (défaut [`DAYS_DEFAULT`]).
const DAYS_MIN: i64 = 1;
const DAYS_MAX: i64 = 365;

#[derive(Debug, Deserialize)]
struct DeadlinesQuery {
    days: Option<String>,
}

/// `days` effectif : défaut 30 ; hors 1..365 ou non numérique → défaut
/// (valeur invalide = défaut, contrat du brief Task 8).
fn effective_days(raw: Option<&str>) -> i64 {
    match raw {
        None | Some("") => DAYS_DEFAULT,
        Some(value) => match value.parse::<i64>() {
            Ok(days) if (DAYS_MIN..=DAYS_MAX).contains(&days) => days,
            _ => DAYS_DEFAULT,
        },
    }
}

async fn list_deadlines(
    State(state): State<Arc<AppState>>,
    Query(query): Query<DeadlinesQuery>,
    guard: hub_client::auth::RoleGuard,
) -> Response {
    let days = effective_days(query.days.as_deref());
    let horizon = Utc::now().date_naive() + chrono::Duration::days(days);

    // Cloisonnement fail-closed (Task 3 v2) : habilitations en base —
    // `Some([])` → aucune échéance SANS requête (liste 200 vide).
    let domains = allowed_domains(&state.pool, guard.payload(), &state.cfg.app_slug).await;
    if let Some(list) = &domains {
        if list.is_empty() {
            return Json(json!([])).into_response();
        }
    }

    // UNE seule requête JOIN (projection commune, tri croissant — les
    // dépassées remontent en tête, Review Focus 5) + clause domaine v2 :
    // $2 = habilitations (types `both` toujours visibles) ; design
    // 2026-11-29 : un document SANS type est visible par tous.
    let mut sql = format!(
        "{SELECT_DOCUMENT} \
         WHERE d.deleted_at IS NULL AND d.date_fin IS NOT NULL AND d.date_fin <= $1"
    );
    if domains.is_some() {
        sql.push_str(
            " AND (t.domain = 'both' OR t.domain = ANY($2::text[]) \
                      OR d.type_id IS NULL)",
        );
    }
    sql.push_str(" ORDER BY d.date_fin ASC, d.id DESC");
    let mut rows_q = sqlx::query_as::<_, DocumentRow>(&sql).bind(horizon);
    if let Some(list) = &domains {
        rows_q = rows_q.bind(list);
    }
    let rows = rows_q.fetch_all(&state.pool).await;

    match rows {
        Ok(rows) => {
            let items: Vec<Value> = rows.iter().map(document_item_json).collect();
            Json(json!(items)).into_response()
        }
        Err(err) => {
            error!("❌ Vue échéances : {err}");
            detail_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            )
        }
    }
}
