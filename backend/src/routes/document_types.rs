// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Types de documents — CRUD `/api/document-types` (Task 6, plan
//! 2026-11-20-ged-am), spec GED §4 (paramétrable admin) et §5 (API).
//!
//! - Rôles (convention socle, miroir persons.rs) : GET = `require_role(USER)`
//!   en `route_layer` ; POST/PUT/DELETE = sous-router `require_role(ADMIN)`
//!   — messages 401/403 byte-exact hub-client, jamais réécrits ici.
//! - GET : tableau nu trié `actif DESC, lower(libelle) ASC, code ASC` (les
//!   actifs d'abord pour les sélecteurs d'upload, puis ordre alphabétique de
//!   libellé avec `code` en tiebreaker ; les désactivés restent listés pour
//!   l'admin, spec §6). Shape `{id, code, libelle, applies_to, sort_order,
//!   actif}`.
//! - POST/PUT : validations body → 422 shape pydantic v2 (code/libellé vides,
//!   enum applies_to) ; unicité du `code` → 422 `{"detail":"Code déjà
//!   utilisé"}` (violation UNIQUE mappée, race-safe).
//! - DELETE : RESTRICT logique (spec §4) — des documents liés (actifs OU
//!   soft-deleted) → 409 `{"detail":"Type utilisé par des documents"}` ;
//!   sinon soft `actif=false` (`{"message":"Type désactivé"}`) ; absent ou
//!   déjà désactivé → 404 « Type introuvable ».
//! - POST `/{id}/reset-meta` : remet `meta_schema` à la base par défaut du
//!   code (`crate::meta_defaults`, design 2026-12-01-meta-schema-defaults) ;
//!   id absent/inactif → 404 « Type introuvable », code sans base → 404
//!   « Aucune base par défaut pour ce type ».
//! - [`type_applies_to`] : lookup partagé avec Task 7 (cohérence kind à
//!   l'upload).

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::error;

use hub_client::auth::{require_role, RoleGuard, RoleLevel};
use hub_client::state::AppState;

use super::detail_response;
use super::domain::allowed_domains;
use crate::routes::documents::recompute_for_type;

// ---------------------------------------------------------------------------
// Routeur — GET gated USER, écritures gated ADMIN (sous-router)
// ---------------------------------------------------------------------------

/// Routeur document_types — fusionné dans [`super::ged_router`].
pub fn document_types_router(state: Arc<AppState>) -> Router {
    // Lecture (user) : sélecteurs d'upload et filtres badges.
    let read = Router::new()
        .route("/api/document-types", get(list_document_types))
        .route_layer(Extension(require_role(RoleLevel::USER)));
    // Écriture (admin) : paramétrage réservé — un manager obtient
    // 403 « Rôle insuffisant. Requis: admin, Actuel: manager » byte-exact.
    let write = Router::new()
        .route("/api/document-types", post(create_document_type))
        .route(
            "/api/document-types/{id}",
            put(update_document_type).delete(delete_document_type),
        )
        .route(
            "/api/document-types/{id}/reset-meta",
            post(reset_meta_schema),
        )
        .route_layer(Extension(require_role(RoleLevel::ADMIN)));
    read.merge(write).with_state(state)
}

// ---------------------------------------------------------------------------
// Représentation — table `document_types` (migration 001, spec §4)
// ---------------------------------------------------------------------------

#[derive(Debug, sqlx::FromRow)]
struct DocumentType {
    id: String,
    code: String,
    libelle: String,
    applies_to: String,
    sort_order: i32,
    actif: bool,
    /// Domaine métier du type (v2 : rh | medicosocial | both) — exposé en
    /// lecture (review finale I4 : classification visible/correctible par
    /// l'admin, habilitations en lecture live).
    domain: String,
    /// Durée de conservation (v2) — NULL = jamais purgée automatiquement.
    retention_years: Option<i32>,
    /// Champs de métadonnées SUGGÉRÉS (design 2026-11-29-ged-corrections-ia-
    /// liste, Task 1) — JSONB NULL = aucun ; sinon tableau [{key, label,
    /// kind ∈ text|number|date}] (validé à l'écriture). Préremplit l'éditeur
    /// de métadonnées et alimente le prompt du job `meta` (Task 5).
    meta_schema: Option<serde_json::Value>,
    /// Champ affiché en liste (design 2026-12-14-preview-key) — NULL = Auto
    /// (premier champ utile du meta_schema, comportement historique) ; sinon
    /// une clé du meta_schema, validée à l'écriture.
    preview_key: Option<String>,
}

