// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Seuils de rôles RUNTIME (design 2026-12-02-fiche-personne, Task 1) —
//! les 4 gates dynamiques configurables par l'admin, stockées en DB
//! (table `role_thresholds`, migration 018) et lues SANS CACHE par requête
//! gate (1 ligne PK — volume négligeable, effet immédiat épinglé par test).
//!
//! - [`TH_LOOKUP`] / [`TH_UPLOAD`] / [`TH_EDIT`] / [`TH_CRUD`] : les 4 clés
//!   épinglées (`persons_lookup`, `documents_upload`, `documents_edit`,
//!   `persons_crud`) — défauts seedés `user/user/manager/manager`.
//! - [`min_role`] : lecture effective (`min_role` = ligne DB, défaut seedé
//!   si absente, valeur inconnue → défaut + warn — jamais d'ouverture
//!   silencieuse, miroir `RoleLevel::from_role_name` hub-client).
//! - [`check_threshold`] : LE point d'entrée des gates dynamiques — 403
//!   byte-exact hub-client (« Rôle insuffisant. Requis: {seuil}, Actuel:
//!   {rôle} », format auth.rs:1119 RÉPLIQUÉ via les morceaux `pub` de
//!   hub-client : [`RoleLevel::gate_name`] / [`TokenPayload::get_app_role`])
//!   quand `get_app_role_level(app_slug) < min_role`. Jamais réécrit ailleurs.
//! - [`list_thresholds`] / [`set_threshold`] : lecture/écriture admin
//!   (routes [`crate::routes::thresholds_admin`]).
//!
//! Les rôles hub-client restent la BASE hiérarchique (un rôle ≥ seuil
//! passe) ; les gates dynamiques se posent IN-HANDLER au-dessus d'un
//! `route_layer(VIEWER)`/`USER` (authentification + autorisation minimale).

use sqlx::PgPool;
use tracing::{error, warn};

use hub_client::auth::{RoleLevel, TokenPayload};

use crate::routes::detail_response;
use axum::http::StatusCode;
use axum::response::Response;

// ---------------------------------------------------------------------------
// Clés + définitions épinglées (les 4 seuils du design §5.1)
// ---------------------------------------------------------------------------

/// Recherche d'identités `GET /api/persons/lookup` — défaut `user`.
pub const TH_LOOKUP: &str = "persons_lookup";
/// Dépôt de documents `POST /api/documents` — défaut `user`.
pub const TH_UPLOAD: &str = "documents_upload";
/// Édition/rattachement/statut `PUT /api/documents/{id}` + PATCH status —
/// défaut `manager` (DELETE/analyze/reindex restent MANAGER FIXES).
pub const TH_EDIT: &str = "documents_edit";
/// CRUD fiches `POST/PUT/DELETE /api/persons` + visibilité `notes` —
/// défaut `manager` (pas de changement vs v0.23.0).
pub const TH_CRUD: &str = "persons_crud";

/// Définition d'un seuil : clé, rôle défaut (seed migration 018), libellé
/// affiché par l'écran admin (Task 4).
pub struct ThresholdDef {
    pub key: &'static str,
    pub default: RoleLevel,
    pub description: &'static str,
}

/// Les 4 seuils, ordre épinglé (GET admin, tests `defaults_seeded`).
pub const THRESHOLDS: [ThresholdDef; 4] = [
    ThresholdDef {
        key: TH_LOOKUP,
        default: RoleLevel::USER,
        description: "Recherche d'identités (lookup) — consultation des fiches",
    },
    ThresholdDef {
        key: TH_UPLOAD,
        default: RoleLevel::USER,
        description: "Dépôt de documents (upload)",
    },
    ThresholdDef {
        key: TH_EDIT,
        default: RoleLevel::MANAGER,
        description: "Édition d'un document (PUT, rattachement, statut)",
    },
    ThresholdDef {
        key: TH_CRUD,
        default: RoleLevel::MANAGER,
        description: "Gestion des fiches personnes (créer, modifier, supprimer)",
    },
];

/// Défaut d'une clé (aucune ligne DB) — clé inconnue → ADMIN (fail-closed :
/// une clé qui ne devrait pas exister n'ouvre rien, warn).
fn default_for(key: &str) -> RoleLevel {
    match THRESHOLDS.iter().find(|def| def.key == key) {
        Some(def) => def.default,
        None => {
            warn!("⚠️ Seuil inconnu « {key} » : défaut fail-closed admin");
            RoleLevel::ADMIN
        }
    }
}

