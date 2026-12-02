// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Identités LOCALES clients/salariés — `persons` (design
//! 2026-12-02-ged-identites-locales, Task 1). La GED ne dépend plus de
//! Philia/proxy-metier : les fiches sont créées et gérées DANS la GED, la
//! recherche est locale et toujours disponible (`degraded:false` toujours).
//!
//! - Rôle VIEWER sur TOUT le sous-routeur (gate hub-client minimale) + seuils
//!   RUNTIME in-handler (design 2026-12-02-fiche-personne, Task 1) :
//!   lookup → seuil `persons_lookup` (défaut user), CRUD → seuil
//!   `persons_crud` (défaut manager). Messages 401/403 byte-exact
//!   hub-client (« Token d'authentification requis » / « Rôle insuffisant.
//!   Requis: {seuil}, Actuel: {rôle} »), jamais réécrits ici.
//! - `GET /api/persons/lookup?q=&kind=&limit=&actif=` : ILIKE nom/prénom/
//!   dossier_ref sur `persons` (actives par défaut, `actif=false` =
//!   inactives uniquement — réactivation, follow-ups reviews v0.24.0,
//!   [`crate::persons::lookup_persons`]).
//!   Réponse : forme actuelle CONSERVÉE `{degraded, results}` aux clés
//!   camelCase épinglées (kind/extId/nom/prenom/ville/dateNaissance/
//!   telephone/agencyId/cachedAt — les clés sans colonne locale à null)
//!   PLUS `dossierRef` — compat front stricte (la clé réelle est
//!   `results`, pas `persons`). Validations 422 : q < 2 caractères
//!   (« Recherche trop courte (2 caractères minimum) »), kind hors
//!   {client, salarie} ; `limit` borné silencieusement 1..50 (défaut 15,
//!   miroir cap silencieux de la pagination items).
//! - `POST /api/persons` : création `{kind, nom, prenom, dossierRef?,
//!   notes?}` → 201 fiche complète (snake_case DB → camelCase json, miroir
//!   lookup). 422 kind/nom/prénom invalides.
//! - `PUT /api/persons/{id}` : modification (même body + `{actif}`) → 200
//!   fiche ; 404 inconnue. Renommage → [`crate::persons::propagate_rename`]
//!   (documents rattachés suivent + job `sync` Meili par document) ET
//!   refresh des copies nom/prénom dans les suggestions `identity`
//!   ([`crate::persons::refresh_identity_suggestions`], best-effort).
//! - `DELETE /api/persons/{id}` : suppression dure → 204 (suggestions
//!   `identity` contenant la fiche purgées, best-effort) ; **409**
//!   « Impossible : N document(s) rattaché(s) à cette personne » si des
//!   documents sont rattachés (jamais de document orphelin) ; 404 inconnue.
//! - commit explicite : chaque écriture est un statement sqlx unique
//!   auto-commité AVANT la réponse (miroir items du squelette).

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use hub_client::auth::{require_role, RoleGuard, RoleLevel};
use hub_client::state::AppState;

use super::detail_response;
use crate::persons::{self, DeleteOutcome, NewPerson, Person};
use crate::thresholds;

// ---------------------------------------------------------------------------
// Routeur — VIEWER (base hiérarchique : authentification + rôle minimal) ;
// les gates MÉTIER sont les seuils runtime [`thresholds`] posés in-handler :
// lookup → seuil `persons_lookup` (défaut user), CRUD → seuil `persons_crud`
// (défaut manager = comportement v0.23.0 inchangé au défaut).
// ---------------------------------------------------------------------------

/// Routeur persons — fusionné dans [`super::ged_router`], lui-même passé en
/// `extra` à [`hub_client::app::create_router`].
pub fn persons_router(state: Arc<AppState>) -> Router {
    // route_layer VIEWER = gate hub-client d'authentification minimale
    // (401 byte-exact sans token, 403 « Requis: viewer » pour un rôle
    // inconnu) ; le refus métier vient du seuil runtime in-handler, au
    // format byte-exact hub-client (« Rôle insuffisant. Requis: {seuil},
    // Actuel: {rôle} »).
    Router::new()
        .route("/api/persons/lookup", get(persons_lookup))
        .route("/api/persons", axum::routing::post(persons_create))
        .route(
            "/api/persons/{id}",
            get(persons_detail).put(persons_update).delete(persons_delete),
        )
        .route_layer(Extension(require_role(RoleLevel::VIEWER)))
        .with_state(state)
}

fn db_error(context: &str, err: sqlx::Error) -> Response {
    tracing::error!("❌ {context}: {err}");
    detail_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Opération impossible : {err}"),
    )
}