const TYPE_COLUMNS: &str = "id, code, libelle, applies_to, sort_order, actif, domain, retention_years, meta_schema, preview_key";

fn type_json(t: &DocumentType) -> Value {
    json!({
        "id": t.id,
        "code": t.code,
        "libelle": t.libelle,
        "applies_to": t.applies_to,
        "sort_order": t.sort_order,
        "actif": t.actif,
        "domain": t.domain,
        "retention_years": t.retention_years,
        "meta_schema": t.meta_schema,
        // Champ affiché en liste (design 2026-12-14-preview-key) : NULL =
        // Auto (premier champ utile du meta_schema).
        "preview_key": t.preview_key,
        // Base par défaut disponible pour ce code (design 2026-12-01-meta-
        // schema-defaults) : le front n'affiche le bouton « Réinitialiser »
        // que pour les types seedés (types personnalisés → false).
        "has_default_meta": crate::meta_defaults::default_for_code(&t.code).is_some(),
    })
}

fn db_error(context: &str, err: sqlx::Error) -> Response {
    error!("❌ {context}: {err}");
    detail_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Opération impossible : {err}"),
    )
}

/// 422 « Code déjà utilisé » (violation UNIQUE sur `document_types.code`).
fn duplicate_code_response() -> Response {
    detail_response(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Code déjà utilisé".to_string(),
    )
}

/// Lookup `applies_to` d'un type (Task 7 : cohérence kind à l'upload) —
/// `None` si le type n'existe pas (404 côté appelant).
pub async fn type_applies_to(pool: &sqlx::PgPool, type_id: &str) -> Option<String> {
    let row = sqlx::query_as::<_, (String,)>("SELECT applies_to FROM document_types WHERE id = $1")
        .bind(type_id)
        .fetch_optional(pool)
        .await;
    match row {
        Ok(Some((applies_to,))) => Some(applies_to),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Validation body — 422 shape pydantic v2 (miroir persons.rs)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct TypeInput {
    code: String,
    libelle: String,
    applies_to: String,
    sort_order: Option<i32>,
    /// Durée de conservation (v2 Task 5) : absent = inchangé, null = NULL
    /// (jamais purgée automatiquement), valeur = 1..=100 (contrainte CHECK).
    #[serde(default, deserialize_with = "dual_option_i32")]
    retention_years: Option<Option<i32>>,
    /// Domaine métier (review finale I4 + G16) : absent = inchangé (PUT) /
    /// défaut 'both' (POST), valeur ∈ {rh, medicosocial, both} (422 sinon) —
    /// accepté au POST ET au PUT (miroir : un type est créable directement
    /// avec sa classification ; le POST sans ce champ reste v1, domain
    /// 'both', rétention NULL).
    #[serde(default)]
    domain: Option<String>,
    /// Champs de métadonnées suggérés (Task 1) : absent = inchangé (PUT) /
    /// NULL (POST), null = NULL, valeur = schéma validé (422 sinon) —
    /// sémantique `dual_option` miroir de `retention_years`.
    #[serde(default, deserialize_with = "dual_option_value")]
    meta_schema: Option<Option<serde_json::Value>>,
    /// Champ affiché en liste (design 2026-12-14-preview-key) : absent =
    /// inchangé (PUT) / NULL (POST), null = NULL (Auto), valeur = clé du
    /// meta_schema (422 sinon) — sémantique `dual_option` miroir.
    #[serde(default, deserialize_with = "dual_option_string")]
    preview_key: Option<Option<String>>,
}

/// absent → None (inchangé) ; null → Some(None) ; valeur → Some(Some(v)).
fn dual_option_value<'de, D>(deserializer: D) -> Result<Option<Option<serde_json::Value>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<serde_json::Value>::deserialize(deserializer).map(Some)
}

/// absent → None (inchangé) ; null → Some(None) ; valeur → Some(Some(v)).
fn dual_option_i32<'de, D>(deserializer: D) -> Result<Option<Option<i32>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<i32>::deserialize(deserializer).map(Some)
}

/// absent → None (inchangé) ; null → Some(None) ; valeur → Some(Some(v)).
fn dual_option_string<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