// ---------------------------------------------------------------------------
// Lecture / écriture DB
// ---------------------------------------------------------------------------

/// Rôle minimal EFFECTIF d'un seuil : la ligne DB prime, défaut seedé si
/// absente, valeur inconnue en base → défaut + warn (jamais d'ouverture
/// silencieuse — miroir `RoleLevel::from_role_name` → `None` hub-client).
pub async fn min_role(pool: &PgPool, key: &str) -> Result<RoleLevel, sqlx::Error> {
    let fallback = default_for(key);
    let row: Option<(String,)> =
        sqlx::query_as("SELECT min_role FROM role_thresholds WHERE key = $1")
            .bind(key)
            .fetch_optional(pool)
            .await?;
    match row {
        None => Ok(fallback),
        Some((role,)) => match RoleLevel::from_role_name(&role) {
            Some(level) => Ok(level),
            None => {
                warn!(
                    "⚠️ Seuil « {key} » : valeur inconnue « {role} » en base — défaut \
                     « {} » appliqué",
                    fallback.gate_name()
                );
                Ok(fallback)
            }
        },
    }
}

/// Gate dynamique — LE point d'entrée des seuils. `Ok(())` si le rôle de
/// l'app du porteur du token est ≥ seuil effectif, sinon `Err(403)` au
/// format byte-exact hub-client (auth.rs:1119 : « Rôle insuffisant.
/// Requis: {gate_name}, Actuel: {role_name} », role_name = rôle littéral du
/// token, « aucun » si absent). L'échec DB est une 500 (le gate ne peut pas
/// ouvrir par défaut — miroir fail-closed `allowed_domains`).
///
/// **Bypass service/admin** (follow-ups reviews v0.24 — miroir exact de
/// `allowed_domains`, routes/domain.rs) : un token SERVICE (M2M) ou un rôle
/// app ≥ admin traverse AVANT la comparaison de rôle — les seuils gouvernent
/// les humains, pas les services (les apps du parc s'appellent en M2M sans
/// rôle humain ; les seuils ne doivent jamais casser ces flux).
pub async fn check_threshold(
    pool: &PgPool,
    app_slug: &str,
    token: &TokenPayload,
    key: &str,
) -> Result<(), Response> {
    if token.is_service_account()
        || token.get_app_role_level(app_slug) >= RoleLevel::ADMIN.level()
    {
        return Ok(());
    }
    let min = match min_role(pool, key).await {
        Ok(min) => min,
        Err(err) => {
            error!("❌ Lecture seuil « {key} » : {err}");
            return Err(detail_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Opération impossible : {err}"),
            ));
        }
    };
    let user_level = token.get_app_role_level(app_slug);
    if user_level < min.level() {
        let role_name = token.get_app_role(app_slug).unwrap_or("aucun");
        warn!(
            "⛔ Seuil « {key} » non atteint pour {} sur {app_slug} : requis ≥ {}, actuel: \
             {role_name}",
            token.sub,
            min.level()
        );
        return Err(detail_response(
            StatusCode::FORBIDDEN,
            format!(
                "Rôle insuffisant. Requis: {}, Actuel: {role_name}",
                min.gate_name()
            ),
        ));
    }
    Ok(())
}

/// Valeurs effectives des 4 seuils, ordre épinglé de [`THRESHOLDS`] —
/// consommé par `GET /api/thresholds` (front) et `GET /api/admin/thresholds`.
pub async fn list_thresholds(pool: &PgPool) -> Result<Vec<(String, RoleLevel)>, sqlx::Error> {
    let mut out = Vec::with_capacity(THRESHOLDS.len());
    for def in &THRESHOLDS {
        out.push((def.key.to_string(), min_role(pool, def.key).await?));
    }
    Ok(out)
}

/// Écriture d'un seuil (upsert) — consommé par `PUT /api/admin/thresholds/
/// {key}` (clé validée 404 + rôle validé 422 par la route AVANT l'appel).
pub async fn set_threshold(pool: &PgPool, key: &str, role: RoleLevel) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO role_thresholds (key, min_role) VALUES ($1, $2) \
         ON CONFLICT (key) DO UPDATE SET min_role = EXCLUDED.min_role",
    )
    .bind(key)
    .bind(role.gate_name())
    .execute(pool)
    .await
    .map(|_| ())
}
