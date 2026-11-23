// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Recherche d'identités externes — `GET /api/persons/lookup` (Task 4, plan
//! 2026-11-22-ged-identities-ged-am). Le CRUD fiches (`POST/GET/PUT/DELETE
//! /api/persons*`, Task 5 du plan 2026-11-20-ged-am) est SUPPRIMÉ (Task 7,
//! même plan) : les documents se rattachent désormais aux identités
//! externes Philia (colonnes `ext_*`), et la table `persons` n'est plus
//! qu'un héritage (filet `legacy_person` en metadata, migration 004).
//!
//! - Rôle MANAGER (sous-router write, le rattachement est une action de
//!   gestion) — messages 401/403 byte-exact hub-client (« Token
//!   d'authentification requis » / « Rôle insuffisant. Requis: manager,
//!   Actuel: user »), jamais réécrits ici.
//! - Recherche via le client M2M [`crate::proxy_metier`] : proxy OK →
//!   `person_cache::upsert_many` alimente le cache (specs D4) et la
//!   réponse est `degraded:false` (données fraîches, `cachedAt` null) ;
//!   proxy KO (Err 503 déjà construite, ÉCARTÉE) → repli
//!   `person_cache::search` en `degraded:true` (telephone toujours null :
//!   pas de colonne en cache, `cachedAt` RFC3339, AUCUNE écriture).
//!   Validations 422 : q < 2 caractères (« Recherche trop courte
//!   (2 caractères minimum) »), kind hors {client, salarie} ; `limit`
//!   borné silencieusement 1..50 (défaut 15, miroir cap silencieux de la
//!   pagination items). Réponse : sérialisation EXPLICITE aux clés
//!   épinglées kind/extId/nom/prenom/ville/dateNaissance/telephone/
//!   agencyId/cachedAt.
//! - commit explicite : chaque écriture est un statement sqlx unique
//!   auto-commité AVANT la réponse (miroir items du squelette).

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::error;

use hub_client::auth::{require_role, RoleGuard, RoleLevel};
use hub_client::state::AppState;

use super::detail_response;
use crate::person_cache::{self, PersonCacheRec};
use crate::proxy_metier::{self, PmPerson};

// ---------------------------------------------------------------------------
// Routeur — MANAGER (le rattachement d'un document à une identité est une
// action de gestion)
// ---------------------------------------------------------------------------

/// Routeur persons — fusionné dans [`super::ged_router`], lui-même passé en
/// `extra` à [`hub_client::app::create_router`].
pub fn persons_router(state: Arc<AppState>) -> Router {
    // Lookup d'identités externes (Task 4) : MANAGER, gate par route — un
    // user obtient 403 « Rôle insuffisant. Requis: manager, Actuel: user »
    // byte-exact.
    Router::new()
        .route("/api/persons/lookup", get(persons_lookup))
        .route_layer(Extension(require_role(RoleLevel::MANAGER)))
        .with_state(state)
}

fn db_error(context: &str, err: sqlx::Error) -> Response {
    error!("❌ {context}: {err}");
    detail_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Opération impossible : {err}"),
    )
}

// ---------------------------------------------------------------------------
// Lookup identités externes (Task 4) — GET /api/persons/lookup
// ---------------------------------------------------------------------------

/// Bornes du paramètre limit (brief Task 4 : 1..50, défaut 15) — cap
/// silencieux, miroir de la pagination items du squelette.
const LOOKUP_LIMIT_DEFAULT: u32 = 15;
const LOOKUP_LIMIT_CAP: u32 = 50;

#[derive(Debug, Deserialize)]
struct LookupQuery {
    q: Option<String>,
    kind: Option<String>,
    limit: Option<u32>,
}

/// Item d'un résultat FRAIS (PmPerson du proxy) — clés épinglées camelCase,
/// `cachedAt` null en mode non dégradé. `telephone` porte la donnée fraîche
/// du proxy (seul le mode DÉGRADÉ le met à null : pas de colonne en cache).
fn lookup_item_fresh(person: &PmPerson) -> Value {
    json!({
        "kind": person.kind,
        "extId": person.ext_id,
        "nom": person.nom,
        "prenom": person.prenom,
        "ville": person.ville,
        "dateNaissance": person.date_naissance,
        "telephone": person.telephone,
        "agencyId": person.agency_id,
        "cachedAt": Value::Null,
    })
}

/// Item d'un résultat DÉGRADÉ (PersonCacheRec du cache) — `telephone`
/// toujours null (pas de colonne telephone dans person_cache), `cachedAt`
/// RFC3339.
fn lookup_item_cached(rec: &PersonCacheRec) -> Value {
    json!({
        "kind": rec.ext_kind,
        "extId": rec.ext_id,
        "nom": rec.nom,
        "prenom": rec.prenom,
        "ville": rec.ville,
        "dateNaissance": rec.date_naissance,
        "telephone": Value::Null,
        "agencyId": rec.agency_id,
        "cachedAt": rec.cached_at.to_rfc3339(),
    })
}

/// GET /api/persons/lookup?q=&kind=&limit= — identités externes Philia.
/// Proxy OK → alimentation du cache ([`person_cache::upsert_many`], specs
/// D4) puis `degraded:false` ; proxy KO (Err 503 déjà construite, écartée)
/// → repli cache [`person_cache::search`] en `degraded:true` (AUCUNE
/// écriture). Validations 422 : q < 2 caractères, kind invalide.
async fn persons_lookup(
    State(state): State<Arc<AppState>>,
    Query(query): Query<LookupQuery>,
    _guard: RoleGuard,
) -> Response {
    // Validations (422 forme {"detail": …}, style query-params de
    // parse_date).
    let q = query.q.unwrap_or_default();
    if q.chars().count() < 2 {
        return detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Recherche trop courte (2 caractères minimum)".to_string(),
        );
    }
    let kind = query.kind.as_deref();
    if let Some(kind) = kind {
        if kind != "client" && kind != "salarie" {
            return detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("Kind invalide : « client » ou « salarie » attendu, « {kind} » reçu"),
            );
        }
    }
    let limit = query
        .limit
        .filter(|l| *l >= 1)
        .unwrap_or(LOOKUP_LIMIT_DEFAULT)
        .min(LOOKUP_LIMIT_CAP);

    // Mode frais : proxy-metier, puis alimentation du cache (jamais appelé
    // en mode dégradé — ruling Task 3). L'échec cache est une erreur 500
    // (la base doit écrire, le repli ne masque pas une panne DB).
    match proxy_metier::lookup(&state, Some(&q), None, kind, limit).await {
        Ok(persons) => {
            if let Err(err) = person_cache::upsert_many(&state.pool, &persons).await {
                return db_error("Alimentation cache identités", err);
            }
            Json(json!({
                "degraded": false,
                "results": persons.iter().map(lookup_item_fresh).collect::<Vec<_>>(),
            }))
            .into_response()
        }
        Err(_unavailable) => {
            // Mode dégradé : lecture seule du cache (AUCUNE écriture), la
            // 503 du proxy est écartée au profit du repli local.
            match person_cache::search(&state.pool, &q, kind, limit).await {
                Ok(records) => Json(json!({
                    "degraded": true,
                    "results": records.iter().map(lookup_item_cached).collect::<Vec<_>>(),
                }))
                .into_response(),
                Err(err) => db_error("Recherche cache identités", err),
            }
        }
    }
}