/// Clés du meta_schema (design 2026-12-14-preview-key) — `preview_key`
/// doit appartenir au schéma effectif du type (422 sinon).
fn schema_keys_of(schema: &Option<serde_json::Value>) -> Vec<String> {
    schema
        .as_ref()
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("key").and_then(Value::as_str).map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Validation `preview_key` : Some(Some(key)) exige que `key` soit une des
/// clés du meta_schema effectif (422 « hors schéma » sinon).
fn validate_preview_key(
    preview_key: &Option<Option<String>>,
    schema: &Option<serde_json::Value>,
) -> Result<(), Response> {
    let Some(Some(key)) = preview_key else {
        return Ok(()); // absent / null : toujours valides (inchangé / Auto)
    };
    if schema_keys_of(schema).iter().any(|k| k == key) {
        Ok(())
    } else {
        Err(detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "preview_key invalide : « {key} » ne correspond à aucun champ du meta_schema du type"
            ),
        ))
    }
}

/// Format autorisé du `code` — BUG-01 : le code alimente le chemin de
/// stockage (`build_stored_path`, arbo `{kind}/{ext_id}/{type_code}/{YYYY}/
/// {MM}`) ; sans contrôle à la création/édition, un type au code hostile
/// (« contrat spécial », `../escape`, `CDI/CDD`…) était créable mais ses
/// uploads échouaient plus tard en 422 « Chemin hors du répertoire de
/// stockage » (PathEscape), détecté tard côté utilisateur. Charset = miroir
/// exact de [`crate::storage`] `is_safe_component` (alnum ASCII + tiret)
/// + 1ᵉʳ caractère alphanumérique + 64 max (composant de chemin lisible) —
///   tout code validé ici passe donc toujours le garde-fou storage.
///   BUG 2026-12-14 : `_` autorisé — les types seedés portent des codes à
///   underscore (migrations 006 : `bulletin_salaire`, `piece_identite`) et le
///   charset sans `_` rendait ces types inéditables (front : Enregistrer
///   disabled ; serveur : 422).
pub const TYPE_CODE_PATTERN: &str = "^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$";

/// Mise en œuvre manuelle de [`TYPE_CODE_PATTERN`] (sans crate regex :
/// charset fermé, 3 règles) — octets, pas chars : un code multioctet est
/// refusé de toute façon par le 1ᵉʳ caractère non-ASCII.
fn is_valid_type_code(code: &str) -> bool {
    if code.len() > 64 {
        return false;
    }
    let mut chars = code.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// code/libellé non vides (Field min_length=1) et applies_to ∈
/// {client, salarie, both} (Enum) → sinon 422 shape v2.
fn validate_input(input: &TypeInput) -> Result<(), Response> {
    if input.code.is_empty() {
        return Err(string_too_short("code"));
    }
    if !is_valid_type_code(&input.code) {
        return Err(string_pattern_mismatch("code", &input.code));
    }
    if input.libelle.is_empty() {
        return Err(string_too_short("libelle"));
    }
    if input.applies_to != "client" && input.applies_to != "salarie" && input.applies_to != "both" {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"detail": [{
                "type": "enum",
                "loc": ["body", "applies_to"],
                "msg": "Input should be 'client', 'salarie' or 'both'",
                "input": input.applies_to,
                "ctx": {"expected": "'client', 'salarie' or 'both'"},
            }]})),
        )
            .into_response());
    }
    Ok(())
}

/// Champs de métadonnées suggérés (Task 1) — 422 propre (miroir du style
/// `domain`) si le schéma n'est pas un tableau [{key ≤ 64 caractères,
/// label non vide, kind ∈ text|number|date}] ou si deux clés se répètent
/// (le préremplissage de l'éditeur et le merge du job `meta` supposent des
/// clés uniques). `None` (absent) et `Some(None)` (null) sont valides.
fn validate_meta_schema(input: &Option<Option<serde_json::Value>>) -> Result<(), Response> {
    let Some(Some(schema)) = input else {
        return Ok(());
    };
    let Some(items) = schema.as_array() else {
        return Err(detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "meta_schema invalide : tableau attendu".to_string(),
        ));
    };
    let mut seen = std::collections::HashSet::new();
    for item in items {
        let Some(key) = item.get("key").and_then(|v| v.as_str()) else {
            return Err(detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "meta_schema invalide : chaque champ requiert une clé « key »".to_string(),
            ));
        };
        if key.is_empty() || key.chars().count() > 64 {
            return Err(detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "meta_schema invalide : clé vide ou > 64 caractères".to_string(),
            ));
        }
        if !seen.insert(key.to_string()) {
            return Err(detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("meta_schema invalide : clé dupliquée « {key} »"),
            ));
        }
        if item
            .get("label")
            .and_then(|v| v.as_str())
            .map(|label| label.is_empty())
            .unwrap_or(true)
        {
            return Err(detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "meta_schema invalide : chaque champ requiert un « label » non vide".to_string(),
            ));
        }
        let kind_ok = item
            .get("kind")
            .and_then(|v| v.as_str())
            .map(|kind| matches!(kind, "text" | "number" | "date"))
            .unwrap_or(false);
        if !kind_ok {
            return Err(detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "meta_schema invalide : kind ∈ text, number ou date attendu".to_string(),
            ));
        }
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

