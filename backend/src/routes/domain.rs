// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Cloisonnement RH / Social (Task 3, plan 2026-11-22-ged-am-v2),
//! spec v2 — fail-closed, systématique.
//!
//! - [`allowed_domains`] : `None` = bypass (token service **ou** rôle app
//!   admin) ; `Some(liste)` = habilitations lues en BASE (`user_domains`,
//!   PAS dans le JWT), liste VIDE possible = l'utilisateur ne voit rien
//!   (fail-closed : aucune ligne en base → aucun domaine). Une erreur DB
//!   donne aussi `Some([])` — jamais d'ouverture par défaut.
//! - Clause SQL systématique sur toute requête documents/deadlines/types :
//!   `AND (t.domain = 'both' OR t.domain = ANY($n::text[]))` — un type de
//!   domaine `both` (p.ex. contrat) reste visible à tout utilisateur
//!   habilité, les types `rh`/`medicosocial` exigent l'habilitation
//!   correspondante. `Some([])` → liste vide SANS requête.
//! - [`ensure_document_allowed`] : garde d'accès à UN document (download,
//!   partage) — 403 « Domaine non habilité » hors habilitations (un id
//!   inconnu reste 404 côté appelant).
//! - [`admin_domains_router`] : `/api/admin/domains` gated ADMIN en
//!   `route_layer` — GET liste ordonnée `{sub, domain}`, POST `{sub,
//!   domain}` (422 sub vide / domain hors {rh, medicosocial} ; 409 doublon
//!   PK), DELETE `{sub}/{domain}` (200 `{"message"}`, 404 absent).

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::error;

use hub_client::auth::{require_role, RoleLevel, TokenPayload};
use hub_client::state::AppState;

use super::detail_response;

/// Domaines habilitables (contrainte CHECK `user_domains.domain`) — « both »
/// est un domaine de TYPE (visible à tout habilité), pas une habilitation.
const HABILITABLE_DOMAINS: [&str; 2] = ["rh", "medicosocial"];

/// Habilitations du porteur du token : `None` = bypass (service **ou**
/// rôle app ≥ admin), `Some(liste)` = domaines en base (vide = fail-closed).
pub async fn allowed_domains(
    pool: &sqlx::PgPool,
    payload: &TokenPayload,
    app_slug: &str,
) -> Option<Vec<String>> {
    if payload.is_service_account()
        || payload.get_app_role_level(app_slug) >= RoleLevel::ADMIN.level()
    {
        return None;
    }
    match sqlx::query_as::<_, (String,)>("SELECT domain FROM user_domains WHERE sub = $1")
        .bind(&payload.sub)
        .fetch_all(pool)
        .await
    {
        Ok(rows) => Some(rows.into_iter().map(|(domain,)| domain).collect()),
        Err(err) => {
            // Fail-closed : une base injoignable ne doit JAMAIS élargir la
            // visibilité — l'utilisateur est traité sans habilitation.
            error!("❌ Lecture user_domains ({}) : {err}", payload.sub);
            Some(Vec::new())
        }
    }
}

/// Un type de domaine est-il visible pour ces habilitations ? `None` =
/// bypass ; sinon fail-closed STRICT (review B) : SANS habilitation
/// (`Some([])`) même les types « both » sont inaccessibles — « Some([])
/// = ne voit rien », y compris le download des octets et le dépôt vers
/// un type `both`. Les chemins SQL gèrent déjà la liste vide avant la
/// clause (réponses vides sans requête).
pub fn type_allowed(domains: Option<&Vec<String>>, type_domain: &str) -> bool {
    match domains {
        None => true,
        Some(list) => {
            !list.is_empty() && (type_domain == "both" || list.iter().any(|d| d == type_domain))
        }
    }
}

/// Garde d'accès à UN document (download, partage, refresh) : `Err(403 «
/// Domaine non habilité »)` si le domaine du TYPE du document est hors
/// habilitations — habilitations vides comprises (fail-closed strict,
/// review B). Un id inconnu reste 404 côté appelant. Document SANS type
/// (`None` — design 2026-11-29 : `documents.type_id` nullable) : visible
/// par tous, équivalent « both », aucune requête.
pub async fn ensure_document_allowed(
    pool: &sqlx::PgPool,
    payload: &TokenPayload,
    app_slug: &str,
    type_id: Option<&str>,
) -> Result<(), Response> {
    let Some(type_id) = type_id else {
        return Ok(());
    };
    let domains = allowed_domains(pool, payload, app_slug).await;
    if domains.is_none() {
        return Ok(());
    }
    let type_domain =
        match sqlx::query_as::<_, (String,)>("SELECT domain FROM document_types WHERE id = $1")
            .bind(type_id)
            .fetch_optional(pool)
            .await
        {
            Ok(Some((domain,))) => domain,
            Ok(None) => return Ok(()),
            Err(err) => {
                error!("❌ Lecture domaine type ({type_id}) : {err}");
                return Err(detail_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Opération impossible : {err}"),
                ));
            }
        };
    if type_allowed(domains.as_ref(), &type_domain) {
        Ok(())
    } else {
        Err(forbidden_domain())
    }
}

