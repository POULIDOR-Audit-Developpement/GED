// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Fiches personnes — CRUD `/api/persons` (Task 5, plan 2026-11-20-ged-am),
//! spec GED §4 (persons, garde homonymes) et §5 (API).
//!
//! - Rôles (convention socle) : GET = `require_role(USER)` en `route_layer`
//!   (pattern items du squelette) ; POST/PUT/DELETE = `require_role(MANAGER)`
//!   par route — messages 401/403 byte-exact hub-client (« Token
//!   d'authentification requis » / « Rôle insuffisant. Requis: manager,
//!   Actuel: user »), jamais réécrits ici.
//! - Shape `Person` : `{id, kind, nom, prenom, dossier_ref, notes, actif,
//!   created_at, updated_at}` (rfc3339) ; `GET /{id}` ajoute `documents`
//!   (vide jusqu'à Task 7, qui branchera les `DocumentItem`).
//! - Garde homonymes (spec §4, Review Focus 3) : POST répond TOUJOURS 201 ;
//!   si une fiche ACTIVE de même (lower(nom), lower(prenom), kind) existe,
//!   le corps porte `possible_duplicate: true` — JAMAIS 409 (les homonymes
//!   sont légitimes, le frontend demande confirmation).
//! - `GET /api/persons/lookup` (Task 4, plan 2026-11-22-ged-identities-ged-am)
//!   : recherche d'identités externes Philia via le client M2M
//!   [`crate::proxy_metier`] — MANAGER (sous-router write, le rattachement
//!   est une action de gestion). Proxy OK → `person_cache::upsert_many`
//!   alimente le cache (specs D4) et la réponse est `degraded:false`
//!   (données fraîches, `cachedAt` null) ; proxy KO (Err 503 déjà
//!   construite, ÉCARTÉE) → repli `person_cache::search` en
//!   `degraded:true` (telephone toujours null : pas de colonne en cache,
//!   `cachedAt` RFC3339, AUCUNE écriture). Validations 422 : q < 2
//!   caractères (« Recherche trop courte (2 caractères minimum) »), kind
//!   hors {client, salarie} ; `limit` borné silencieusement 1..50 (défaut
//!   15, miroir cap silencieux de la pagination fiches). Réponse :
//!   sérialisation EXPLICITE aux clés épinglées
//!   kind/extId/nom/prenom/ville/dateNaissance/telephone/agencyId/cachedAt.
//! - DELETE : soft (`actif=false`, « Fiche archivée ») si des documents
//!   référencent la fiche (contrainte FK `documents.person_id` → un hard
//!   delete échouerait sinon), hard (« Fiche supprimée ») sinon ; absent →
//!   404 « Fiche introuvable ».
//! - Pagination : `{items, total, page, page_size}`, défauts 1/20, cap
//!   silencieux 100 ; `q` ILIKE sur nom/prenom/dossier_ref ; tri `nom,
//!   prenom`.
//! - Validation body → 422 shape pydantic v2 (loc `["body","nom"]`, enum
//!   pour `kind`).
//! - commit explicite : chaque écriture est un statement sqlx unique
//!   auto-commité AVANT la réponse (miroir items du squelette).

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::error;

use hub_client::auth::{require_role, RoleGuard, RoleLevel};
use hub_client::state::AppState;

use super::detail_response;
use super::domain::allowed_domains;
use crate::person_cache::{self, PersonCacheRec};
use crate::proxy_metier::{self, PmPerson};
use crate::routes::documents::{
    document_item_json, documents_for_person, recompute_for_person_closure,
};

// ---------------------------------------------------------------------------
// Routeur — GET gated USER, écritures gated MANAGER (par route)
// ---------------------------------------------------------------------------

/// Routeur persons — fusionné dans [`super::ged_router`], lui-même passé en
/// `extra` à [`hub_client::app::create_router`].
pub fn persons_router(state: Arc<AppState>) -> Router {
    // Lecture (user) : route_layer sur les GET, le gate répond AVANT tout
    // accès SQL (pattern items du squelette).
    let read = Router::new()
        .route("/api/persons", get(list_persons))
        .route("/api/persons/{id}", get(get_person))
        .route_layer(Extension(require_role(RoleLevel::USER)));
    // Écriture (manager) : même mécanique, gate par route — un user obtient
    // 403 « Rôle insuffisant. Requis: manager, Actuel: user » byte-exact.
    let write = Router::new()
        .route("/api/persons", post(create_person))
        .route(
            "/api/persons/{id}",
            put(update_person).delete(delete_person),
        )
        // Lookup d'identités externes (Task 4) : MANAGER (le rattachement
        // d'un document à une identité est une action de gestion).
        .route("/api/persons/lookup", get(persons_lookup))
        .route_layer(Extension(require_role(RoleLevel::MANAGER)));
    read.merge(write).with_state(state)
}