/// 422 shape pydantic v2 `string_pattern_mismatch` (miroir Field
/// `pattern=`) — utilisée pour le charset du `code` (BUG-01).
fn string_pattern_mismatch(field: &str, input: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail": [{
            "type": "string_pattern_mismatch",
            "loc": ["body", field],
            "msg": format!("String should match pattern '{TYPE_CODE_PATTERN}'"),
            "input": input,
            "ctx": {"pattern": TYPE_CODE_PATTERN},
        }]})),
    )
        .into_response()
}

/// Mappe l'erreur INSERT/UPDATE : violation d'unicité du code → 422
/// « Code déjà utilisé » (race-safe), autre → 500.
fn write_error(context: &str, err: sqlx::Error) -> Response {
    if let Some(db) = err.as_database_error() {
        if db.is_unique_violation() {
            return duplicate_code_response();
        }
    }
    db_error(context, err)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn list_document_types(State(state): State<Arc<AppState>>, guard: RoleGuard) -> Response {
    // Cloisonnement (Task 3 v2, même habilitation que les documents) :
    // admin/service (bypass) → tout ; habilitations → types « both » +
    // domaines accordés ; aucune → liste vide SANS requête (fail-closed).
    let domains = allowed_domains(&state.pool, guard.payload(), &state.cfg.app_slug).await;
    if let Some(list) = &domains {
        if list.is_empty() {
            return Json(json!([])).into_response();
        }
    }

    // Actifs d'abord (sélecteurs d'upload), puis TRI ALPHABÉTIQUE
    // insensible à la casse sur le libellé (design 2026-11-30-refonte-vues-ged)
    // — `sort_order` reste stocké/exposé mais n'ordonne plus la liste.
    // `lower(libelle)` pour ignorer la casse ; `code` en tiebreaker pour un
    // ordre déterministe à libellé égal.
    // G17 : clause domaine PARENTHÉSÉE — sans parenthèses, un `AND` ajouté
    // plus tard (filtre futur) se lierait au seul bras `domain = ANY(...)`
    // (précédence AND > OR) et rouvrirait tout le domaine 'both'.
    let mut sql = format!("SELECT {TYPE_COLUMNS} FROM document_types");
    if domains.is_some() {
        sql.push_str(" WHERE (domain = 'both' OR domain = ANY($1::text[]))");
    }
    sql.push_str(" ORDER BY actif DESC, lower(libelle) ASC, code ASC");
    let mut query = sqlx::query_as::<_, DocumentType>(&sql);
    if let Some(list) = &domains {
        query = query.bind(list);
    }
    let rows = query.fetch_all(&state.pool).await;
    match rows {
        Ok(types) => Json(json!(types.iter().map(type_json).collect::<Vec<_>>())).into_response(),
        Err(err) => db_error("Liste types", err),
    }
}

async fn create_document_type(
    State(state): State<Arc<AppState>>,
    _guard: RoleGuard,
    Json(input): Json<TypeInput>,
) -> Response {
    if let Err(response) = validate_input(&input) {
        return response;
    }
    // meta_schema (Task 1) : schéma des champs suggérés — 422 si invalide
    // (miroir des validations domain/rétention ci-dessous).
    if let Err(response) = validate_meta_schema(&input.meta_schema) {
        return response;
    }
    // G16 : validations au POST, miroir PUT — domain enum {rh,
    // medicosocial, both} (422 propre) et retention_years 1..=100 (422,
    // miroir de la contrainte CHECK) ; null → NULL (jamais purgée).
    if let Some(domain) = &input.domain {
        if domain != "rh" && domain != "medicosocial" && domain != "both" {
            return detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Domaine invalide : rh, medicosocial ou both attendu".to_string(),
            );
        }
    }
    if let Some(Some(years)) = &input.retention_years {
        if !(1..=100).contains(years) {
            return detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "retention_years doit être entre 1 et 100".to_string(),
            );
        }
    }
    let type_id = uuid::Uuid::new_v4().to_string();
    let sort_order = input.sort_order.unwrap_or(0);
    // G16 : le POST SANS ces champs conserve le comportement v1 —
    // domain='both', retention NULL.
    let new_domain = input.domain.clone().unwrap_or_else(|| "both".to_string());
    let new_retention = input.retention_years.flatten();
    // meta_schema (Task 1) : absent → NULL (POST v1-inchangé), null → NULL,
    // valeur → schéma (déjà validé).
    let new_meta_schema = input.meta_schema.flatten();
    // preview_key (design 2026-12-14-preview-key) : la clé doit appartenir
    // au meta_schema EFFECTIF du POST (422 sinon) ; NULL = Auto.
    if let Err(response) = validate_preview_key(&input.preview_key, &new_meta_schema) {
        return response;
    }
    let new_preview_key = input.preview_key.flatten();
    let created = sqlx::query_as::<_, DocumentType>(&format!(
        "INSERT INTO document_types (id, code, libelle, applies_to, sort_order, domain, \
         retention_years, meta_schema, preview_key) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
         RETURNING {TYPE_COLUMNS}"
    ))
    .bind(&type_id)
    .bind(&input.code)
    .bind(&input.libelle)
    .bind(&input.applies_to)
    .bind(sort_order)
    .bind(&new_domain)
    .bind(new_retention)
    .bind(new_meta_schema.clone())
    .bind(new_preview_key)
    .fetch_one(&state.pool)
    .await;
    match created {
        Ok(t) => (StatusCode::CREATED, Json(type_json(&t))).into_response(),
        Err(err) => write_error("Création type", err),
    }
}