// ---------------------------------------------------------------------------
// Validations partagées CRUD (lookup + POST + PUT)
// ---------------------------------------------------------------------------

/// Kind borné à `client|salarie` (CHECK SQL en filet) — message miroir du
/// lookup historique, épinglé par test.
fn validate_kind(kind: &str) -> Result<(), Response> {
    if kind != "client" && kind != "salarie" {
        return Err(detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Kind invalide : « client » ou « salarie » attendu, « {kind} » reçu"),
        ));
    }
    Ok(())
}

/// nom/prénom requis non vides (trim) — 422 « Nom requis » / « Prénom requis ».
fn validate_name(field: &str, value: &str) -> Result<(), Response> {
    if value.trim().is_empty() {
        return Err(detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("{field} requis"),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Lookup local — GET /api/persons/lookup
// ---------------------------------------------------------------------------

/// Bornes du paramètre limit (brief Task 4 : 1..50, défaut 15) — cap
/// silencieux, miroir de la pagination items du squelette.
const LOOKUP_LIMIT_DEFAULT: i64 = 15;
const LOOKUP_LIMIT_CAP: i64 = 50;

#[derive(Debug, Deserialize)]
struct LookupQuery {
    q: Option<String>,
    kind: Option<String>,
    limit: Option<i64>,
    /// Réactivation (follow-ups reviews v0.24.0) : `false` = inactives
    /// UNIQUEMENT ; absent/`true` = actives seulement (défaut inchangé).
    /// `Option<bool>` : la désérialisation bool de serde répond déjà 422
    /// (rejection axum) sur une valeur non booléenne — aucune validation
    /// enum manuelle à ajouter.
    actif: Option<bool>,
}

/// Item d'un résultat LOCAL — clés épinglées camelCase IDENTIQUES à
/// l'ancien contrat Philia (`ville`/`dateNaissance`/`telephone`/`agencyId`/
/// `cachedAt` à null : pas de colonne locale) PLUS `dossierRef` (le champ
/// de désambiguïsation des homonymes).
fn lookup_item(person: &Person) -> Value {
    json!({
        "kind": person.kind,
        "extId": person.id,
        "nom": person.nom,
        "prenom": person.prenom,
        "ville": Value::Null,
        "dateNaissance": Value::Null,
        "telephone": Value::Null,
        "agencyId": Value::Null,
        "cachedAt": Value::Null,
        "dossierRef": person.dossier_ref,
    })
}

/// Fiche COMPLÈTE (réponses POST/PUT) — snake_case DB → camelCase json,
/// miroir lookup (`extId` → id de la fiche).
fn person_item(person: &Person) -> Value {
    json!({
        "id": person.id,
        "kind": person.kind,
        "nom": person.nom,
        "prenom": person.prenom,
        "dossierRef": person.dossier_ref,
        "notes": person.notes,
        "actif": person.actif,
        "createdAt": person.created_at.to_rfc3339(),
        "updatedAt": person.updated_at.to_rfc3339(),
    })
}

/// GET /api/persons/lookup?q=&kind=&limit=&actif= — identités locales
/// `persons`. Recherche ILIKE nom/prénom/dossier_ref, fiches ACTIVES par
/// défaut (`actif=false` = inactives uniquement — liste de réactivation) ;
/// `degraded:false` TOUJOURS (aucun réseau : la recherche est locale et
/// toujours disponible). Validations 422 : q < 2 caractères, kind invalide.
async fn persons_lookup(
    State(state): State<Arc<AppState>>,
    Query(query): Query<LookupQuery>,
    guard: RoleGuard,
) -> Response {
    // Gate dynamique (seuil persons_lookup, défaut user — design
    // 2026-12-02-fiche-personne) AVANT les validations : miroir de l'ordre
    // middleware (rôle d'abord, corps ensuite), 403 byte-exact hub-client.
    if let Err(response) = thresholds::check_threshold(
        &state.pool,
        &state.cfg.app_slug,
        guard.payload(),
        thresholds::TH_LOOKUP,
    )
    .await
    {
        return response;
    }
    // Validations (422 forme {"detail": …}, style query-params de
    // parse_date) — messages conservés byte-exact de l'ancien lookup.
    let q = query.q.unwrap_or_default();
    if q.chars().count() < 2 {
        return detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Recherche trop courte (2 caractères minimum)".to_string(),
        );
    }
    let kind = query.kind.as_deref();
    if let Some(kind) = kind {
        if let Err(response) = validate_kind(kind) {
            return response;
        }
    }
    let limit = query
        .limit
        .filter(|l| *l >= 1)
        .unwrap_or(LOOKUP_LIMIT_DEFAULT)
        .min(LOOKUP_LIMIT_CAP);
    let actif = query.actif.unwrap_or(true);

    match persons::lookup_persons(&state.pool, &q, kind, limit, actif).await {
        Ok(records) => Json(json!({
            "degraded": false,
            "results": records.iter().map(lookup_item).collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(err) => db_error("Recherche identités locales", err),
    }
}

// ---------------------------------------------------------------------------
// CRUD fiches — POST / PUT / DELETE /api/persons
// ---------------------------------------------------------------------------

/// Body de création / modification — `dossierRef` camelCase (miroir des
/// réponses), alias `dossier_ref` accepté (pass-through front).
#[derive(Debug, Deserialize)]
struct PersonInput {
    kind: String,
    nom: String,
    prenom: String,
    /// Clé primaire camelCase (miroir des réponses), alias snake_case
    /// accepté (variante spec §5.2).
    #[serde(rename = "dossierRef", alias = "dossier_ref")]
    dossier_ref: Option<String>,
    notes: Option<String>,
    /// Modification seule (création : actif true implicite).
    actif: Option<bool>,
}

impl PersonInput {
    /// NewPerson pour la couche données (kind validé au préalable).
    fn to_new_person(&self) -> NewPerson {
        NewPerson {
            kind: self.kind.clone(),
            nom: self.nom.trim().to_string(),
            prenom: self.prenom.trim().to_string(),
            dossier_ref: self
                .dossier_ref
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string),
            notes: self.notes.clone(),
        }
    }

    /// Validations 422 (kind, nom, prénom) — partagées POST/PUT.
    fn validate(&self) -> Result<(), Response> {
        validate_kind(&self.kind)?;
        validate_name("Nom", &self.nom)?;
        validate_name("Prénom", &self.prenom)?;
        Ok(())
    }
}

/// POST /api/persons — création d'une fiche locale (le front enchaîne le
/// rattachement). 201 → fiche complète.
async fn persons_create(
    State(state): State<Arc<AppState>>,
    guard: RoleGuard,
    Json(input): Json<PersonInput>,
) -> Response {
    // Gate dynamique (seuil persons_crud, défaut manager = comportement
    // v0.23.0 inchangé au défaut).
    if let Err(response) = thresholds::check_threshold(
        &state.pool,
        &state.cfg.app_slug,
        guard.payload(),
        thresholds::TH_CRUD,
    )
    .await
    {
        return response;
    }
    if let Err(response) = input.validate() {
        return response;
    }
    match persons::insert_person(&state.pool, &input.to_new_person()).await {
        Ok(person) => (StatusCode::CREATED, Json(person_item(&person))).into_response(),
        Err(err) => db_error("Création fiche identité", err),
    }
}

/// GET /api/persons/{id} — FICHE complète (design 2026-12-02-fiche-personne,
/// Task 2) : même payload camelCase que POST/PUT MOINS `notes` si le rôle de
/// l'appelant est < seuil `persons_crud` (défaut manager) — la clé est
/// ABSENTE du payload (pas `null`), ruling 02/12 : texte libre
/// potentiellement sensible, la consultation (seuil `persons_lookup`) n'est
/// pas la gestion (seuil `persons_crud`). 404 « Personne introuvable ».
async fn persons_detail(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    guard: RoleGuard,
) -> Response {
    // Gate dynamique (seuil persons_lookup, défaut user) — la même porte
    // que la recherche : consultation ouverte à tout utilisateur habilité.
    if let Err(response) = thresholds::check_threshold(
        &state.pool,
        &state.cfg.app_slug,
        guard.payload(),
        thresholds::TH_LOOKUP,
    )
    .await
    {
        return response;
    }
    let person = match persons::get_person(&state.pool, &id).await {
        Ok(Some(person)) => person,
        Ok(None) => {
            return detail_response(
                StatusCode::NOT_FOUND,
                "Personne introuvable".to_string(),
            )
        }
        Err(err) => return db_error("Lecture fiche identité", err),
    };
    // Filtre notes : rôle appelant ≥ seuil EFFECTIF persons_crud (dynamique
    // — un abaissement du seuil ouvre les notes au même titre que le CRUD).
    let crud_min = match thresholds::min_role(&state.pool, thresholds::TH_CRUD).await {
        Ok(min) => min,
        Err(err) => return db_error("Lecture seuil persons_crud", err),
    };
    let show_notes =
        guard.payload().get_app_role_level(&state.cfg.app_slug) >= crud_min.level();
    let mut item = person_item(&person);
    if !show_notes {
        if let Some(obj) = item.as_object_mut() {
            obj.remove("notes");
        }
    }
    Json(item).into_response()
}

/// PUT /api/persons/{id} — modification (kind/nom/prénom/dossierRef/notes +
/// actif). 404 inconnue ; RENOMMAGE (nom/prénom changés) → propagation aux
/// documents rattachés + job `sync` Meili par document touché
/// ([`persons::propagate_rename`]).
async fn persons_update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    guard: RoleGuard,
    Json(input): Json<PersonInput>,
) -> Response {
    // Gate dynamique (seuil persons_crud, défaut manager).
    if let Err(response) = thresholds::check_threshold(
        &state.pool,
        &state.cfg.app_slug,
        guard.payload(),
        thresholds::TH_CRUD,
    )
    .await
    {
        return response;
    }
    if let Err(response) = input.validate() {
        return response;
    }
    // Garde 404 (et comparaison nom/prénom AVANT l'écriture, pour ne
    // propager que les vrais renommages).
    let existing = match persons::get_person(&state.pool, &id).await {
        Ok(Some(person)) => person,
        Ok(None) => {
            return detail_response(
                StatusCode::NOT_FOUND,
                "Personne introuvable".to_string(),
            )
        }
        Err(err) => return db_error("Lecture fiche identité", err),
    };
    let actif = input.actif.unwrap_or(existing.actif);
    let updated = match persons::update_person(&state.pool, &id, &input.to_new_person(), actif)
        .await
    {
        Ok(Some(person)) => person,
        Ok(None) => {
            return detail_response(
                StatusCode::NOT_FOUND,
                "Personne introuvable".to_string(),
            )
        }
        Err(err) => return db_error("Modification fiche identité", err),
    };
    // Renommage → propagation (snapshot documents + jobs sync). Le filtre
    // est ext_id seul : le kind n'est pas propagé aux documents (voir
    // persons::propagate_rename). L'échec est une 500 : la fiche est déjà
    // renommée (source de vérité), le client doit savoir que les documents
    // n'ont pas suivi.
    if updated.nom != existing.nom || updated.prenom != existing.prenom {
        if let Err(err) =
            persons::propagate_rename(&state.pool, &updated.id, &updated.nom, &updated.prenom)
                .await
        {
            return db_error("Propagation renommage identité", err);
        }
        // Suggestions `identity` existantes : refresh des copies nom/prénom
        // (follow-ups reviews v0.23) — best-effort (warn) : l'échec ne fait
        // qu'afficher un nom périmé sur une carte de choix, jamais bloquant.
        if let Err(err) = persons::refresh_identity_suggestions(
            &state.pool,
            &updated.id,
            &updated.nom,
            &updated.prenom,
        )
        .await
        {
            tracing::warn!(
                "⚠️ Refresh suggestions identity ({}) : {err}",
                updated.id
            );
        }
    }
    Json(person_item(&updated)).into_response()
}

/// DELETE /api/persons/{id} — suppression dure. 409 si des documents sont
/// rattachés (jamais de document orphelin), 204 sinon, 404 inconnue.
async fn persons_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    guard: RoleGuard,
) -> Response {
    // Gate dynamique (seuil persons_crud, défaut manager).
    if let Err(response) = thresholds::check_threshold(
        &state.pool,
        &state.cfg.app_slug,
        guard.payload(),
        thresholds::TH_CRUD,
    )
    .await
    {
        return response;
    }
    // Garde 404 AVANT la suppression (la ligne d'un id inconnu ne se
    // distinguerait pas d'une suppression réussie).
    match persons::get_person(&state.pool, &id).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return detail_response(
                StatusCode::NOT_FOUND,
                "Personne introuvable".to_string(),
            )
        }
        Err(err) => return db_error("Lecture fiche identité", err),
    }
    match persons::deactivate_delete(&state.pool, &id).await {
        Ok(DeleteOutcome::Deleted) => {
            // Suggestions `identity` contenant la fiche : purgées (follow-ups
            // reviews v0.23 — jamais de suggestion orpheline). Best-effort
            // (warn) : la suppression a réussi, l'échec de purge ne la
            // remet pas en cause.
            if let Err(err) = persons::purge_identity_suggestions(&state.pool, &id).await {
                tracing::warn!("⚠️ Purge suggestions identity ({id}) : {err}");
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(DeleteOutcome::Blocked(count)) => detail_response(
            StatusCode::CONFLICT,
            format!("Impossible : {count} document(s) rattaché(s) à cette personne"),
        ),
        Err(err) => db_error("Suppression fiche identité", err),
    }
}