// ---------------------------------------------------------------------------
// Représentation — table `persons` (migration 001, spec §4)
// ---------------------------------------------------------------------------

#[derive(Debug, sqlx::FromRow)]
struct Person {
    id: String,
    kind: String,
    nom: String,
    prenom: String,
    dossier_ref: Option<String>,
    notes: Option<String>,
    actif: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

const PERSON_COLUMNS: &str =
    "id, kind, nom, prenom, dossier_ref, notes, actif, created_at, updated_at";

/// Shape `Person` du plan (`possible_duplicate` ajouté par POST uniquement —
/// champ d'avertissement, pas une colonne).
fn person_json(person: &Person) -> Value {
    json!({
        "id": person.id,
        "kind": person.kind,
        "nom": person.nom,
        "prenom": person.prenom,
        "dossier_ref": person.dossier_ref,
        "notes": person.notes,
        "actif": person.actif,
        "created_at": person.created_at.to_rfc3339(),
        "updated_at": person.updated_at.to_rfc3339(),
    })
}

fn db_error(context: &str, err: sqlx::Error) -> Response {
    error!("❌ {context}: {err}");
    detail_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Opération impossible : {err}"),
    )
}

// ---------------------------------------------------------------------------
// Validation body — 422 shape pydantic v2 (spec : erreurs pydantic-shape)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct PersonInput {
    kind: String,
    nom: String,
    prenom: String,
    dossier_ref: Option<String>,
    notes: Option<String>,
}

/// nom/prenom non vides (Field min_length=1, miroir pydantic) et kind ∈
/// {client, salarie} (Enum, miroir pydantic) → sinon 422 shape v2.
fn validate_input(input: &PersonInput) -> Result<(), Response> {
    if input.nom.is_empty() {
        return Err(string_too_short("nom"));
    }
    if input.prenom.is_empty() {
        return Err(string_too_short("prenom"));
    }
    if input.kind != "client" && input.kind != "salarie" {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"detail": [{
                "type": "enum",
                "loc": ["body", "kind"],
                "msg": "Input should be 'client' or 'salarie'",
                "input": input.kind,
                "ctx": {"expected": "'client' or 'salarie'"},
            }]})),
        )
            .into_response());
    }
    Ok(())
}

fn string_too_short(field: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail": [{
            "type": "string_too_short",
            "loc": ["body", field],
            "msg": "String should have at least 1 character",
            "input": "",
            "ctx": {"min_length": 1},
        }]})),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn create_person(
    State(state): State<Arc<AppState>>,
    _guard: RoleGuard,
    Json(input): Json<PersonInput>,
) -> Response {
    if let Err(response) = validate_input(&input) {
        return response;
    }

    // id VARCHAR(36) uuid4 (miroir str(uuid.uuid4()) du template).
    let person_id = uuid::Uuid::new_v4().to_string();
    // Statement unique auto-commité AVANT la réponse (miroir items).
    let created = sqlx::query_as::<_, Person>(&format!(
        "INSERT INTO persons (id, kind, nom, prenom, dossier_ref, notes) \
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING {PERSON_COLUMNS}"
    ))
    .bind(&person_id)
    .bind(&input.kind)
    .bind(&input.nom)
    .bind(&input.prenom)
    .bind(&input.dossier_ref)
    .bind(&input.notes)
    .fetch_one(&state.pool)
    .await;

    match created {
        Ok(person) => {
            // Garde homonymes (spec §4) : fiche ACTIVE même (lower(nom),
            // lower(prenom), kind) → avertissement dans la réponse, JAMAIS
            // de refus (homonymes légitimes — Review Focus 3).
            let duplicate: (bool,) = sqlx::query_as(
                "SELECT EXISTS (SELECT 1 FROM persons \
                 WHERE kind = $1 AND lower(nom) = lower($2) \
                 AND lower(prenom) = lower($3) AND actif = true AND id <> $4)",
            )
            .bind(&person.kind)
            .bind(&person.nom)
            .bind(&person.prenom)
            .bind(&person.id)
            .fetch_one(&state.pool)
            .await
            .unwrap_or((false,));
            let mut body = person_json(&person);
            body["possible_duplicate"] = json!(duplicate.0);
            (StatusCode::CREATED, Json(body)).into_response()
        }
        Err(err) => db_error("Création fiche", err),
    }
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    kind: Option<String>,
    q: Option<String>,
    page: Option<i64>,
    page_size: Option<i64>,
}