async fn update_document_type(
    State(state): State<Arc<AppState>>,
    Path(type_id): Path<String>,
    _guard: RoleGuard,
    Json(input): Json<TypeInput>,
) -> Response {
    if let Err(response) = validate_input(&input) {
        return response;
    }
    // meta_schema (Task 1) : schéma des champs suggérés — 422 si invalide.
    if let Err(response) = validate_meta_schema(&input.meta_schema) {
        return response;
    }
    // Rétention (v2 Task 5) : 1..=100 sinon 422 (miroir de la contrainte
    // CHECK `retention_years BETWEEN 1 AND 100`).
    if let Some(Some(years)) = &input.retention_years {
        if !(1..=100).contains(years) {
            return detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "retention_years doit être entre 1 et 100".to_string(),
            );
        }
    }
    // Domaine métier (review finale I4) : fourni → enum {rh, medicosocial,
    // both} sinon 422 propre (miroir CHECK migration 002). Absent = inchangé.
    if let Some(domain) = &input.domain {
        if domain != "rh" && domain != "medicosocial" && domain != "both" {
            return detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Domaine invalide : rh, medicosocial ou both attendu".to_string(),
            );
        }
    }
    // Durée actuelle (pour détecter le CHANGEMENT → hook recompute) et
    // valeur effective (absent = inchangé) ; domaine courant pour la même
    // sémantique ; meta_schema courant pour la dual_option (Task 1).
    let current: (
        Option<i32>,
        String,
        Option<serde_json::Value>,
        Option<String>,
    ) = match sqlx::query_as::<
        _,
        (
            Option<i32>,
            String,
            Option<serde_json::Value>,
            Option<String>,
        ),
    >(
        "SELECT retention_years, domain, meta_schema, preview_key \
             FROM document_types WHERE id = $1 AND actif = true",
    )
    .bind(&type_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return detail_response(StatusCode::NOT_FOUND, "Type introuvable".to_string()),
        Err(err) => return db_error("Édition lecture type", err),
    };
    let current_retention = current.0;
    let new_retention = input.retention_years.unwrap_or(current_retention);
    let retention_changed = input.retention_years.is_some() && new_retention != current_retention;
    let new_domain = input.domain.clone().unwrap_or(current.1);
    // meta_schema (Task 1) : absent = inchangé, null = NULL, valeur = schéma.
    let new_meta_schema = match &input.meta_schema {
        // `value` est déjà Option<Value> : null → None (NULL), valeur → schéma.
        Some(value) => value.clone(),
        None => current.2,
    };
    // preview_key (design 2026-12-14-preview-key) : absent = inchangé, null =
    // NULL (Auto), valeur = clé — validée contre le meta_schema EFFECTIF
    // (celui envoyé, sinon l'actuel). Absent + meta_schema changé sans la
    // clé (fix review Minor 1, miroir reset-meta) : filtrage défense en
    // profondeur contre les clés du nouveau schéma.
    if let Err(response) = validate_preview_key(&input.preview_key, &new_meta_schema) {
        return response;
    }
    let new_preview_key = match &input.preview_key {
        Some(value) => value.clone(),
        None => current
            .3
            .filter(|key| schema_keys_of(&new_meta_schema).iter().any(|k| k == key)),
    };

    let sort_order = input.sort_order.unwrap_or(0);
    let updated = sqlx::query_as::<_, DocumentType>(&format!(
        "UPDATE document_types SET code = $2, libelle = $3, applies_to = $4, \
         sort_order = $5, retention_years = $6, domain = $7, meta_schema = $8, preview_key = $9 \
         WHERE id = $1 AND actif = true \
         RETURNING {TYPE_COLUMNS}"
    ))
    .bind(&type_id)
    .bind(&input.code)
    .bind(&input.libelle)
    .bind(&input.applies_to)
    .bind(sort_order)
    .bind(new_retention)
    .bind(&new_domain)
    .bind(new_meta_schema)
    .bind(new_preview_key)
    .fetch_optional(&state.pool)
    .await;
    match updated {
        Ok(Some(t)) => {
            // Hook rétention (Task 5) : `retention_years` changé → tous les
            // documents du type sont recalculés. Best-effort (loggé) : le
            // PUT reste la source de vérité du type.
            if retention_changed {
                if let Err(err) = recompute_for_type(&state.pool, &type_id).await {
                    error!("❌ Recalcul rétention type ({type_id}) : {err}");
                }
            }
            Json(type_json(&t)).into_response()
        }
        Ok(None) => detail_response(StatusCode::NOT_FOUND, "Type introuvable".to_string()),
        Err(err) => write_error("Mise à jour type", err),
    }
}

