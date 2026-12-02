// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Routes des seuils de rôles (design 2026-12-02-fiche-personne, Task 1) :
//! - `GET /api/admin/thresholds` (ADMIN) : les 4 seuils `{key, min_role,
//!   default, description}` — valeur effective + défaut seedé + libellé ;
//! - `PUT /api/admin/thresholds/{key}` body `{"min_role": "user"}` (ADMIN) :
//!   upsert immédiat (effet au prochain appel, sans redémarrage) — 404 clé
//!   inconnue, 422 rôle inconnu (jamais d'élévation silencieuse) ;
//! - `GET /api/thresholds` (route read authentifiée VIEWER, lecture seule) :
//!   les 4 valeurs effectives `{persons_lookup: "user", …}` — option A
//!   PINNÉE (arbitrage builder) : le front reflète ce que le serveur
//!   décide, il ne devine aucun seuil. VIEWER (pas USER) : si l'admin
//!   abaisse un seuil à viewer, le viewer doit pouvoir lire les seuils
//!   pour que le front lui montre les bons boutons (l'authentification
//!   reste la gate — review wave finale G1f-2).
//!
//! 401/403 des gates hub-client (route_layer ADMIN / USER) inchangés
//! byte-exact ; les 404/422 métier suivent le pattern `detail_response`.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::info;

use hub_client::auth::{require_role, RoleGuard, RoleLevel};
use hub_client::state::AppState;

use super::detail_response;
use crate::thresholds::{self, THRESHOLDS};

/// Routeur des seuils — fusionné dans [`super::ged_router`]. Deux gates :
/// ADMIN sur `/api/admin/*` (écriture + lecture enrichie), VIEWER (i.e.
/// tout token valide) sur `GET /api/thresholds` (lecture seule, option A —
/// lisible même sous seuils abaissés à viewer).
pub fn thresholds_admin_router(state: Arc<AppState>) -> Router {
    let admin = Router::new()
        .route("/api/admin/thresholds", get(list_thresholds))
        .route("/api/admin/thresholds/{key}", put(set_threshold))
        .route_layer(Extension(require_role(RoleLevel::ADMIN)));
    let read = Router::new()
        .route("/api/thresholds", get(effective_thresholds))
        // VIEWER, pas USER : la route ne sert QU'À lire les seuils (option
        // A) — si l'admin abaisse un seuil (ex. persons_lookup=viewer), un
        // viewer doit encore pouvoir lire les valeurs pour que le front
        // lui montre les bonnes actions ; l'authentification reste la gate
        // (review wave finale G1f-2).
        .route_layer(Extension(require_role(RoleLevel::VIEWER)));
    admin.merge(read).with_state(state)
}

// ---------------------------------------------------------------------------
// GET /api/thresholds — valeurs effectives (lecture authentifiée)
// ---------------------------------------------------------------------------

/// `GET /api/thresholds` — `{persons_lookup: "user", …}` : les 4 valeurs
/// effectives (gate_name des rôles), consommées par le front pour afficher
/// les actions selon les seuils courants.
async fn effective_thresholds(
    State(state): State<Arc<AppState>>,
    _guard: RoleGuard,
) -> Response {
    match thresholds::list_thresholds(&state.pool).await {
        Ok(entries) => Json(Value::Object(
            entries
                .into_iter()
                .map(|(key, role)| (key, Value::from(role.gate_name())))
                .collect(),
        ))
        .into_response(),
        Err(err) => db_error("Lecture des seuils", err),
    }
}

// ---------------------------------------------------------------------------
// GET/PUT /api/admin/thresholds — gestion admin
// ---------------------------------------------------------------------------

/// `GET /api/admin/thresholds` — tableau ordonné des 4 seuils
/// `{key, min_role, default, description}` (min_role = valeur EFFECTIVE,
/// default = défaut seedé migration 018).
async fn list_thresholds(State(state): State<Arc<AppState>>, _guard: RoleGuard) -> Response {
    match thresholds::list_thresholds(&state.pool).await {
        Ok(entries) => {
            let items: Vec<Value> = entries
                .into_iter()
                .map(|(key, effective)| {
                    let def = THRESHOLDS
                        .iter()
                        .find(|def| def.key == key)
                        .expect("clé de THRESHOLDS");
                    json!({
                        "key": key,
                        "min_role": effective.gate_name(),
                        "default": def.default.gate_name(),
                        "description": def.description,
                    })
                })
                .collect();
            Json(Value::Array(items)).into_response()
        }
        Err(err) => db_error("Liste des seuils", err),
    }
}

/// Body de `PUT /api/admin/thresholds/{key}` — rôle minimal attendu.
#[derive(Debug, Deserialize)]
struct ThresholdInput {
    min_role: String,
}

/// `PUT /api/admin/thresholds/{key}` body `{"min_role": "user"}` — 200
/// valeur appliquée (`{"key", "min_role"}`) ; 404 clé inconnue (« Seuil
/// inconnu »), 422 rôle inconnu. L'application est IMMÉDIATE (lecture sans
/// cache par requête gate — épinglé par test).
async fn set_threshold(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    guard: RoleGuard,
    Json(input): Json<ThresholdInput>,
) -> Response {
    // Clé inconnue → 404 (les 4 clés épinglées, aucune autre).
    let Some(def) = THRESHOLDS.iter().find(|def| def.key == key) else {
        return detail_response(StatusCode::NOT_FOUND, "Seuil inconnu".to_string());
    };
    // Rôle inconnu → 422 (miroir RoleLevel::from_role_name — jamais
    // d'élévation silencieuse).
    let Some(role) = RoleLevel::from_role_name(&input.min_role) else {
        return detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Rôle invalide : viewer, user, manager ou admin attendu".to_string(),
        );
    };
    match thresholds::set_threshold(&state.pool, def.key, role).await {
        Ok(()) => {
            // Trace applicative (review wave finale M3) : l'élargissement
            // d'accès est l'action la plus sensible de la feature — qui
            // (sub), quelle clé, quelle valeur appliquée.
            info!(
                sub = %guard.payload().sub,
                key = def.key,
                min_role = %role.gate_name(),
                "Seuil de rôle modifié"
            );
            Json(json!({"key": def.key, "min_role": role.gate_name()})).into_response()
        }
        Err(err) => db_error("Écriture seuil", err),
    }
}

fn db_error(context: &str, err: sqlx::Error) -> Response {
    tracing::error!("❌ {context} : {err}");
    detail_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Opération impossible : {err}"),
    )
}