const PAGE_SIZE_DEFAULT: i64 = 20;
const PAGE_SIZE_CAP: i64 = 100;

async fn list_persons(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListQuery>,
    _guard: RoleGuard,
) -> Response {
    // Pagination serveur : défauts 1/20, cap silencieux 100, bornes saines
    // (page=0/page_size=0 → défauts, jamais d'offset négatif).
    let page = query.page.filter(|p| *p >= 1).unwrap_or(1);
    let page_size = query
        .page_size
        .filter(|s| *s >= 1)
        .unwrap_or(PAGE_SIZE_DEFAULT)
        .min(PAGE_SIZE_CAP);
    let offset = (page - 1) * page_size;

    // Filtres combinables : kind exact, q ILIKE nom/prenom/dossier_ref.
    // ($1/$2 NULL = filtre absent — une seule requête, tri et fenêtre SQL.)
    let pattern = query.q.as_deref().map(|q| format!("%{q}%"));
    let rows = sqlx::query_as::<_, Person>(&format!(
        "SELECT {PERSON_COLUMNS} FROM persons \
         WHERE ($1::text IS NULL OR kind = $1) \
         AND ($2::text IS NULL OR nom ILIKE $2 OR prenom ILIKE $2 \
         OR dossier_ref ILIKE $2) \
         ORDER BY nom, prenom \
         LIMIT $3 OFFSET $4"
    ))
    .bind(&query.kind)
    .bind(&pattern)
    .bind(page_size)
    .bind(offset)
    .fetch_all(&state.pool)
    .await;

    match rows {
        Ok(items) => {
            let total: (i64,) = sqlx::query_as(
                "SELECT count(*) FROM persons \
                 WHERE ($1::text IS NULL OR kind = $1) \
                 AND ($2::text IS NULL OR nom ILIKE $2 OR prenom ILIKE $2 \
                 OR dossier_ref ILIKE $2)",
            )
            .bind(&query.kind)
            .bind(&pattern)
            .fetch_one(&state.pool)
            .await
            .unwrap_or((0,));
            Json(json!({
                "items": items.iter().map(person_json).collect::<Vec<_>>(),
                "total": total.0,
                "page": page,
                "page_size": page_size,
            }))
            .into_response()
        }
        Err(err) => db_error("Liste fiches", err),
    }
}

async fn get_person(
    State(state): State<Arc<AppState>>,
    Path(person_id): Path<String>,
    guard: RoleGuard,
) -> Response {
    let found = sqlx::query_as::<_, Person>(&format!(
        "SELECT {PERSON_COLUMNS} FROM persons WHERE id = $1"
    ))
    .bind(&person_id)
    .fetch_optional(&state.pool)
    .await;
    match found {
        Ok(Some(person)) => {
            // Documents ACTIFS de la fiche (branché Task 7) — tri
            // date_fin ASC NULLS LAST puis created_at DESC, DocumentItem
            // (shape unique, deleted_at IS NULL). Cloisonnement v2 (Task 3)
            // : habilitations du porteur du token (fail-closed — un user
            // sans domaine voit des documents VIDES, pas 500).
            let domains =
                allowed_domains(&state.pool, guard.payload(), &state.cfg.app_slug).await;
            let documents = match documents_for_person(
                &state.pool,
                &person.id,
                domains.as_ref(),
            )
            .await
            {
                Ok(docs) => docs.iter().map(document_item_json).collect::<Vec<_>>(),
                Err(err) => return db_error("Documents fiche", err),
            };
            let mut body = person_json(&person);
            body["documents"] = json!(documents);
            Json(body).into_response()
        }
        Ok(None) => detail_response(StatusCode::NOT_FOUND, "Fiche introuvable".to_string()),
        Err(err) => db_error("Lecture fiche", err),
    }
}