/// Réinitialise `meta_schema` du type à sa base par défaut (design
/// 2026-12-01-meta-schema-defaults) — miroir `delete_document_type` :
/// lookup par id ACTIF → 404 « Type introuvable » (absent ou désactivé) ;
/// code sans base définie (type personnalisé) → 404 « Aucune base par
/// défaut pour ce type ». La base écrase la config courante (choix
/// explicite de l'admin, confirmé côté UI) ; les métadonnées déjà saisies
/// sur les documents ne sont pas touchées.
async fn reset_meta_schema(
    State(state): State<Arc<AppState>>,
    Path(type_id): Path<String>,
    _guard: RoleGuard,
) -> Response {
    let code: (String,) = match sqlx::query_as::<_, (String,)>(
        "SELECT code FROM document_types WHERE id = $1 AND actif = true",
    )
    .bind(&type_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return detail_response(StatusCode::NOT_FOUND, "Type introuvable".to_string()),
        Err(err) => return db_error("Réinitialisation métadonnées (lecture)", err),
    };
    let Some(default_schema) = crate::meta_defaults::default_for_code(&code.0) else {
        return detail_response(
            StatusCode::NOT_FOUND,
            "Aucune base par défaut pour ce type".to_string(),
        );
    };
    // preview_key (design 2026-12-14-preview-key) : conservé si la base par
    // défaut contient encore la clé, NULL sinon (défense en profondeur —
    // la validation PUT interdit déjà le hors-schéma).
    let current_preview: Option<String> = match sqlx::query_as::<_, (Option<String>,)>(
        "SELECT preview_key FROM document_types WHERE id = $1 AND actif = true",
    )
    .bind(&type_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some((preview,))) => preview,
        Ok(None) => return detail_response(StatusCode::NOT_FOUND, "Type introuvable".to_string()),
        Err(err) => return db_error("Réinitialisation métadonnées (lecture preview)", err),
    };
    let base_keys = schema_keys_of(&Some(default_schema.clone()));
    let new_preview = current_preview.filter(|key| base_keys.iter().any(|k| k == key));
    let updated = sqlx::query_as::<_, DocumentType>(&format!(
        "UPDATE document_types SET meta_schema = $2, preview_key = $3 WHERE id = $1 AND actif = true \
         RETURNING {TYPE_COLUMNS}"
    ))
    .bind(&type_id)
    .bind(default_schema)
    .bind(new_preview)
    .fetch_optional(&state.pool)
    .await;
    match updated {
        Ok(Some(t)) => Json(type_json(&t)).into_response(),
        // Race (désactivation concurrente) → même réponse que le lookup.
        Ok(None) => detail_response(StatusCode::NOT_FOUND, "Type introuvable".to_string()),
        Err(err) => db_error("Réinitialisation métadonnées", err),
    }
}