/// 403 fail-closed — message unique du cloisonnement (upload, download,
/// partage). `pub(crate)` : réutilisée par la garde vide-habilitation de
/// l'upload (design 2026-12-02-fiche-personne — même message byte-exact).
pub(crate) fn forbidden_domain() -> Response {
    detail_response(StatusCode::FORBIDDEN, "Domaine non habilité".to_string())
}

fn db_error(context: &str, err: sqlx::Error) -> Response {
    error!("❌ {context}: {err}");
    detail_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Opération impossible : {err}"),
    )
}

// ---------------------------------------------------------------------------
// Routeur admin — /api/admin/domains (ADMIN en route_layer)
// ---------------------------------------------------------------------------

/// Routeur admin des habilitations — fusionné dans [`super::ged_router`].
pub fn admin_domains_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/admin/domains", get(list_domains).post(create_domain))
        .route("/api/admin/domains/{sub}/{domain}", delete(delete_domain))
        .route_layer(Extension(require_role(RoleLevel::ADMIN)))
        .with_state(state)
}

#[derive(Debug, sqlx::FromRow)]
struct UserDomain {
    sub: String,
    domain: String,
}

fn user_domain_json(row: &UserDomain) -> Value {
    json!({"sub": row.sub, "domain": row.domain})
}

async fn list_domains(
    State(state): State<Arc<AppState>>,
    _guard: hub_client::auth::RoleGuard,
) -> Response {
    // Ordonnée (sub, domain) — listing admin déterministe.
    let rows = sqlx::query_as::<_, UserDomain>(
        "SELECT sub, domain FROM user_domains ORDER BY sub ASC, domain ASC",
    )
    .fetch_all(&state.pool)
    .await;
    match rows {
        Ok(rows) => {
            Json(json!(rows.iter().map(user_domain_json).collect::<Vec<_>>())).into_response()
        }
        Err(err) => db_error("Liste habilitations", err),
    }
}

#[derive(Debug, Deserialize)]
struct DomainInput {
    sub: String,
    domain: String,
}

async fn create_domain(
    State(state): State<Arc<AppState>>,
    _guard: hub_client::auth::RoleGuard,
    Json(input): Json<DomainInput>,
) -> Response {
    // Validations body → 422 {"detail": "..."} (miroir v1).
    if input.sub.trim().is_empty() {
        return detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Sub requis : identifiant utilisateur attendu".to_string(),
        );
    }
    if !HABILITABLE_DOMAINS.contains(&input.domain.as_str()) {
        return detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Domaine invalide : rh ou medicosocial attendu".to_string(),
        );
    }
    let inserted = sqlx::query("INSERT INTO user_domains (sub, domain) VALUES ($1, $2)")
        .bind(input.sub.trim())
        .bind(&input.domain)
        .execute(&state.pool)
        .await;
    match inserted {
        Ok(_) => (
            StatusCode::CREATED,
            Json(json!({"sub": input.sub.trim(), "domain": input.domain})),
        )
            .into_response(),
        Err(err) => {
            // Doublon PK (sub, domain) → 409 (violation UNIQUE mappée,
            // race-safe — miroir document_types).
            if let Some(db) = err.as_database_error() {
                if db.is_unique_violation() {
                    return detail_response(
                        StatusCode::CONFLICT,
                        "Habilitation déjà présente".to_string(),
                    );
                }
            }
            db_error("Création habilitation", err)
        }
    }
}

async fn delete_domain(
    State(state): State<Arc<AppState>>,
    Path((sub, domain)): Path<(String, String)>,
    _guard: hub_client::auth::RoleGuard,
) -> Response {
    let done = sqlx::query("DELETE FROM user_domains WHERE sub = $1 AND domain = $2")
        .bind(&sub)
        .bind(&domain)
        .execute(&state.pool)
        .await;
    match done {
        Ok(result) if result.rows_affected() == 1 => {
            Json(json!({ "message": "Habilitation retirée" })).into_response()
        }
        Ok(_) => detail_response(
            StatusCode::NOT_FOUND,
            "Habilitation introuvable".to_string(),
        ),
        Err(err) => db_error("Suppression habilitation", err),
    }
}