async fn update_person(
    State(state): State<Arc<AppState>>,
    Path(person_id): Path<String>,
    _guard: RoleGuard,
    Json(input): Json<PersonInput>,
) -> Response {
    if let Err(response) = validate_input(&input) {
        return response;
    }
    let updated = sqlx::query_as::<_, Person>(&format!(
        "UPDATE persons SET kind = $2, nom = $3, prenom = $4, dossier_ref = $5, \
         notes = $6, updated_at = NOW() WHERE id = $1 RETURNING {PERSON_COLUMNS}"
    ))
    .bind(&person_id)
    .bind(&input.kind)
    .bind(&input.nom)
    .bind(&input.prenom)
    .bind(&input.dossier_ref)
    .bind(&input.notes)
    .fetch_optional(&state.pool)
    .await;
    match updated {
        Ok(Some(person)) => Json(person_json(&person)).into_response(),
        Ok(None) => detail_response(StatusCode::NOT_FOUND, "Fiche introuvable".to_string()),
        Err(err) => db_error("Mise à jour fiche", err),
    }
}

async fn delete_person(
    State(state): State<Arc<AppState>>,
    Path(person_id): Path<String>,
    _guard: RoleGuard,
) -> Response {
    // 1. Existence : 404 « Fiche introuvable » avant toute écriture.
    let person_exists = match fetch_exists(&state, &person_id).await {
        Ok(exists) => exists,
        Err(err) => return db_error("Suppression fiche", err),
    };
    if !person_exists {
        return detail_response(StatusCode::NOT_FOUND, "Fiche introuvable".to_string());
    }

    // 2. Documents liés ? (tous, y compris soft-deleted : la FK
    //    documents.person_id → persons(id) interdirait le hard delete.)
    let has_documents = match sqlx::query_as::<_, (bool,)>(
        "SELECT EXISTS (SELECT 1 FROM documents WHERE person_id = $1)",
    )
    .bind(&person_id)
    .fetch_one(&state.pool)
    .await
    {
        Ok((exists,)) => exists,
        Err(err) => return db_error("Suppression fiche", err),
    };

    let done = if has_documents {
        // Soft : la fiche est archivée, l'historique documents reste lié.
        sqlx::query("UPDATE persons SET actif = false, updated_at = NOW() WHERE id = $1")
            .bind(&person_id)
            .execute(&state.pool)
            .await
            .map(|_| json!({ "message": "Fiche archivée" }))
    } else {
        // Hard : aucun document (la FK ne peut pas bloquer).
        sqlx::query("DELETE FROM persons WHERE id = $1")
            .bind(&person_id)
            .execute(&state.pool)
            .await
            .map(|_| json!({ "message": "Fiche supprimée" }))
    };
    match done {
        Ok(body) => {
            // Hook rétention (Task 5) : la clôture (soft delete) rebase les
            // documents SANS dates sur la date de clôture. Best-effort :
            // l'échec est loggé, l'archivage reste la source de vérité.
            if has_documents {
                if let Err(err) = recompute_for_person_closure(&state.pool, &person_id).await {
                    error!("❌ Recalcul rétention clôture fiche ({person_id}) : {err}");
                }
            }
            Json(body).into_response()
        }
        Err(err) => db_error("Suppression fiche", err),
    }
}

/// Existence de la fiche (séparé du compte documents pour des messages
/// d'erreur distincts : 404 « Fiche introuvable » avant toute écriture).
async fn fetch_exists(state: &AppState, person_id: &str) -> Result<bool, sqlx::Error> {
    let row: (bool,) = sqlx::query_as("SELECT EXISTS (SELECT 1 FROM persons WHERE id = $1)")
        .bind(person_id)
        .fetch_one(&state.pool)
        .await?;
    Ok(row.0)
}

// ---------------------------------------------------------------------------
// Lookup identités externes (Task 4) — GET /api/persons/lookup
// ---------------------------------------------------------------------------

/// Bornes du paramètre limit (brief Task 4 : 1..50, défaut 15) — cap
/// silencieux, miroir de la pagination fiches.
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
    // parse_date — la validation BODY reste en shape pydantic v2).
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