async fn delete_document_type(
    State(state): State<Arc<AppState>>,
    Path(type_id): Path<String>,
    _guard: RoleGuard,
) -> Response {
    // RESTRICT logique (spec §4) : tout document lié — actif OU soft-deleted
    // (l'historique doit rester lisible) — interdit la désactivation.
    let has_documents = match sqlx::query_as::<_, (bool,)>(
        "SELECT EXISTS (SELECT 1 FROM documents WHERE type_id = $1)",
    )
    .bind(&type_id)
    .fetch_one(&state.pool)
    .await
    {
        Ok((exists,)) => exists,
        Err(err) => return db_error("Suppression type", err),
    };
    if has_documents {
        return (
            StatusCode::CONFLICT,
            Json(json!({"detail": "Type utilisé par des documents"})),
        )
            .into_response();
    }

    let done =
        sqlx::query("UPDATE document_types SET actif = false WHERE id = $1 AND actif = true")
            .bind(&type_id)
            .execute(&state.pool)
            .await;
    match done {
        Ok(result) if result.rows_affected() == 1 => {
            Json(json!({ "message": "Type désactivé" })).into_response()
        }
        // Absent OU déjà désactivé → plus référencable.
        Ok(_) => detail_response(StatusCode::NOT_FOUND, "Type introuvable".to_string()),
        Err(err) => db_error("Suppression type", err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BUG 2026-12-14 : les types SEEDÉS portent des codes à underscore
    /// (migrations 006 : `bulletin_salaire`, `piece_identite`) mais le charset
    /// n'autorisait pas `_` — tout PUT sur ces types était refusé (front :
    /// bouton Enregistrer disabled ; serveur : 422 pattern mismatch). Les
    /// codes existants doivent rester VALIDES à la re-validation.
    #[test]
    fn codes_avec_underscore_de_types_seedes_sont_valides() {
        assert!(is_valid_type_code("bulletin_salaire"));
        assert!(is_valid_type_code("piece_identite"));
        assert!(is_valid_type_code("a_b_c"));
    }

    #[test]
    fn charset_historique_toujours_valide() {
        assert!(is_valid_type_code("facture"));
        assert!(is_valid_type_code("bulletin-salaire"));
        assert!(is_valid_type_code("abc"));
    }

    #[test]
    fn codes_invalides_toujours_refuses() {
        // 1ᵉʳ caractère non alphanumérique (underscore/tiret en tête).
        assert!(!is_valid_type_code("_invalide"));
        assert!(!is_valid_type_code("-invalide"));
        assert!(!is_valid_type_code(".invalide"));
        // Caractères hors charset.
        assert!(!is_valid_type_code("a b"));
        assert!(!is_valid_type_code("a$/"));
        // Multioctet : 1ᵉʳ caractère non-ASCII → refus.
        assert!(!is_valid_type_code("é"));
        // Vide.
        assert!(!is_valid_type_code(""));
        // 64 caractères (limite exacte) acceptés, 65 refusés.
        let exactly_64 = "a_".repeat(32);
        assert_eq!(exactly_64.len(), 64);
        assert!(is_valid_type_code(&exactly_64));
        let exactly_65 = format!("{exactly_64}a");
        assert!(!is_valid_type_code(&exactly_65));
    }

    /// Le pattern affiché en erreur API (miroir OpenAPI) décrit le même
    /// charset que l'implémentation manuelle — sinon 422 mensongère.
    #[test]
    fn pattern_affiche_et_implémentation_sont_cohérents() {
        for code in ["bulletin_salaire", "facture", "bulletin-salaire"] {
            assert!(
                is_valid_type_code(code),
                "« {code} » accepté par le pattern affiché mais refusé par l'implémentation"
            );
        }
    }
}
