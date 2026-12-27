// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Documents — upload multipart, liste filtrée, download, cycle de vie
//! (Task 7, plan 2026-11-20-ged-am), spec GED §4 (documents), §5 (API) et
//! §8 (confinement + stream download).
//!
//! - Rôles (design 2026-12-02-fiche-personne, Task 1) : GET + download =
//!   `require_role(USER)` en `route_layer` ; écritures SOUS SEUIL runtime
//!   (POST dépôt → seuil `documents_upload` défaut user ; PUT + PATCH
//!   status → seuil `documents_edit` défaut manager) au-dessus d'un
//!   route_layer VIEWER — 403 dynamique byte-exact hub-client ; DELETE /
//!   analyze / reindex / suggestions restent `require_role(MANAGER)` FIXES
//!   (route_layer inchangés — hors périmètre des seuils).
//! - `DocumentItem` : shape unique du plan (colonnes documents exposées +
//!   identité externe ext*/personName et type_*), centralisée dans
//!   [`document_item_json`] et réutilisée par Tasks 8/10/11/12 ;
//!   `stored_path` JAMAIS exposé.
//! - Upload (ordre de validations FIXÉ par le plan, FIX I-1 streaming) :
//!   lecture multipart STREAMÉE (chunks → fichier temporaire sous
//!   UPLOADS_DIR, taille + SHA-256 incrémentaux — jamais d'octets complets
//!   en RAM) avec abort early au fil des parts : nb fichiers > limite (422
//!   « Trop de fichiers ») ou taille > limite (422 « Fichier trop
//!   volumineux ») arrêtent la lecture dès détection. Puis dates → types
//!   par fichier (design 2026-11-29-ged-generalisation : champ `type_ids`
//!   JSON `[string|null,…]` aligné sur l'ordre des parties `files`,
//!   prioritaire sur `type_id` unique — rétro-compat ; aucun champ → lot
//!   SANS type, `documents.type_id` NULL depuis la migration 006) → types
//!   distincts existent (404) → identité résolue SERVEUR (422 fail-closed)
//!   → cohérence applies_to/kind (422) par type, toutes AVANT
//!   tout déplacement de temporaire. Task 6 (specs D7/D8) : champs `ext_kind`+`ext_id`
//!   ENSEMBLE, résolution LOCALE (design 2026-12-02-ged-identites-locales :
//!   lecture `persons` par id → snapshot ext_nom/ext_prenom de la fiche ;
//!   id inconnu → 422 « Identité inconnue » — plus AUCUN réseau, la GED ne
//!   dépend plus de proxy-metier) ; les champs client ext_nom/ext_prenom
//!   sont IGNORÉS.
//!   Enfin [`crate::storage::build_stored_path`] (chemin serveur confiné),
//!   rename du temporaire vers le chemin final, INSERT — si la DB échoue,
//!   le fichier est supprimé (rollback best-effort) et la réponse est 500.
//!   Arborescence UUID pure (spec v2 §4) :
//!   `{kind}/{identité}/{type_code}/{YYYY}/{MM}/{doc_id}.{ext}` ; documents
//!   généraux → `kind="general"`, `identité="none"` (cohérence fixée une
//!   fois pour toutes, pinée par test).
//! - Download : stream (ReaderStream, pas de lecture complète en mémoire,
//!   spec §8) ; fichier absent du volume → 404 « Document introuvable »,
//!   jamais 500.
//! - Soft delete : `deleted_at=NOW()`, fichier conservé (purge manuelle
//!   admin ultérieure, spec §5). Tout document deleted est invisible
//!   (listes, détail fiche, download, mutations).
//! - Versioning chaîné NON destructif (Task 8 v2, spec §8) : champ
//!   multipart optionnel `parent_document_id` — parent inexistant ou
//!   soft-deleted → 422 ; garde anti-cycle DÉFENSIVE (la chaîne est
//!   insert-only, la garde ne protège qu'une base altérée) : remontée
//!   récursive des ancêtres plafonnée à [`VERSION_CHAIN_CAP`] → 422
//!   « Cycle de versions détecté » si l'id du nouveau document apparaît
//!   dans la chaîne ou si le cap est atteint. `GET
//!   /api/documents/{id}/versions` (layer USER) : remontée au root puis
//!   descendants, filtrés par habilitations (clause canonique), réponse
//!   `{items: [DocumentItem… par created_at ASC], root_id}`.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path as StdPath;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::multipart::{Field, Multipart};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::header::CONTENT_DISPOSITION;
use axum::http::{header::CONTENT_TYPE, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Extension, Json, Router};
use chrono::{NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio_util::io::ReaderStream;
use tracing::{error, warn};

use hub_client::auth::{require_role, RoleGuard, RoleLevel};
use hub_client::state::AppState;

use super::detail_response;
use super::domain::{allowed_domains, ensure_document_allowed, forbidden_domain, type_allowed};
use crate::docia;
use crate::extraction::truncate_text;
use crate::meili::MeiliClient;
use crate::persons;
use crate::settings::GedSettings;
use crate::storage;
use crate::thresholds;

// ---------------------------------------------------------------------------
// Rétention — recalculateurs (Task 5 v2, spec v2)
// ---------------------------------------------------------------------------

/// Formule canonique de rétention (spéc v2) :
/// `retention_until = (COALESCE(date_fin, date_debut, created_at::date) +
/// make_interval(years => t.retention_years))::date`.
///
/// Ordre des bases explicite : **`date_fin` → `date_debut` → `created_at`**
/// (clôture du document, sinon date du document, sinon création). La « date
/// du document » du plan est portée par la colonne `date_debut` du schéma
/// v1 (la migration 002 appliquée ne définit pas de colonne
/// `document_date` — résolution validée par le contrôleur). `retention_years NULL` → `make_interval(years =>
/// NULL)` propage NULL : un type sans durée n'est JAMAIS purgé
/// automatiquement (aucun filtre supplémentaire nécessaire).
const RETENTION_FORMULA: &str = "(COALESCE(d.date_fin, d.date_debut, d.created_at::date) + \
     make_interval(years => t.retention_years))::date";

/// Recalcule `retention_until` d'UN document (hook upload / PUT dates
/// changées). Best-effort côté hooks : l'écriture primaire reste la source
/// de vérité, l'échec est loggé (rétention NULL = jamais purgée = sûr).
pub async fn recompute_for_document(
    pool: &sqlx::PgPool,
    document_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "UPDATE documents d SET retention_until = {RETENTION_FORMULA} \
         FROM document_types t WHERE d.type_id = t.id AND d.id = $1"
    ))
    .bind(document_id)
    .execute(pool)
    .await
    .map(|_| ())
}

/// Recalcule TOUS les documents d'un type (hook PUT type : `retention_years`
/// changé) — la formule canonique s'applique à chaque ligne du type.
pub async fn recompute_for_type(pool: &sqlx::PgPool, type_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(&format!(
        "UPDATE documents d SET retention_until = {RETENTION_FORMULA} \
         FROM document_types t WHERE d.type_id = t.id AND t.id = $1"
    ))
    .bind(type_id)
    .execute(pool)
    .await
    .map(|_| ())
}

// ---------------------------------------------------------------------------
// Routeur — GET/download gated USER, écritures gated MANAGER (sous-router)
// ---------------------------------------------------------------------------

/// Limite de corps des SOUS-ROUTEURS d'écriture (follow-ups reviews v0.24 :
/// partagée write_threshold/write_manager — une seule formule canonique) :
/// taille max × nb fichiers + marge multipart (en-têtes, boundaries) — le
/// défaut axum (2 Mo) est insuffisant pour 10 × 50 Mo.
fn write_body_limit(ged: &GedSettings) -> usize {
    (ged.ged_max_file_size_bytes
        .saturating_mul(ged.ged_max_files_per_upload as u64) as usize)
        .saturating_add(1_048_576)
}

/// Routeur documents — fusionné dans [`super::ged_router`]. Settings
/// explicites (Task 7b) : la limite de corps multipart est calculée AU
/// BUILD depuis `ged` (`ged_max_file_size_bytes` × `ged_max_files_per_
/// upload` + marge).
pub fn documents_router(state: Arc<AppState>, ged: &Arc<GedSettings>) -> Router {
    // Lecture (user) : liste, stats (compteur SQL — le dashboard), ticker
    // ai-progress (temps réel global — design 2026-12-01-ai-ticker),
    // RECHERCHE à facettes (Task 7, route statique — matchit la priorise
    // sur `/{id}`), détail, versions, suggestions IA (Task 4, design
    // 2026-12-02 : lecture = consultation), download.
    let read = Router::new()
        .route("/api/documents", get(list_documents))
        .route("/api/documents/stats", get(documents_stats))
        .route("/api/documents/ai-progress", get(ai_progress))
        .route("/api/documents/search", get(search_documents))
        .route("/api/documents/{id}", get(document_detail))
        .route("/api/documents/{id}/versions", get(document_versions))
        .route("/api/documents/{id}/suggestions", get(document_suggestions))
        .route("/api/documents/{id}/download", get(download_document))
        .route_layer(Extension(require_role(RoleLevel::USER)));
    // Écriture sous SEUIL runtime (design 2026-12-02-fiche-personne, Task 1)
    // : dépôt (`documents_upload`, défaut user), édition/rattachement
    // (`documents_edit`, défaut manager) et statut (même seuil). Gate
    // hub-client minimale VIEWER + seuil in-handler (403 byte-exact,
    // format auth.rs:1119 répliqué par thresholds::check_threshold).
    let write_threshold = Router::new()
        .route("/api/documents", post(upload_documents))
        .route("/api/documents/{id}", put(update_document))
        .route("/api/documents/{id}/status", patch(patch_status))
        .route_layer(Extension(require_role(RoleLevel::VIEWER)))
        // Limite de corps alignée sur la config GED (défaut axum = 2 Mo,
        // insuffisant pour 10 × 50 Mo) : taille max × nb fichiers + marge
        // multipart (en-têtes, boundaries).
        .layer(DefaultBodyLimit::max(write_body_limit(ged)));
    // Écriture MANAGER FIXE (hors périmètre des seuils — ruling 02/12 :
    // « un choix humain/manager n'est pas contournable via seuil ») :
    // soft delete, reindex unitaire, analyse IA, « ignorer » une suggestion
    // IA (Task 4, design 2026-12-02). route_layer inchangé.
    let write_manager = Router::new()
        .route("/api/documents/{id}", delete(delete_document))
        .route("/api/documents/{id}/reindex", post(reindex_document))
        .route("/api/documents/{id}/analyze", post(analyze_document))
        .route(
            "/api/documents/{id}/suggestions/{kind}",
            delete(delete_document_suggestion),
        )
        .route_layer(Extension(require_role(RoleLevel::MANAGER)))
        // Limite de corps EXPLICITE (follow-ups reviews v0.24 — miroir
        // write_threshold, même formule) : aucune de ces routes n'accepte de
        // gros multipart, mais laisser le défaut axum (2 Mo) s'appliquer
        // serait un comportement accidentel — la borne suit la même config
        // GED pour tout le sous-routeur d'écriture.
        .layer(DefaultBodyLimit::max(write_body_limit(ged)));
    read.merge(write_threshold)
        .merge(write_manager)
        .with_state(state)
}

// ---------------------------------------------------------------------------
// Représentation — DocumentItem, shape UNIQUE (Tasks 8/10/11/12)
// ---------------------------------------------------------------------------

/// Ligne document + champs du type (miroir SELECT_DOCUMENT) — jamais
/// sérialisée directement : passer par [`document_item_json`]. Type
/// NULLABLE (design 2026-11-29-ged-generalisation) : `type_id`/`type_code`/
/// `type_libelle`/`type_domain` sont `Option<String>` — `None` = document
/// sans type (visible par tous).
#[derive(Debug, sqlx::FromRow)]
pub struct DocumentRow {
    pub id: String,
    pub type_id: Option<String>,
    pub titre: String,
    pub filename: String,
    pub stored_path: String,
    pub mime_type: Option<String>,
    pub size_bytes: i64,
    pub sha256: String,
    pub status: String,
    pub date_debut: Option<NaiveDate>,
    pub date_fin: Option<NaiveDate>,
    pub notes: Option<String>,
    pub uploaded_by: String,
    pub deleted_at: Option<chrono::DateTime<Utc>>,
    pub created_at: chrono::DateTime<Utc>,
    pub updated_at: chrono::DateTime<Utc>,
    pub search_status: String,
    pub retention_until: Option<NaiveDate>,
    pub metadata: Option<Value>,
    /// Identité rattachée (Task 1, design 2026-12-02 : source "local" pour
    /// les nouvelles écritures, "philia" sur les lignes historiques), kind
    /// client|salarie, id de la fiche `persons`, snapshot nom/prénom — tout
    /// NULL = document général.
    pub ext_source: Option<String>,
    pub ext_kind: Option<String>,
    pub ext_id: Option<String>,
    pub ext_nom: Option<String>,
    pub ext_prenom: Option<String>,
    pub type_code: Option<String>,
    pub type_libelle: Option<String>,
    /// Domaine métier du type (`rh` | `medicosocial` | `both`) — v2 Task 7,
    /// consommé par le doc Meili (facet `domain`) ; `None` = document sans
    /// type.
    pub type_domain: Option<String>,
    /// Type posé par la classification IA v1 (migration 007) — `true`
    /// jusqu'à la première modification humaine du type (PUT).
    pub ai_suggested: bool,
    /// Titre/dates/métadonnées posés par le job IA `meta` (migration 009,
    /// design 2026-11-29) — `true` jusqu'à la première modification humaine
    /// du champ concerné (PUT).
    pub ai_meta_suggested: bool,
    /// Suivi d'origine IA par champ (migration 010, design 2026-11-30) —
    /// tableau JSONB des clés écrites par le job `meta` ("titre",
    /// "date_debut", "date_fin", clés `metadata`) ; une édition humaine
    /// retire exactement la clé modifiée (PUT). Badge par champ du viewer.
    pub ai_meta_keys: Value,
    /// Opt-out de détection IA posé au dépôt (champ multipart `ai_detect`,
    /// migration 021, design 2026-12-17-ged-ia-depot-phase1) — gouverne
    /// uniquement le pipeline automatique d'ingestion (classify/meta/
    /// identity sautés) ; la relance manuelle manager n'est PAS bloquée.
    pub ai_opt_out: bool,
    /// App déposante (header `X-App-Slug`, migration 022, design
    /// 2026-12-20-ged-phase2) — `None` = dépôt humain ou app sans header ;
    /// `uploaded_by` (client_id SA) reste la trace incontestable.
    pub source_app: Option<String>,
}

/// Projection utilisée par toutes les lectures (listes, PUT, PATCH,
/// deadlines Task 8) — LEFT JOIN document_types (design 2026-11-29 : un
/// document SANS type reste lisible, type_* à NULL) SANS join persons
/// (Task 5 : les documents portent leur identité en colonnes ext_* ; la
/// colonne legacy des fiches internes n'est plus projetée, Task 7). `pub` :
/// partagée avec `routes::deadlines` et `routes::ft_shares` (une seule
/// définition, shape DocumentRow unique).
pub const SELECT_DOCUMENT: &str = "SELECT d.id, d.type_id, d.titre, d.filename, \
     d.stored_path, d.mime_type, d.size_bytes, d.sha256, d.status, d.date_debut, \
     d.date_fin, d.notes, d.uploaded_by, d.deleted_at, d.created_at, d.updated_at, \
     d.search_status, d.retention_until, d.metadata, d.ai_suggested, \
     d.ai_meta_suggested, d.ai_meta_keys, d.ai_opt_out, \
     d.source_app, \
     d.ext_source, d.ext_kind, d.ext_id, d.ext_nom, d.ext_prenom, \
     t.code AS type_code, t.libelle AS type_libelle, t.domain AS type_domain \
     FROM documents d \
     LEFT JOIN document_types t ON t.id = d.type_id";

/// Shape `DocumentItem` du plan — centralisée UNE fois, utilisée partout
/// (stored_path volontairement absent : jamais exposé, spec §8). v2
/// (Task 4) : + `search_status`, `retention_until`, `metadata`. Task 5 :
/// identité externe en clés camelCase `extKind`/`extId`/`extNom`/`extPrenom`
/// (miroir du lookup persons) + `personName` = ext_nom + " " + ext_prenom
/// (null si aucune identité) — les champs person_* du JOIN persons
/// disparaissent.
pub fn document_item_json(row: &DocumentRow) -> Value {
    let person_name = row.ext_nom.as_deref().map(|nom| {
        format!("{nom} {}", row.ext_prenom.as_deref().unwrap_or_default())
            .trim()
            .to_string()
    });
    json!({
        "id": row.id,
        "type_id": row.type_id,
        "titre": row.titre,
        "filename": row.filename,
        "mime_type": row.mime_type,
        "size_bytes": row.size_bytes,
        "sha256": row.sha256,
        "status": row.status,
        "date_debut": row.date_debut.map(|d| d.to_string()),
        "date_fin": row.date_fin.map(|d| d.to_string()),
        "notes": row.notes,
        "uploaded_by": row.uploaded_by,
        "created_at": row.created_at.to_rfc3339(),
        "updated_at": row.updated_at.to_rfc3339(),
        "search_status": row.search_status,
        "retention_until": row.retention_until.map(|d| d.to_string()),
        "metadata": row.metadata,
        "extKind": row.ext_kind,
        "extId": row.ext_id,
        "extNom": row.ext_nom,
        "extPrenom": row.ext_prenom,
        "personName": person_name,
        "type_code": row.type_code,
        "type_libelle": row.type_libelle,
        "aiSuggested": row.ai_suggested,
        "aiMetaSuggested": row.ai_meta_suggested,
        "aiMetaKeys": row.ai_meta_keys,
        "aiOptOut": row.ai_opt_out,
        "sourceApp": row.source_app,
    })
}

/// Shape du DOCUMENT Meilisearch (Task 7, spec v2 §7) — id = id SQL
/// (VARCHAR(36)), `person_name` concaténé pour la recherche (Task 5 :
/// depuis les colonnes ext_nom/ext_prenom), `domain` portant le
/// cloisonnement (champ indexé attendu par le filtre serveur
/// `domain IN [...]`, la facette `domain` et le front `facets?.domain` —
/// review finale C1 : un nom « type_domain » n'était ciblé par AUCUN
/// filterableAttribute → recherche vide pour tout utilisateur habilité),
/// `text_content` pour le plein-texte. Chaque attribut de
/// [`crate::meili::FILTERABLE_ATTRIBUTES`] doit exister ici (pin
/// `pushed_doc_exposes_all_filterable_attributes`).
/// `text_content` doit être PRÉ-TRONQUÉ par l'appelant à
/// `ged_text_max_bytes` ([`crate::extraction::truncate_text`] — la
/// fonction reste sans cfg pour miroir la signature du plan ; le texte
/// complet reste en base, source de vérité).
pub fn meili_doc_json(row: &DocumentRow, text_content: Option<&str>) -> Value {
    let person_name = format!(
        "{} {}",
        row.ext_nom.as_deref().unwrap_or_default(),
        row.ext_prenom.as_deref().unwrap_or_default(),
    )
    .trim()
    .to_string();
    json!({
        "id": row.id,
        "titre": row.titre,
        "filename": row.filename,
        // Task 5 : l'identité externe est indexée sous ext_id/ext_kind
        // (les anciens attributs de fiche interne n'existent plus).
        "ext_id": row.ext_id,
        "person_name": person_name,
        "ext_kind": row.ext_kind,
        "type_code": row.type_code,
        "type_libelle": row.type_libelle,
        "domain": row.type_domain,
        "status": row.status,
        // Task 4 (design 2026-11-30) : metadata indexée ENTIÈRE (cherchable
        // — « ACME » trouve la facture) mais JAMAIS renvoyée dans les hits
        // (garde G2 côté /search). Peut être null (doc sans metadata).
        "metadata": row.metadata,
        "date_debut": row.date_debut.map(|d| d.to_string()),
        "date_fin": row.date_fin.map(|d| d.to_string()),
        "retention_until": row.retention_until.map(|d| d.to_string()),
        "created_at": row.created_at.to_rfc3339(),
        "text_content": text_content,
    })
}

/// Statuts de cycle de vie d'un document (v2 — 4 états, contrainte
/// `documents_status_check` migration 002).
const DOCUMENT_STATUSES: [&str; 4] = ["brouillon", "en_attente_signature", "actif", "archive"];

/// Validation metadata (Task 4, spec v2) : objet JSON, profondeur ≤ 3,
/// clés ≤ 64 caractères, sérialisation ≤ `max_bytes` (config
/// GED_METADATA_MAX_BYTES, défaut 8192). Erreur → message → 422 côté
/// handler (Review Focus 3 : JSON hostile → 422 propre, jamais panic).
pub fn validate_metadata(raw: &str, max_bytes: usize) -> Result<Value, String> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|err| format!("Metadata invalide : JSON attendu ({err})"))?;
    if !value.is_object() {
        return Err("Metadata invalide : objet JSON attendu".to_string());
    }
    if metadata_depth(&value) > 3 {
        return Err("Metadata invalide : profondeur maximum 3".to_string());
    }
    if metadata_longest_key(&value) > 64 {
        return Err("Metadata invalide : clés de 64 caractères maximum".to_string());
    }
    let serialized = serde_json::to_string(&value)
        .map_err(|err| format!("Metadata invalide : sérialisation impossible ({err})"))?;
    if serialized.len() > max_bytes {
        return Err(format!(
            "Metadata trop volumineuse : {} octets (maximum {max_bytes})",
            serialized.len()
        ));
    }
    Ok(value)
}

/// Profondeur de nidification d'une valeur JSON (objet/tableau = 1 niveau,
/// scalaire = 0) — la racine objet compte pour 1.
fn metadata_depth(value: &Value) -> usize {
    match value {
        Value::Object(map) => 1 + map.values().map(metadata_depth).max().unwrap_or(0),
        Value::Array(items) => 1 + items.iter().map(metadata_depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// Longueur de la PLUS LONGUE clé (tous niveaux confondus) — G14 : en
/// CARACTÈRES (`chars().count()`), pas en bytes : la limite « clés ≤ 64 »
/// du spec s'entend lisible à l'écran ; un multibyte (emoji/accents) ne
/// doit pas écourter la borne.
fn metadata_longest_key(value: &Value) -> usize {
    match value {
        Value::Object(map) => map
            .iter()
            .map(|(key, child)| key.chars().count().max(metadata_longest_key(child)))
            .max()
            .unwrap_or(0),
        Value::Array(items) => items.iter().map(metadata_longest_key).max().unwrap_or(0),
        _ => 0,
    }
}

fn db_error(context: &str, err: sqlx::Error) -> Response {
    error!("❌ {context}: {err}");
    detail_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Opération impossible : {err}"),
    )
}

// ---------------------------------------------------------------------------
// Validation partagée — dates, cohérence type/kind (upload ET PUT)
// ---------------------------------------------------------------------------

/// Parse une date ISO `YYYY-MM-DD` (NaiveDate) — erreur → 422
/// `{"detail":"Date invalide : {champ}"}` (contrat du plan Task 7).
fn parse_date(field: &str, raw: &str) -> Result<NaiveDate, Response> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| {
        detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Date invalide : {field}"),
        )
    })
}

/// Vérifie la cohérence (applies_to du type, kind de la fiche ou None pour
/// un document général) — Ok(()) ou la réponse 422 exacte du plan
/// (fiche : « Type incohérent : « {code} » ne s'applique pas aux fiches
/// {kind} » ; général : « Type requis : les documents généraux exigent un
/// type « both » »).
fn check_coherence(applies_to: &str, code: &str, kind: Option<&str>) -> Result<(), Response> {
    let ok = match kind {
        Some(kind) => applies_to == "both" || applies_to == kind,
        None => applies_to == "both",
    };
    if ok {
        Ok(())
    } else {
        Err(match kind {
            Some(kind) => detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("Type incohérent : « {code} » ne s'applique pas aux fiches {kind}"),
            ),
            None => detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Type requis : les documents généraux exigent un type « both »".to_string(),
            ),
        })
    }
}

// ---------------------------------------------------------------------------
// POST /api/documents — upload multipart STREAMÉ (manager)
// ---------------------------------------------------------------------------

/// Cap de profondeur des remontées récursives de la chaîne de versions
/// (Task 8, spec §8 — ceinture de sécurité : une chaîne de 100+ niveaux est
/// traitée comme suspecte, JAMAIS parcourue au-delà — aucune boucle
/// infinie possible, même sur base altérée).
const VERSION_CHAIN_CAP: i64 = 100;

/// Garde anti-cycle défensive (Task 8, spec §8) : remonte la chaîne des
/// ancêtres du parent visé (`WITH RECURSIVE`, plafonnée à
/// [`VERSION_CHAIN_CAP`]) — `true` (→ 422 côté appelant) si l'id du NOUVEAU
/// document (généré avant INSERT) apparaît dans la chaîne OU si le cap est
/// atteint. En nominal la chaîne est insert-only donc sans cycle : la garde
/// ne protège qu'une base altérée (Review Focus 4 : 422, jamais de boucle
/// infinie).
async fn version_cycle_detected(
    pool: &sqlx::PgPool,
    parent_id: &str,
    new_id: &str,
) -> Result<bool, sqlx::Error> {
    let (chain_size, contains_new): (i64, bool) = sqlx::query_as(
        "WITH RECURSIVE chain AS (\
             SELECT id, parent_document_id, 1 AS depth \
             FROM documents WHERE id = $1 \
             UNION ALL \
             SELECT d.id, d.parent_document_id, c.depth + 1 \
             FROM documents d JOIN chain c ON d.id = c.parent_document_id \
             WHERE c.depth < $3) \
         SELECT count(*)::bigint, COALESCE(bool_or(id = $2), false) FROM chain",
    )
    .bind(parent_id)
    .bind(new_id)
    .bind(VERSION_CHAIN_CAP)
    .fetch_one(pool)
    .await?;
    Ok(contains_new || chain_size >= VERSION_CHAIN_CAP)
}

/// Fichier streamé du multipart (FIX I-1 — mémoire) : le contenu est écrit
/// au fil des chunks dans un fichier temporaire posé SOUS UPLOADS_DIR (même
/// volume que la destination finale → persistance par rename, jamais de
/// copie cross-device), la taille et le SHA-256 sont comptés de façon
/// incrémentale. Les octets complets ne passent JAMAIS par la RAM (le
/// conteneur est limité à 512 Mo, un dépôt peut porter ~500 Mo).
struct UploadFile {
    filename: String,
    mime_type: Option<String>,
    temp: tempfile::NamedTempFile,
    size_bytes: u64,
    sha256: String,
}

/// Digest SHA-256 → hexadécimal minuscule (64 caractères — `CHAR(64)` en
/// base, même format que [`crate::storage::sha256_hex`]).
fn finalize_sha256(hasher: Sha256) -> String {
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Stream UNE part `files` vers un fichier temporaire : chunk par chunk
/// (`field.chunk()` — jamais `field.bytes()`), compteur d'octets + SHA-256
/// incrémentaux. Dépassement de `max_size` → `Err(422 « Fichier trop
/// volumineux »)` SANS lire la suite du flux (abort early ; le temporaire
/// est supprimé par son drop). Erreur de lecture multipart → 422 « Requête
/// multipart invalide » ; erreur d'écriture disque → 500 « Écriture du
/// document impossible ».
async fn stream_field_to_temp(
    uploads_dir: &str,
    field: &mut Field<'_>,
    max_size: u64,
) -> Result<UploadFile, Response> {
    let filename = field.file_name().unwrap_or_default().to_string();
    let mime_type = field.content_type().map(str::to_string);

    // Temporaire sous UPLOADS_DIR (idempotent, base créée au début du
    // handler) — supprimé automatiquement en cas d'abandon.
    let temp = match tempfile::Builder::new()
        .prefix(".ged-upload-")
        .tempfile_in(uploads_dir)
    {
        Ok(temp) => temp,
        Err(err) => {
            error!("❌ Fichier temporaire impossible : {err}");
            return Err(detail_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Écriture du document impossible".to_string(),
            ));
        }
    };

    let mut hasher = Sha256::new();
    let mut size_bytes: u64 = 0;
    let mut oversize: Option<u64> = None;
    loop {
        match field.chunk().await {
            Ok(Some(chunk)) => {
                size_bytes = size_bytes.saturating_add(chunk.len() as u64);
                if size_bytes > max_size {
                    // Abort early : la suite du flux n'est PAS lue — le
                    // champ est droppé avec la requête, le temporaire avec lui.
                    oversize = Some(size_bytes);
                    break;
                }
                hasher.update(&chunk);
                if let Err(err) = temp.as_file().write_all(&chunk) {
                    error!("❌ Écriture chunk temporaire : {err}");
                    return Err(detail_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Écriture du document impossible".to_string(),
                    ));
                }
            }
            Ok(None) => break,
            Err(err) => {
                error!("❌ Lecture fichier multipart : {err}");
                return Err(detail_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Requête multipart invalide".to_string(),
                ));
            }
        }
    }

    if let Some(size) = oversize {
        let mo = size as f64 / 1_048_576.0;
        let max_mo = max_size as f64 / 1_048_576.0;
        return Err(detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Fichier trop volumineux : {filename} ({mo:.1} Mo, maximum {max_mo:.0} Mo)"),
        ));
    }

    Ok(UploadFile {
        filename,
        mime_type,
        temp,
        size_bytes,
        sha256: finalize_sha256(hasher),
    })
}

/// Identité RÉSOLUE CÔTÉ SERVEUR (design 2026-12-02-ged-identites-locales)
/// — le snapshot nom/prénom vient de la fiche locale `persons`, JAMAIS des
/// champs client. `ext_source` est épinglé à "local" (nouvelles écritures ;
/// les lignes historiques 'philia' restent valides en base).
struct ResolvedIdentity {
    ext_kind: String,
    ext_id: String,
    ext_nom: String,
    ext_prenom: Option<String>,
}

impl ResolvedIdentity {
    const EXT_SOURCE: &'static str = "local";
}

/// Résolution d'une identité LOCALE partagée upload + PUT (design
/// 2026-12-02, ex-fail-closed proxy-metier) — lecture `persons` par id :
/// 1) fiche trouvée ET ACTIVE → snapshot nom/prénom de la fiche ; 2) fiche
///    trouvée DÉSACTIVÉE → 422 « Fiche désactivée » (follow-ups reviews
///    v0.24.0 : plus aucun rattachement sur une fiche inactive — la
///    réactivation est la voie) ; 3) id inconnu → 422 « Identité inconnue ».
///    Plus AUCUN réseau ni repli : la résolution est locale et toujours
///    disponible. Les champs client ext_nom/ext_prenom ne sont JAMAIS lus.
async fn resolve_identity_or_422(
    state: &AppState,
    ext_kind: &str,
    ext_id: &str,
) -> Result<ResolvedIdentity, Response> {
    match persons::get_person(&state.pool, ext_id).await {
        Ok(Some(person)) if person.actif => Ok(ResolvedIdentity {
            ext_kind: ext_kind.to_string(),
            ext_id: ext_id.to_string(),
            ext_nom: person.nom,
            ext_prenom: Some(person.prenom),
        }),
        Ok(Some(_)) => Err(detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Fiche désactivée".to_string(),
        )),
        Ok(None) => Err(detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Identité inconnue".to_string(),
        )),
        Err(err) => Err(db_error("Lecture identité locale", err)),
    }
}

/// Segment de chemin de stockage d'un document SANS type (design
/// 2026-11-29-ged-generalisation) — arbo
/// `{kind}/{identité}/non-classe/{YYYY}/{MM}/` (format `is_safe_component`
/// respecté : alnum + tiret).
const STORAGE_UNTYPED: &str = "non-classe";

/// Types EFFECTIFS par fichier du dépôt (design 2026-11-29-ged-generalisation)
/// — `type_ids` présent → prioritaire sur `type_id` (rétro-compat) :
/// - `type_ids` (chaîne JSON `[string|null, …]`, alignée sur l'ordre
///   d'ARRIVÉE des parties `files` — les champs texte partent dans une
///   HashMap, seul l'ordre des fichiers compte) : JSON invalide ou entrée
///   non string/null → 422 « type_ids invalide : tableau JSON attendu » ;
///   longueur ≠ nombre de fichiers → 422 « type_ids doit contenir autant
///   d'entrées que de fichiers ({n}) » ;
/// - sinon `type_id` unique non vide → le même type pour tout le lot
///   (comportement historique inchangé) ;
/// - sinon (aucun champ, ou vide) → tout le lot sans type (`None`).
fn build_per_file_types(
    fields: &HashMap<String, String>,
    n_files: usize,
) -> Result<Vec<Option<String>>, Response> {
    if let Some(raw) = fields.get("type_ids").filter(|v| !v.is_empty()) {
        let parsed: Vec<Option<String>> = match serde_json::from_str(raw) {
            Ok(value) => value,
            Err(_) => {
                return Err(detail_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "type_ids invalide : tableau JSON attendu".to_string(),
                ))
            }
        };
        if parsed.len() != n_files {
            return Err(detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("type_ids doit contenir autant d'entrées que de fichiers ({n_files})"),
            ));
        }
        return Ok(parsed);
    }
    if let Some(id) = fields.get("type_id").filter(|v| !v.is_empty()) {
        return Ok(vec![Some(id.clone()); n_files]);
    }
    Ok(vec![None; n_files])
}

async fn upload_documents(
    State(state): State<Arc<AppState>>,
    Extension(ged): Extension<Arc<GedSettings>>,
    guard: RoleGuard,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    let max_files = ged.ged_max_files_per_upload;
    let max_size = ged.ged_max_file_size_bytes;

    // ---- 0bis. Provenance app déposante (design 2026-12-20-ged-phase2,
    //          header convention parc ft_shares §7) : `X-App-Slug` — charset
    //          slug strict, 422 AVANT tout streaming (temporaires jamais
    //          créés). Absent → NULL (dépôt humain ou app sans header).
    //          Trust : convention parc (pas une preuve crypto) — la trace
    //          incontestable reste `uploaded_by` (= client_id du SA).
    let source_app = match headers.get("x-app-slug").and_then(|v| v.to_str().ok()) {
        None | Some("") => None,
        Some(slug)
            if slug.len() <= 100
                && !slug.is_empty()
                && slug
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') =>
        {
            Some(slug.to_string())
        }
        Some(_) => {
            return detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Header X-App-Slug invalide (attendu : slug minuscules, chiffres, tirets)"
                    .to_string(),
            );
        }
    };

    // ---- 0. Gates AVANT TOUT (design 2026-12-02-fiche-personne, Task 1) :
    //         a) seuil runtime `documents_upload` (défaut user) — 403
    //         dynamique byte-exact hub-client ;
    //         b) garde vide-habilitation (fail-closed) : un déposant
    //         non-bypass aux habilitations VIDES ne dépose RIEN — 403
    //         « Domaine non habilité » AVANT le streaming (aucun temporaire
    //         écrit), même sans type (le garde systématique 6bis ne voit que
    //         les types FOURNIS — sans lui, un lot sans type passerait).
    //         Les habilitations sont lues UNE fois ici et réutilisées en
    //         6bis (une seule requête user_domains par upload).
    if let Err(response) = thresholds::check_threshold(
        &state.pool,
        &state.cfg.app_slug,
        guard.payload(),
        thresholds::TH_UPLOAD,
    )
    .await
    {
        return response;
    }
    let domains = allowed_domains(&state.pool, guard.payload(), &state.cfg.app_slug).await;
    if domains.as_ref().is_some_and(|list| list.is_empty()) {
        return forbidden_domain();
    }

    // Base uploads en place AVANT de poser les temporaires (idempotent —
    // elle existe déjà au boot et dans les tests, ceinture + bretelles).
    if let Err(err) = tokio::fs::create_dir_all(&state.cfg.uploads_dir).await {
        error!("❌ Création répertoire uploads : {err}");
        return detail_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Écriture du document impossible".to_string(),
        );
    }

    // ---- 1. Lecture STREAMÉE des parties (aucun accès DB avant le
    //         comptage — l'ordre des validations du plan fixe le comptage EN
    //         PREMIER). FIX I-1 : chaque `files` va sur disque au fil des
    //         chunks ; les deux limites (nb fichiers, taille par fichier)
    //         abortent DÈS la part excédentaire, sans lire la suite.
    let mut files: Vec<UploadFile> = Vec::new();
    let mut fields: HashMap<String, String> = HashMap::new();
    loop {
        let mut field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(err) => {
                error!("❌ Multipart invalide : {err}");
                return detail_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Requête multipart invalide".to_string(),
                );
            }
        };
        let name = field.name().unwrap_or_default().to_string();
        if name == "files" {
            // Comptage au fil des parts : dès la part excédentaire (n°
            // max_files + 1), on abandonne SANS lire la suite — n est donc
            // le compteur à la détection, pas le total déclaré.
            if files.len() >= max_files {
                let n = files.len() + 1;
                return detail_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("Trop de fichiers : {n} (maximum {max_files})"),
                );
            }
            match stream_field_to_temp(&state.cfg.uploads_dir, &mut field, max_size).await {
                Ok(file) => files.push(file),
                Err(response) => return response,
            }
        } else {
            let value = field.text().await.unwrap_or_default();
            fields.insert(name, value);
        }
    }

    // ---- 2. Fichier d'au moins une part ? (la limite de nb fichiers est
    //         déjà appliquée au fil de l'eau).
    if files.is_empty() {
        return detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Aucun fichier reçu".to_string(),
        );
    }

    // ---- 3. Dates (validation de body, avant les accès DB).
    let date_debut = match fields.get("date_debut") {
        Some(raw) if !raw.is_empty() => match parse_date("date_debut", raw) {
            Ok(date) => Some(date),
            Err(response) => return response,
        },
        _ => None,
    };
    let date_fin = match fields.get("date_fin") {
        Some(raw) if !raw.is_empty() => match parse_date("date_fin", raw) {
            Ok(date) => Some(date),
            Err(response) => return response,
        },
        _ => None,
    };

    // ---- 3bis. Metadata (Task 4 v2) : champ optionnel `metadata` (string
    //         JSON) validé AVANT tout accès DB/écriture — 422 « Metadata
    //         … » si hostile (objet, profondeur ≤ 3, clés ≤ 64 car.,
    //         sérialisation ≤ GED_METADATA_MAX_BYTES).
    let metadata = match fields.get("metadata").filter(|m| !m.is_empty()) {
        Some(raw) => match validate_metadata(raw, ged.ged_metadata_max_bytes) {
            Ok(value) => Some(value),
            Err(message) => {
                return detail_response(StatusCode::UNPROCESSABLE_ENTITY, message);
            }
        },
        None => None,
    };

    // ---- 3bis-2. ai_detect (design 2026-12-17-ged-ia-depot-phase1) :
    //         opt-out de détection IA pour le LOT ENTIER — défaut "true".
    //         Parse STRICT : toute autre valeur → 422 avant toute écriture
    //         (le dépôt ne devine jamais ; temporaires supprimés par drop).
    let ai_opt_out = match fields.get("ai_detect").map(|s| s.trim()) {
        None | Some("") => false,
        Some("false") => true,
        Some("true") => false,
        Some(_) => {
            return detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Champ ai_detect invalide (attendu : true ou false)".to_string(),
            );
        }
    };

    // ---- 3ter. Parent de versioning (Task 8 v2, spec §8) : champ
    //         optionnel `parent_document_id` — 422 « Document parent
    //         indisponible » si inexistant OU soft-deleted (G15 : message
    //         UNIFIÉ — un 422 distinct « supprimé »/introuvable ouvrait un
    //         oracle d'existence sur les ids ; RIEN n'est écrit). La garde
    //         anti-cycle défensive, qui exige l'id du NOUVEAU document, est
    //         posée par fichier juste avant l'INSERT (version_cycle_detected).
    let parent_id = match fields.get("parent_document_id").filter(|p| !p.is_empty()) {
        Some(raw) => {
            // type_id est NULLABLE (migration 006) : un parent sans type est
            // référençable — la garde de cloisonnement le traite comme
            // visible par tous (`ensure_document_allowed(None)` → Ok).
            let parent_row = sqlx::query_as::<_, (Option<chrono::DateTime<Utc>>, Option<String>)>(
                "SELECT deleted_at, type_id FROM documents WHERE id = $1",
            )
            .bind(raw)
            .fetch_optional(&state.pool)
            .await;
            let parent_type_id = match parent_row {
                Ok(Some((None, type_id))) => type_id,
                Ok(Some((Some(_), _))) => {
                    return detail_response(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "Document parent indisponible".to_string(),
                    );
                }
                Ok(None) => {
                    return detail_response(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "Document parent indisponible".to_string(),
                    );
                }
                Err(err) => return db_error("Upload lecture parent", err),
            };
            // Cloisonnement du parent (review finale minor 8) : un parent
            // hors habilitations ne peut pas servir de racine de version —
            // 403 « Domaine non habilité » AVANT toute écriture (miroir
            // download/PUT ; sinon un manager rh chaînerait un avenant sur
            // un doc Social invisible). La garde prend le TYPE du parent
            // (même contrat que download/PUT) ; parent SANS type → visible
            // par tous (garde `None` → Ok).
            if let Err(response) = ensure_document_allowed(
                &state.pool,
                guard.payload(),
                &state.cfg.app_slug,
                parent_type_id.as_deref(),
            )
            .await
            {
                return response;
            }
            Some(raw.clone())
        }
        None => None,
    };

    // ---- 3ter. Doublons ignorés (design 2026-11-29-ged-upload-bulk) :
    //         marquage single-pass AVANT les validations de type — un
    //         fichier ignoré ne sera jamais déposé : valider SON type
    //         (404/422/403) ne servirait qu'à bloquer le sous-lot pour
    //         rien (fail-closed préservé pour les conservés). Périmètre
    //         GLOBAL, vivants uniquement (un contenu purgé RGPD se
    //         redépose). Ordre du marquage, fichier par fichier :
    //         (1) hash déjà conservé DANS le lot → `duplicate_in_batch`
    //         (le premier gardé fait foi) ; (2) hash vivant en base →
    //         `duplicate_existing` (id + titre du doc existant) ;
    //         (3) sinon conservé. Best-effort : temporaires des ignorés
    //         supprimés par drop, pas de rename ni d'INSERT.
    let mut conserved_hashes: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let all_hashes: Vec<String> = files.iter().map(|f| f.sha256.clone()).collect();
    // Habilitations du déposant (revue I1) : le titre/id du doublon existant
    // n'est divulgué QUE si le document est visible dans son périmètre
    // (fail-closed, miroir ensure_document_allowed / step 6bis).
    let domains = allowed_domains(&state.pool, guard.payload(), &state.cfg.app_slug).await;
    let mut existing_by_hash: HashMap<String, (String, String, Option<String>)> = HashMap::new();
    if !all_hashes.is_empty() {
        let rows = sqlx::query_as::<_, (String, String, String, Option<String>)>(
            "SELECT d.sha256, d.id, d.titre, t.domain FROM documents d \
             LEFT JOIN document_types t ON t.id = d.type_id \
             WHERE d.sha256 = ANY($1) AND d.deleted_at IS NULL \
             ORDER BY d.created_at",
        )
        .bind(&all_hashes)
        .fetch_all(&state.pool)
        .await;
        match rows {
            Ok(rows) => {
                for (sha, id, titre, domain) in rows {
                    existing_by_hash
                        .entry(sha.clone())
                        .or_insert((id, titre, domain));
                }
            }
            Err(err) => return db_error("Dédoublonnage upload", err),
        }
    }
    let mut skipped: Vec<Value> = Vec::new();
    let mut conserved_idx: Vec<usize> = Vec::new();
    // Mode VERSION (parent_document_id) : AUCUN dédoublonnage — un avenant
    // au contenu identique au parent est un acte archivistique volontaire
    // (nouvelle version), pas un doublon (ruling : revue de design).
    let dedup_active = parent_id.is_none();
    for (idx, file) in files.iter().enumerate() {
        if dedup_active && !conserved_hashes.insert(file.sha256.as_str()) {
            skipped.push(json!({
                "filename": file.filename,
                "sha256": file.sha256,
                "reason": "duplicate_in_batch",
                "existing_document_id": Value::Null,
                "existing_titre": Value::Null,
            }));
            continue;
        }
        if dedup_active {
            if let Some((id, titre, domain)) = existing_by_hash.get(file.sha256.as_str()) {
                // Revue I1 : id/titre divulgués seulement si le doublon est
                // VISIBLE (domaine NULL/both ou habilité) — sinon l'entrée
                // reste (le fichier est bien ignoré) mais ne révèle rien.
                let visible = domain
                    .as_deref()
                    .map(|d| type_allowed(domains.as_ref(), d))
                    .unwrap_or(true);
                skipped.push(json!({
                    "filename": file.filename,
                    "sha256": file.sha256,
                    "reason": "duplicate_existing",
                    "existing_document_id": if visible { json!(id) } else { Value::Null },
                    "existing_titre": if visible { json!(titre) } else { Value::Null },
                }));
                continue;
            }
        }
        conserved_idx.push(idx);
    }
    drop(conserved_hashes);
    // Retrait des entrées `type_ids` des ignorés (aligné sur l'ordre
    // d'arrivée) — SI le JSON est parsable ; sinon le brut passe tel quel
    // et `build_per_file_types` répondra le 422 historique (requête
    // malformée, miroir du comportement existant). Le retrait ne s'applique
    // QUE si le tableau est ALIGNÉ sur les fichiers d'origine (sinon on
    // laisse le brut : le 422 « longueur » historique doit survivre).
    if (!conserved_idx.is_empty() || !skipped.is_empty()) && dedup_active {
        if let Some(raw) = fields.get("type_ids") {
            if let Ok(parsed) = serde_json::from_str::<Vec<Option<String>>>(raw) {
                if parsed.len() == all_hashes.len() {
                    let kept: Vec<Option<String>> =
                        conserved_idx.iter().map(|&i| parsed[i].clone()).collect();
                    if let Ok(serialized) = serde_json::to_string(&kept) {
                        fields.insert("type_ids".to_string(), serialized);
                    }
                }
            }
        }
    }
    // Reconstruction : seuls les conservés suivent (le temporaire des
    // ignorés est supprimé par drop de `TempPath`).
    let mut conserved_files: Vec<UploadFile> = Vec::with_capacity(conserved_idx.len());
    {
        let conserved_set: std::collections::HashSet<usize> =
            conserved_idx.iter().copied().collect();
        for (idx, file) in files.into_iter().enumerate() {
            if conserved_set.contains(&idx) {
                conserved_files.push(file);
            }
            // else : drop de `file` supprime le temporaire.
        }
    }
    let files = conserved_files;

    // ---- 4. Types par fichier (design 2026-11-29-ged-generalisation) :
    //         `type_ids` prioritaire sur `type_id` (rétro-compat), aucun
    //         champ → lot SANS type. Puis lecture des types DISTINCTS
    //         fournis (404 « Type introuvable » contrôlé AVANT la résolution
    //         identité — aucun appel proxy, ordre historique conservé) :
    //         id → (code, libellé, applies_to, domain) pour la cohérence,
    //         le cloisonnement, le stockage et la réponse 201.
    let per_file_types = match build_per_file_types(&fields, files.len()) {
        Ok(types) => types,
        Err(response) => return response,
    };
    let mut seen_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let distinct_type_ids: Vec<String> = per_file_types
        .iter()
        .flatten()
        .filter(|id| seen_ids.insert(id.as_str()))
        .cloned()
        .collect();
    let mut types_by_id: HashMap<String, (String, String, String, String)> = HashMap::new();
    if !distinct_type_ids.is_empty() {
        let rows = sqlx::query_as::<_, (String, String, String, String, String)>(
            "SELECT id, code, libelle, applies_to, domain FROM document_types WHERE id = ANY($1)",
        )
        .bind(&distinct_type_ids)
        .fetch_all(&state.pool)
        .await;
        match rows {
            Ok(rows) => {
                for (id, code, libelle, applies_to, domain) in rows {
                    types_by_id.insert(id, (code, libelle, applies_to, domain));
                }
            }
            Err(err) => return db_error("Upload lecture type", err),
        }
        if types_by_id.len() != distinct_type_ids.len() {
            return detail_response(StatusCode::NOT_FOUND, "Type introuvable".to_string());
        }
    }

    // ---- 5. Identité LOCALE (Task 1, design 2026-12-02) : champs texte
    //         `ext_kind` + `ext_id` fournis ENSEMBLE ou absents ENSEMBLE
    //         (422 « … ensemble ») — document général sinon. La résolution
    //         est SERVEUR et LOCALE (jamais de confiance au client pour le
    //         snapshot, plus AUCUN réseau) : lecture `persons` par id →
    //         snapshot (ext_source="local", ext_nom/ext_prenom de la fiche) ;
    //         id inconnu → 422 « Identité inconnue » (fail-closed : JAMAIS
    //         de doc rattaché à une identité inconnue).
    //         Les champs client ext_nom/ext_prenom, s'ils existent, sont
    //         IGNORÉS (jamais lus).
    let identity = match (
        fields.get("ext_kind").filter(|k| !k.is_empty()),
        fields.get("ext_id").filter(|i| !i.is_empty()),
    ) {
        (Some(ext_kind), Some(ext_id)) => {
            // Résolveur partagé (Task 2 : extrait du bloc inline Task 6 —
            // même sémantique fail-closed, 422 byte-exacts conservés).
            Some(
                match resolve_identity_or_422(&state, ext_kind, ext_id).await {
                    Ok(identity) => identity,
                    Err(response) => return response,
                },
            )
        }
        (Some(_), None) | (None, Some(_)) => {
            return detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "ext_kind et ext_id doivent être fournis ensemble".to_string(),
            );
        }
        (None, None) => None,
    };

    // ---- 6. Cohérence applies_to / kind (422, Review Focus 2 — rien écrit)
    //         par type DISTINCT fourni (design 2026-11-29 : les entrées
    //         `null` de `type_ids` n'ont pas de type → aucune contrainte) :
    //         kind = celui de l'identité externe (commune au lot), None pour
    //         un document général — sémantique inchangée.
    for id in &distinct_type_ids {
        let (code, _, applies_to, _) = &types_by_id[id];
        if let Err(response) = check_coherence(
            applies_to,
            code,
            identity.as_ref().map(|identity| identity.ext_kind.as_str()),
        ) {
            return response;
        }
    }

    // ---- 6bis. Cloisonnement (Task 3 v2, fail-closed) : le domaine de
    //         CHAQUE type visé doit être habilité (types « both » visibles
    //         par tout habilité ; admin/service bypassent). 403 AVANT toute
    //         écriture. Habilitations lues UNE fois en tête de handler
    //         (garde vide-habilitation — section 0) : ici la garde
    //         systématique PAR TYPE fourni.
    for id in &distinct_type_ids {
        let (_, _, _, domain) = &types_by_id[id];
        if !type_allowed(domains.as_ref(), domain) {
            return forbidden_domain();
        }
    }

    // ---- 6ter/6quater SUPPRIMÉS (design 2026-11-29-ged-upload-bulk) : le
    //         dédoublonnage se fait EN TÊTE (---- 3ter, marquage skip) —
    //         un doublon n'est plus un 409 mais un fichier ignoré, rapporté
    //         dans la réponse 201.

    // ---- 7. Écriture finale (chemin serveur confiné, spec §8) + INSERT.
    //         FIX I-1 : la taille par fichier a DÉJÀ été appliquée pendant
    //         le streaming (abort early 422) — ici les temporaires (validés,
    //         empreinte et taille connus) rejoignent leur chemin final par
    //         rename, PUIS l'INSERT. Arbo UUID pure (spec v2 §4)
    //         {kind}/{identité}/{type_code}/{YYYY}/{MM}/ — doc typé :
    //         kind=ext_kind, identité=ext_id ; document général :
    //         kind="general", identité="none" (cohérence fixée, pinée test).
    let storage_kind = identity
        .as_ref()
        .map(|identity| identity.ext_kind.clone())
        .unwrap_or_else(|| "general".to_string());
    let storage_identity = identity
        .as_ref()
        .map(|identity| identity.ext_id.clone())
        .unwrap_or_else(|| "none".to_string());
    let base = StdPath::new(&state.cfg.uploads_dir);
    let titre = fields
        .get("titre")
        .filter(|t| !t.is_empty())
        .cloned()
        .unwrap_or_default();
    let notes = fields.get("notes").filter(|n| !n.is_empty()).cloned();
    let uploaded_by = guard.payload().sub.clone();

    let mut created_ids: Vec<String> = Vec::with_capacity(files.len());
    for (file_index, file) in files.into_iter().enumerate() {
        let doc_id = uuid::Uuid::new_v4().to_string();
        // Garde anti-cycle défensive (Task 8, spec §8) : le parent visé ne
        // doit avoir AUCUNE chaîne d'ancêtres contenant l'id du NOUVEAU
        // document, ni atteindre le cap de profondeur — 422 AVANT toute
        // écriture de fichier/INSERT.
        if let Some(pid) = &parent_id {
            match version_cycle_detected(&state.pool, pid, &doc_id).await {
                Ok(true) => {
                    return detail_response(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "Cycle de versions détecté".to_string(),
                    );
                }
                Ok(false) => {}
                Err(err) => return db_error("Garde anti-cycle", err),
            }
        }
        // Nommage UUID pur (spec v2 §4) : nom = id serveur + extension
        // sûre (le nom original n'entre plus dans le chemin) ; partition
        // année/mois du dépôt. Segment type PAR FICHIER : code du type visé
        // ou « non-classe » ([`STORAGE_UNTYPED`]) pour un doc sans type.
        let ext = storage::safe_extension(&file.filename);
        let type_segment = match &per_file_types[file_index] {
            Some(id) => types_by_id[id].0.as_str(),
            None => STORAGE_UNTYPED,
        };
        let full = match storage::build_stored_path(
            base,
            &storage_kind,
            &storage_identity,
            type_segment,
            &doc_id,
            &ext,
            Utc::now().date_naive(),
        ) {
            Ok(path) => path,
            Err(err) => {
                error!("⛔ Chemin refusé (confinement) : {err}");
                // G13 : message exact du confinement — le nom original
                // n'entrant plus dans le chemin, « Nom de fichier
                // invalide » n'avait plus de sens (composant métier hors
                // format ou canonicalisation hors base = PathEscape).
                return detail_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Chemin hors du répertoire de stockage".to_string(),
                );
            }
        };
        // Validations passées → le temporaire rejoint son chemin final par
        // rename (même volume ; la cible n'existe jamais : doc_id uuid v4).
        // Répertoires parents créés d'abord (miroir write_document : l'arbo
        // {kind}/{identité}/{type_code}/{YYYY}/{MM}/ n'existe pas au
        // premier dépôt).
        // En cas d'échec, le temporaire est supprimé par le drop de
        // l'erreur de persistance.
        if let Some(parent) = full.parent() {
            if let Err(err) = tokio::fs::create_dir_all(parent).await {
                error!("❌ Création répertoires document ({parent:?}) : {err}");
                return detail_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Écriture du document impossible".to_string(),
                );
            }
        }
        if let Err(err) = file.temp.persist(&full) {
            error!("❌ Persistance document ({full:?}) : {err}");
            return detail_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Écriture du document impossible".to_string(),
            );
        }
        // stored_path en base = chemin RELATIF sous UPLOADS_DIR (spec §4) ;
        // le handler re-résout sous UPLOADS_DIR au download (jamais l'inverse).
        let stored_path = full
            .strip_prefix(base)
            .unwrap_or(&full)
            .to_string_lossy()
            .to_string();
        let sha256 = file.sha256;
        let size_bytes = file.size_bytes as i64;
        // Rattachement (Task 6) : ext_source/ext_kind/ext_id/ext_nom/
        // ext_prenom (l'upload n'écrit JAMAIS la colonne legacy des fiches
        // internes ; snapshot nom/prénom résolu serveur, tout NULL pour un
        // document général).
        let (ext_source, ext_kind, ext_id, ext_nom, ext_prenom) = match &identity {
            Some(identity) => (
                Some(ResolvedIdentity::EXT_SOURCE),
                Some(identity.ext_kind.as_str()),
                Some(identity.ext_id.as_str()),
                Some(identity.ext_nom.as_str()),
                identity.ext_prenom.as_deref(),
            ),
            None => (None, None, None, None, None),
        };
        let inserted = sqlx::query(
            "INSERT INTO documents (id, ext_source, ext_kind, ext_id, ext_nom, ext_prenom, \
             type_id, titre, filename, stored_path, \
             mime_type, size_bytes, sha256, date_debut, date_fin, notes, uploaded_by, \
             metadata, parent_document_id, ai_opt_out, source_app) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, \
             $17, $18, $19, $20, $21)",
        )
        .bind(&doc_id)
        .bind(ext_source)
        .bind(ext_kind)
        .bind(ext_id)
        .bind(ext_nom)
        .bind(ext_prenom)
        // Type PAR FICHIER : Option → NULL pour un document sans type
        // (migration 006, design 2026-11-29-ged-generalisation).
        .bind(per_file_types[file_index].clone())
        // titre défaut : nom de fichier (du dépôt, sinon filename nettoyé).
        .bind(if titre.is_empty() {
            &file.filename
        } else {
            &titre
        })
        .bind(&file.filename)
        .bind(&stored_path)
        .bind(&file.mime_type)
        .bind(size_bytes)
        .bind(&sha256)
        .bind(date_debut)
        .bind(date_fin)
        .bind(&notes)
        .bind(&uploaded_by)
        .bind(&metadata)
        .bind(&parent_id)
        // Opt-out IA du lot (design 2026-12-17) : le worker sautera
        // classify/meta/identity ; extraction + sync inconditionnels.
        .bind(ai_opt_out)
        // Provenance app déposante (design 2026-12-20) : header X-App-Slug.
        .bind(&source_app)
        .execute(&state.pool)
        .await;
        if let Err(err) = inserted {
            // DB échouée → rollback best-effort du fichier (contrat du plan).
            error!("❌ INSERT document : {err} — rollback fichier {stored_path}");
            let _ = storage::delete_document(&full);
            return db_error("Insertion document", err);
        }
        // Hook rétention (Task 5) : chaque doc inséré voit sa date de purge
        // calculée (type + date_fin/date_debut/created_at). Best-effort :
        // l'échec est loggé, la ligne reste (retention NULL = jamais purgée).
        if let Err(err) = recompute_for_document(&state.pool, &doc_id).await {
            error!("❌ Recalcul rétention ({doc_id}) : {err}");
        }
        // File d'ingestion (Task 7, spec v2 §6) : chaque dépôt enqueue
        // l'extraction — le worker la consommera puis enchaînera le sync
        // Meilisearch. Best-effort : l'échec est loggé, le document reste
        // en `search_status='pending'` (rattrapable par POST
        // /api/documents/{id}/reindex).
        let job_id = uuid::Uuid::new_v4().to_string();
        if let Err(err) =
            sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'extract')")
                .bind(&job_id)
                .bind(&doc_id)
                .execute(&state.pool)
                .await
        {
            error!("❌ Enqueue job extract ({doc_id}) : {err}");
        }
        created_ids.push(doc_id);
    }

    // ---- 9. 201 = enveloppe {items, skipped} (design 2026-11-29-ged-
    //         upload-bulk) : les documents créés (relecture LEFT JOIN,
    //         ordre de dépôt conservé) + les fichiers ignorés (doublons,
    //         marquage ---- 3ter).
    let rows = sqlx::query_as::<_, DocumentRow>(&format!("{SELECT_DOCUMENT} WHERE d.id = ANY($1)"))
        .bind(&created_ids)
        .fetch_all(&state.pool)
        .await;
    match rows {
        Ok(rows) => {
            let by_id: HashMap<&str, &DocumentRow> =
                rows.iter().map(|row| (row.id.as_str(), row)).collect();
            let items: Vec<Value> = created_ids
                .iter()
                .filter_map(|id| by_id.get(id.as_str()).copied())
                .map(document_item_json)
                .collect();
            (
                StatusCode::CREATED,
                Json(json!({"items": items, "skipped": skipped})),
            )
                .into_response()
        }
        Err(err) => db_error("Relecture documents créés", err),
    }
}

// ---------------------------------------------------------------------------
// GET /api/documents — liste filtrée, fenêtrage keyset pur (user, vague 2
// Task 6) : cursor opaque, plus de OFFSET ni de COUNT
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    /// Filtre identité externe (Task 5) : id amont exact.
    ext_id: Option<String>,
    type_id: Option<String>,
    status: Option<String>,
    q: Option<String>,
    meta: Option<String>,
    /// Filtre domaine métier du type (spec §10, G3) : `rh` | `medicosocial`
    /// | `both` (422 sinon) — intersecté à l'habilitation.
    domain: Option<String>,
    /// Filtre kind de l'identité externe (spec §10, G3) : `client` |
    /// `salarie` (422 sinon) — les documents généraux sortent du filtre.
    ext_kind: Option<String>,
    /// Filtre « sans type » (design 2026-11-29) : `true` → uniquement les
    /// documents sans type (`type_id` NULL). Aucune validation (texte brut,
    /// consommé par [`build_documents_filters`]).
    sans_type: Option<String>,
    /// Curseur opaque de fenêtrage ([`keyset_encode_cursor`]) : absent =
    /// première page. L'ancien param `page` a DISPARU de la query (breaking
    /// assumé, spec vague 2 §3.1) : un ancien client qui l'envoie le voit
    /// ignoré par le déserialiseur (pas de 422 dédié) et reçoit une
    /// première page keyset normale (breaking doux, documenté API.md).
    cursor: Option<String>,
    page_size: Option<i64>,
}

const PAGE_SIZE_DEFAULT: i64 = 20;
const PAGE_SIZE_CAP: i64 = 100;

/// Domaines métier filtrables (`document_types.domain`, CHECK migration
/// 002) — « both » reste une valeur de filtre légitime (« types des deux
/// domaines »).
const LIST_DOMAINS: [&str; 3] = ["rh", "medicosocial", "both"];
/// Kinds d'identité externe filtrables (CHECK `documents_ext_kind`,
/// miroir persons.rs).
const LIST_EXT_KINDS: [&str; 2] = ["client", "salarie"];

/// Filtres de liste — champs communs à la liste paginée et au repli
/// dégradé `/search` (Task 7). Extraits de `ListParams` (vague 2, Task 5)
/// pour être consommés par [`build_documents_filters`] : UNE construction
/// de WHERE partagée, seuls les fenêtrages diffèrent (OFFSET liste/repli,
/// keyset liste).
#[derive(Debug, Default)]
pub struct ListFilters {
    pub ext_id: Option<String>,
    pub type_id: Option<String>,
    pub status: Option<String>,
    pub q: Option<String>,
    /// Filtre containment JSONB (v2 Task 4) : `meta=<JSON>` →
    /// `d.metadata @> <JSON>::jsonb`.
    pub meta: Option<String>,
    /// Filtre domaine métier du type (spec §10, G3) — enum validé côté
    /// [`build_documents_filters`] (422), intersecté à l'habilitation.
    pub domain: Option<String>,
    /// Filtre kind de l'identité externe (spec §10, G3) — enum validé (422).
    pub ext_kind: Option<String>,
    /// Filtre « sans type » (design 2026-11-29) : `true` → uniquement les
    /// documents `type_id IS NULL`.
    pub sans_type: Option<String>,
}

impl ListFilters {
    /// Filtres de la liste keyset depuis [`ListQuery`] (vague 2 Task 6) —
    /// le repli `/search` construit les siens (SearchQuery ≠ ListQuery).
    fn from_query(query: &ListQuery) -> Self {
        ListFilters {
            ext_id: query.ext_id.clone(),
            type_id: query.type_id.clone(),
            status: query.status.clone(),
            q: query.q.clone(),
            meta: query.meta.clone(),
            domain: query.domain.clone(),
            ext_kind: query.ext_kind.clone(),
            sans_type: query.sans_type.clone(),
        }
    }

    /// Parse/valide le filtre `meta` (JSON invalide → `Err(422 propre)`,
    /// jamais panic — miroir Review Focus 3).
    fn meta_filter(&self) -> Result<Option<Value>, Response> {
        match &self.meta {
            Some(raw) if !raw.is_empty() => match serde_json::from_str::<Value>(raw) {
                Ok(value) => Ok(Some(value)),
                Err(err) => Err(detail_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("Meta invalide : JSON attendu ({err})"),
                )),
            },
            _ => Ok(None),
        }
    }

    /// Valide les filtres enum G3 (`domain`, `ext_kind`) — hors enum →
    /// `Err(422 {"detail": "…"})` (jamais de filtre ignoré silencieusement).
    fn validate_enums(&self) -> Result<(), Response> {
        if let Some(domain) = self.domain.as_deref().filter(|d| !d.is_empty()) {
            if !LIST_DOMAINS.contains(&domain) {
                return Err(detail_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Domaine invalide : rh, medicosocial ou both attendu".to_string(),
                ));
            }
        }
        if let Some(kind) = self.ext_kind.as_deref().filter(|k| !k.is_empty()) {
            if !LIST_EXT_KINDS.contains(&kind) {
                return Err(detail_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Kind invalide : client ou salarie attendu".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// Paramètres de liste — shape partagée [`list_documents_sql`] (repli
/// dégradé Task 7, construction identique côté `/search`). Le fenêtrage
/// OFFSET (`page`/`page_size` NORMALISÉS par le handler `/search` : défaut
/// 20, cap 100 silencieux — contrat du plan) est propre au repli : la
/// liste paginée est passée au keyset (vague 2, Task 6), seule la
/// construction des filtres ([`build_documents_filters`]) reste commune.
#[derive(Debug, Default)]
pub struct ListParams {
    pub filters: ListFilters,
    pub page: i64,
    pub page_size: i64,
}

/// Valeur de bind d'un filtre de liste — l'ordre d'apparition des clauses
/// dans le WHERE construit par [`build_documents_filters`] fixe l'ordre
/// des `.bind` appliqués par [`bind_filters`]. `Text` porte
/// `Option<String>` : les clauses fail-open `$n::text IS NULL OR …` lient
/// NULL explicite quand le filtre est absent (texte SQL inchangé).
enum FilterValue {
    Text(Option<String>),
    TextList(Vec<String>),
    Jsonb(Value),
}

/// Numérote le paramètre positionnel suivant (`$n`) et avance le curseur —
/// les clauses optionnelles se numérotent à la suite (LIMIT/OFFSET
/// aujourd'hui, tuple keyset Task 6).
fn next_binding(next_param: &mut usize) -> usize {
    let index = *next_param;
    *next_param += 1;
    index
}

/// Construit la clause WHERE des filtres documents (SANS le mot-clé WHERE)
/// + les binds ordonnés — extraite de `list_documents_sql` (vague 2,
///   Task 5) pour être partagée entre la liste paginée et le repli dégradé
///   `/search` (Task 7). Comportement INCHANGÉ (refactor pur) :
/// - parse `meta` 422 et enums 422 `domain`/`ext_kind` (G3) restent ici,
///   dans cet ordre, AVANT toute requête ;
/// - `domains` = habilitations du porteur du token : `None` (admin/service)
///   → aucun filtrage, `Some(liste)` → clause habilitations parenthésée
///   (`$n::text[]`, types `both` toujours visibles, documents SANS type
///   visibles par tous — design 2026-11-29) ;
/// - le fail-closed `Some([])` (page vide sans requête) reste de la
///   responsabilité de l'appelant : il court-circuite AVANT tout SQL,
///   rien à construire dans ce cas ;
/// - `next_param` (entrant = premier `$n` libre, sortant = suivant le
///   dernier bind posé) permet à l'appelant de numéroter ses propres
///   clauses à la suite.
fn build_documents_filters(
    filters: &ListFilters,
    domains: Option<&Vec<String>>,
    next_param: &mut usize,
) -> Result<(String, Vec<FilterValue>), Response> {
    // Ordre des validations inchangé : `meta` d'abord (422 JSON), enums
    // ensuite (422 G3).
    let meta_filter = filters.meta_filter()?;
    filters.validate_enums()?;
    let pattern = filters.q.as_deref().map(|q| format!("%{q}%"));

    // Filtres exacts (fail-open : filtre absent → NULL lié, clause
    // désactivée) + `q` ILIKE sur titre/filename/NOM DE L'IDENTITÉ.
    let ext_id_i = next_binding(next_param);
    let type_id_i = next_binding(next_param);
    let status_i = next_binding(next_param);
    let pattern_i = next_binding(next_param);
    let sans_type_i = next_binding(next_param);
    let mut clause = format!(
        "d.deleted_at IS NULL \
         AND (${ext_id_i}::text IS NULL OR d.ext_id = ${ext_id_i}) \
         AND (${type_id_i}::text IS NULL OR d.type_id = ${type_id_i}) \
         AND (${status_i}::text IS NULL OR d.status = ${status_i}) \
         AND (${pattern_i}::text IS NULL OR d.titre ILIKE ${pattern_i} \
         OR d.filename ILIKE ${pattern_i} \
         OR (d.ext_nom || ' ' || d.ext_prenom) ILIKE ${pattern_i}) \
         AND (${sans_type_i}::text IS DISTINCT FROM 'true' \
         OR d.type_id IS NULL)"
    );
    let mut binds = vec![
        FilterValue::Text(filters.ext_id.clone()),
        FilterValue::Text(filters.type_id.clone()),
        FilterValue::Text(filters.status.clone()),
        FilterValue::Text(pattern),
        // Filtre « sans type » (design 2026-11-29, ruling C1) : actif
        // UNIQUEMENT sur la valeur `true` — absent ou toute autre valeur
        // (p.ex. `false`) = aucun filtre (`IS DISTINCT FROM` couvre NULL).
        FilterValue::Text(filters.sans_type.clone()),
    ];

    // Containment JSONB (v2 Task 4).
    if let Some(meta) = &meta_filter {
        let meta_i = next_binding(next_param);
        clause.push_str(&format!(" AND d.metadata @> ${meta_i}::jsonb"));
        binds.push(FilterValue::Jsonb(meta.clone()));
    }
    // Filtre utilisateur domain= (spec §10, G3) : égalité stricte sur le
    // domaine du type — l'INTERSECTION avec l'habilitation est garantie par
    // la clause qui suit (un user rh demandant domain=medicosocial → vide).
    if filters.domain.as_deref().map(str::is_empty) == Some(false) {
        let domain_i = next_binding(next_param);
        clause.push_str(&format!(" AND t.domain = ${domain_i}"));
        binds.push(FilterValue::Text(Some(
            filters.domain.clone().unwrap_or_default(),
        )));
    }
    // Filtre utilisateur ext_kind= (spec §10, G3) : kind de l'identité
    // externe liée — les documents généraux (ext NULL) sortent du filtre.
    if filters.ext_kind.as_deref().map(str::is_empty) == Some(false) {
        let ext_kind_i = next_binding(next_param);
        clause.push_str(&format!(" AND d.ext_kind = ${ext_kind_i}"));
        binds.push(FilterValue::Text(Some(
            filters.ext_kind.clone().unwrap_or_default(),
        )));
    }
    // Clause habilitations parenthésée (Task 3 v2) : posée dès qu'une
    // liste de domaines existe (bypass = None → aucune clause). Design
    // 2026-11-29 : un document SANS type est visible par tous (équivalent
    // « both ») — `OR d.type_id IS NULL`.
    if let Some(list) = domains {
        let domains_i = next_binding(next_param);
        clause.push_str(&format!(
            " AND (t.domain = 'both' OR t.domain = ANY(${domains_i}::text[]) \
             OR d.type_id IS NULL)"
        ));
        binds.push(FilterValue::TextList(list.clone()));
    }
    Ok((clause, binds))
}

/// Applique les binds de filtres DANS L'ORDRE de
/// [`build_documents_filters`] (match enum → `.bind`) — partagé par les
/// fenêtrages OFFSET (liste + repli `/search`) et keyset (Task 6).
fn bind_filters<'q, O>(
    query: sqlx::query::QueryAs<'q, sqlx::Postgres, O, sqlx::postgres::PgArguments>,
    binds: &'q [FilterValue],
) -> sqlx::query::QueryAs<'q, sqlx::Postgres, O, sqlx::postgres::PgArguments> {
    let mut query = query;
    for bind in binds {
        query = match bind {
            FilterValue::Text(value) => query.bind(value),
            FilterValue::TextList(list) => query.bind(list),
            FilterValue::Jsonb(value) => query.bind(value),
        };
    }
    query
}

/// Requête de liste AVEC filtres — fenêtrage OFFSET partagé par le repli
/// dégradé `/search` (Task 7) ; la liste paginée passe au keyset (vague 2,
/// Task 6). La construction du WHERE est commune via
/// [`build_documents_filters`]. `domains` = habilitations du porteur du
/// token :
/// - `None` (admin/service) → aucun filtrage ;
/// - `Some([])` → liste vide SANS requête (fail-closed) ;
/// - `Some(liste)` → clause domaine (types `both` toujours visibles,
///   `$n::text[]` = paramètre positionné entre les filtres et LIMIT).
///   Retourne `(items, total)` — la shape paginée reste côté appelant.
pub async fn list_documents_sql(
    pool: &sqlx::PgPool,
    params: &ListParams,
    domains: Option<&Vec<String>>,
) -> Result<(Vec<Value>, i64), Response> {
    if let Some(list) = domains {
        if list.is_empty() {
            return Ok((Vec::new(), 0));
        }
    }
    let offset = (params.page - 1) * params.page_size;
    let mut next_param = 1usize;
    let (filter, binds) = build_documents_filters(&params.filters, domains, &mut next_param)?;
    // Paramètres positionnels : LIMIT/OFFSET se numérotent après la
    // dernière clause de filtre.
    let limit_i = next_param;
    let offset_i = next_param + 1;
    let rows = {
        let rows_sql = format!(
            "{SELECT_DOCUMENT} WHERE {filter} \
             ORDER BY d.created_at DESC, d.id DESC LIMIT ${limit_i} OFFSET ${offset_i}"
        );
        // Binds dans l'ordre d'apparition des clauses ([`bind_filters`]),
        // puis LIMIT/OFFSET.
        bind_filters(sqlx::query_as::<_, DocumentRow>(&rows_sql), &binds)
            .bind(params.page_size)
            .bind(offset)
            .fetch_all(pool)
            .await
    };
    match rows {
        Ok(items) => {
            // Le compte partage le WHERE (LEFT JOIN document_types requis
            // par la clause domaine ; FK 1:1 → aucune multiplication de
            // lignes ; LEFT pour les documents sans type).
            let count_sql = format!(
                "SELECT count(*) FROM documents d \
                 LEFT JOIN document_types t ON t.id = d.type_id WHERE {filter}"
            );
            let total = bind_filters(sqlx::query_as::<_, (i64,)>(&count_sql), &binds)
                .fetch_one(pool)
                .await
                .unwrap_or((0,));
            Ok((
                items.iter().map(document_item_json).collect::<Vec<_>>(),
                total.0,
            ))
        }
        Err(err) => Err(db_error("Liste documents", err)),
    }
}

/// Curseur keyset illisible → 422 body exact (jamais 500, jamais une page
/// silencieusement fausse).
fn invalid_cursor() -> Response {
    detail_response(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Curseur invalide".to_string(),
    )
}

/// Encode le curseur keyset : `{created_at en microsecondes epoch, 16
/// caractères hex minuscules}{id}` — 52 caractères à largeur fixe, opaque
/// pour le client, zéro dépendance (décision contrôleur vague 2 : hex SANS
/// séparateur plutôt que base64 — le décodage splitte à 16+36). Les
/// microsecondes (i64) évitent toute perte de précision à la
/// re-sérialisation : un curseur RFC3339 string risquerait d'inclure deux
/// fois la ligne frontière (spec vague 2 §3.1).
fn keyset_encode_cursor(created_at: chrono::DateTime<Utc>, id: &str) -> String {
    format!("{:016x}{}", created_at.timestamp_micros(), id)
}

/// Décode STRICTEMENT un curseur keyset : exactement 52 caractères (16+36),
/// les 16 premiers hex → i64 (microsecondes epoch), la suite = id — tout
/// écart (longueur, hex illisible, frontière multioctet — slicing via
/// `get`, jamais de panic sur un curseur hostile) → `Err(())` → 422 côté
/// handler. Le curseur est falsifiable mais inoffensif : lecture seule,
/// habilitations réappliquées server-side à chaque page (fail-closed
/// inchangé).
fn keyset_decode_cursor(raw: &str) -> Result<(i64, String), ()> {
    if raw.len() != 52 {
        return Err(());
    }
    let (hex_micros, id) = match (raw.get(..16), raw.get(16..)) {
        (Some(hex), Some(id)) => (hex, id),
        _ => return Err(()),
    };
    let micros = i64::from_str_radix(hex_micros, 16).map_err(|_| ())?;
    Ok((micros, id.to_string()))
}

/// Fenêtrage keyset PUR de la liste (vague 2, Task 6 — spec §3.2) :
/// `WHERE (d.created_at, d.id) < (cursor)` + `ORDER BY created_at DESC,
/// id DESC LIMIT page_size + 1`, servi par l'index partiel
/// `idx_documents_keyset` (migration 005) — ni OFFSET (coût O(n) à page
/// profonde) ni COUNT (le total disparaît avec son bug : count avalé →
/// `total=0` silencieux). Tuple STRICT + tiebreaker `id` : ni trou ni
/// recouvrement même à `created_at` identique, et insensibilité aux
/// insertions concurrentes (la fenêtre avance sur le curseur, pas sur un
/// rang). `has_more` = n+1 lignes reçues ; `next_cursor` est construit sur
/// la page_size-IÈME ligne de la fenêtre (jamais la n+1-ième — décision
/// contrôleur). Les filtres sont construits par
/// [`build_documents_filters`] (Task 5, partagés avec le repli `/search`)
/// ; `domains` = habilitations du porteur du token : `None`
/// (admin/service) → aucun filtrage, `Some([])` → page vide SANS requête
/// (fail-closed, miroir [`list_documents_sql`]). Retourne
/// `(items, next_cursor, has_more)`.
async fn list_documents_keyset(
    pool: &sqlx::PgPool,
    filters: &ListFilters,
    cursor: Option<&str>,
    page_size: i64,
    domains: Option<&Vec<String>>,
) -> Result<(Vec<Value>, Option<String>, bool), Response> {
    if let Some(list) = domains {
        if list.is_empty() {
            return Ok((Vec::new(), None, false));
        }
    }
    let mut next_param = 1usize;
    let (filter, binds) = build_documents_filters(filters, domains, &mut next_param)?;
    // LIMIT page_size + 1 : la n+1-ième ligne ne sert qu'au has_more.
    let rows = match cursor {
        Some(raw) => {
            let (micros, id) = keyset_decode_cursor(raw).map_err(|_| invalid_cursor())?;
            // Un i64 de micros déborde rarement (dates plausibles) mais un
            // curseur forgé peut porter n'importe quoi → 422, pas de panic.
            let created_at =
                chrono::DateTime::from_timestamp_micros(micros).ok_or_else(invalid_cursor)?;
            let ts_i = next_binding(&mut next_param);
            let id_i = next_binding(&mut next_param);
            let limit_i = next_binding(&mut next_param);
            let rows_sql = format!(
                "{SELECT_DOCUMENT} WHERE {filter} \
                 AND (d.created_at, d.id) < (${ts_i}::timestamptz, ${id_i}::text) \
                 ORDER BY d.created_at DESC, d.id DESC LIMIT ${limit_i}"
            );
            bind_filters(sqlx::query_as::<_, DocumentRow>(&rows_sql), &binds)
                .bind(created_at)
                .bind(&id)
                .bind(page_size + 1)
                .fetch_all(pool)
                .await
        }
        None => {
            // Première page : pas de clause tuple, tri identique (les plus
            // récents d'abord — comportement visible inchangé).
            let limit_i = next_binding(&mut next_param);
            let rows_sql = format!(
                "{SELECT_DOCUMENT} WHERE {filter} \
                 ORDER BY d.created_at DESC, d.id DESC LIMIT ${limit_i}"
            );
            bind_filters(sqlx::query_as::<_, DocumentRow>(&rows_sql), &binds)
                .bind(page_size + 1)
                .fetch_all(pool)
                .await
        }
    };
    let rows = rows.map_err(|err| db_error("Liste documents", err))?;
    let has_more = rows.len() as i64 > page_size;
    let items: Vec<Value> = rows
        .iter()
        .take(page_size as usize)
        .map(document_item_json)
        .collect();
    let next_cursor = has_more.then(|| {
        // Pivot = page_size-IÈME ligne (rows[page_size - 1]) — JAMAIS la
        // ligne n+1, qui n'entre pas dans la page rendue.
        let pivot = &rows[page_size as usize - 1];
        keyset_encode_cursor(pivot.created_at, &pivot.id)
    });
    Ok((items, next_cursor, has_more))
}

async fn list_documents(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListQuery>,
    guard: RoleGuard,
) -> Response {
    // Défauts/caps inchangés (défaut 20, cap 100 silencieux — contrat du
    // plan). Le param legacy `page` n'existe plus dans [`ListQuery`] : un
    // ancien client qui l'envoie reçoit une première page keyset normale
    // (ruling vague 2 : pas de 422 dédié, le déserialiseur ignore
    // l'inconnu — breaking doux).
    let page_size = query
        .page_size
        .filter(|s| *s >= 1)
        .unwrap_or(PAGE_SIZE_DEFAULT)
        .min(PAGE_SIZE_CAP);
    let filters = ListFilters::from_query(&query);
    // Cloisonnement fail-closed (Task 3 v2) : habilitations en base, bypass
    // admin/service — `Some([])` → page vide sans requête.
    let domains = allowed_domains(&state.pool, guard.payload(), &state.cfg.app_slug).await;
    match list_documents_keyset(
        &state.pool,
        &filters,
        // `cursor` vide = absent (première page) : Some("") échouerait sinon
        // au décodage en 422 — un client qui envoie `?cursor=` attend la page 1.
        query.cursor.as_deref().filter(|c| !c.is_empty()),
        page_size,
        domains.as_ref(),
    )
    .await
    {
        Ok((items, next_cursor, has_more)) => Json(json!({
            "items": items,
            "next_cursor": next_cursor,
            "has_more": has_more,
        }))
        .into_response(),
        Err(response) => response,
    }
}

// ---------------------------------------------------------------------------
// GET /api/documents/stats — compteur SQL (tableau de bord)
// ---------------------------------------------------------------------------

/// Compteur de documents (retour utilisateur 28/11/2026 : la carte
/// « Documents actifs » du dashboard lisait `data?.total` sur la liste —
/// champ DISPARU du contrat keyset pur (vague 2, spec §3.2), donc
/// `?? 0` en permanence). La liste ne doit PAS re-embarquer un total
/// (coût COUNT à chaque page + régression « count avalé » historique) :
/// le compteur vit sur une route dédiée, en un `SELECT count(*)` qui
/// partage les filtres de la liste via [`build_documents_filters`] —
/// `?status=actif` (dashboard), et tous les autres filtres de
/// [`ListQuery`] disponibles (type_id, domain, ext_kind…) pour les
/// futurs compteurs. Cloisonnement identique à la liste : habilitations
/// `domains`, `Some([])` → 0 SANS requête (fail-closed).
async fn documents_stats(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListQuery>,
    guard: RoleGuard,
) -> Response {
    let filters = ListFilters::from_query(&query);
    let domains = allowed_domains(&state.pool, guard.payload(), &state.cfg.app_slug).await;
    if let Some(list) = domains.as_ref() {
        if list.is_empty() {
            return Json(json!({ "total": 0 })).into_response();
        }
    }
    let mut next_param = 1usize;
    let (filter, binds) = match build_documents_filters(&filters, domains.as_ref(), &mut next_param)
    {
        Ok(built) => built,
        Err(response) => return response,
    };
    // Même WHERE que la liste (LEFT JOIN document_types requis par la
    // clause domaine ; FK 1:1 → aucune multiplication de lignes).
    let count_sql = format!(
        "SELECT count(*) FROM documents d \
         LEFT JOIN document_types t ON t.id = d.type_id WHERE {filter}"
    );
    match bind_filters(sqlx::query_as::<_, (i64,)>(&count_sql), &binds)
        .fetch_one(&state.pool)
        .await
    {
        Ok((total,)) => Json(json!({ "total": total })).into_response(),
        Err(err) => db_error("Statistiques documents", err),
    }
}

// ---------------------------------------------------------------------------
// GET /api/documents/ai-progress — ticker temps réel global (user)
// ---------------------------------------------------------------------------

/// Filtre optionnel du ticker (IA en direct, design 2026-12-01-ia-live-badge)
/// : `?ids=a,b,c` = documents surveillés par le front. Absent → `active: []`.
#[derive(Debug, Default, Deserialize)]
pub struct ProgressQuery {
    ids: Option<String>,
}

/// Bornes du filtre `ids` : au-delà, les ids supplémentaires sont ignorés
/// (le set surveillé reste celui des dépôts d'une session — jamais une
/// requête arbitrairement longue).
const PROGRESS_IDS_MAX: usize = 500;

/// Ticker « IA en direct » global (design 2026-12-01-ai-ticker) : scalaires
/// minuscules que le front compare (`useAiProgress`) pour
/// invalider ses queries — TOUTE écriture sur les documents (pipeline IA,
/// édition humaine, autre utilisateur) fait bouger la signature, sans
/// jamais recharger la page. Aucune donnée document dans la réponse :
/// garde G2 (metadata jamais dans les réponses compactes) intact.
/// Cadence adaptative côté front : 1 s tant qu'un job est en vol, 3 s au
/// repos (pause onglet masqué — TanStack).
///
/// Signal positif de FIN (design 2026-12-01-ia-live-badge) : avec
/// `?ids=…`, `active` = ids surveillés ayant un job IA en vol. Le front
/// n'affiche le badge d'étape QUE sur un id actif — il tombe au tick qui
/// suit la fin du job, même quand l'IA n'a rien écrit (timeout doc-ia,
/// rien à suggérer, IA désactivée, extraction ignorée). Sans ce signal,
/// le badge restait jusqu'au garde-fou de 5 min.
///
/// Anti-collision µs (minor #4, 2026-12-01) : deux écritures DISTINCTES
/// commitées dans la même microseconde produiraient le même MAX(updated_at)
/// → signature inchangée → changement raté jusqu'à la prochaine écriture.
/// `*_at_max` = COUNT des lignes PARTAGEANT le timestamp max : deux
/// écritures distinctes même-µs → +1 au compte → signature différente.
/// (Seul cas résiduel : la MÊME ligne réécrite deux fois dans la même µs
/// = une seule écriture logique.) Comptes indexés (014/015) : coût O(1).
async fn ai_progress(
    State(state): State<Arc<AppState>>,
    guard: RoleGuard,
    Query(query): Query<ProgressQuery>,
) -> Response {
    let _ = guard.payload(); // auth portée par route_layer — aucun scope métier ici
                             // Ids malformés/inconnus : matchent simplement aucune ligne (jamais de 400).
    let ids: Vec<String> = query
        .ids
        .as_deref()
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .take(PROGRESS_IDS_MAX)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    // Requête séparée (toujours un tableau, même vide) ; DISTINCT : un
    // document peut porter deux jobs IA en vol (relance manuelle double).
    // `sync` (push Meili) EXCLU : une panne Meili avec retry/backoff ne doit
    // pas maintenir le badge d'étape après la fin du travail IA.
    let active: Vec<String> = if ids.is_empty() {
        Vec::new()
    } else {
        match sqlx::query_scalar(
            "SELECT DISTINCT document_id FROM jobs \
             WHERE state IN ('pending','running') \
               AND job_type IN ('extract','classify','meta') \
               AND document_id = ANY($1)",
        )
        .bind(&ids)
        .fetch_all(&state.pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => return db_error("Ticker ai-progress (ids)", err),
        }
    };
    // Design 2026-12-14-meta-fail-visibility + 2026-12-17-ged-ia-depot-phase1 :
    // ids surveillés dont le DERNIER event IA est `meta_failed`
    // (enrichissement échoué) OU `classify_failed` (classification échouée :
    // doc-ia indisponible / status error / timeout) — les indicateurs
    // « Détection IA indisponible » (liste + panneau) s'appuient dessus ; un
    // event plus récent (relance réussie, action humaine) fait sortir l'id
    // naturellement. `sync` ne concerne pas ai_events : aucune valeur ici
    // hors échecs IA.
    let ai_failed: Vec<String> = if ids.is_empty() {
        Vec::new()
    } else {
        match sqlx::query_scalar(
            "SELECT document_id FROM ( \
               SELECT DISTINCT ON (document_id) document_id, event \
               FROM ai_events WHERE document_id = ANY($1) \
               ORDER BY document_id, created_at DESC, id DESC \
             ) latest WHERE event IN ('meta_failed','classify_failed')",
        )
        .bind(&ids)
        .fetch_all(&state.pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => return db_error("Ticker ai-progress (ai_failed)", err),
        }
    };
    match sqlx::query_as::<
        _,
        (
            i64,
            Option<chrono::DateTime<Utc>>,
            i64,
            Option<chrono::DateTime<Utc>>,
            i64,
        ),
    >(
        "SELECT \
           (SELECT COUNT(*) FROM jobs WHERE state IN ('pending','running')), \
           (SELECT MAX(updated_at) FROM jobs), \
           (SELECT COUNT(*) FROM jobs WHERE updated_at = (SELECT MAX(updated_at) FROM jobs)), \
           (SELECT MAX(updated_at) FROM documents), \
           (SELECT COUNT(*) FROM documents WHERE updated_at = (SELECT MAX(updated_at) FROM documents))",
    )
    .fetch_one(&state.pool)
    .await
    {
        Ok((in_flight, last_job_change, jobs_at_max, last_doc_change, docs_at_max)) => {
            Json(json!({
                "in_flight": in_flight,
                "last_job_change": last_job_change,
                "jobs_at_max": jobs_at_max,
                "last_doc_change": last_doc_change,
                "docs_at_max": docs_at_max,
                "active": active,
                "ai_failed": ai_failed,
            }))
            .into_response()
        }
        Err(err) => db_error("Ticker ai-progress", err),
    }
}

// ---------------------------------------------------------------------------
// GET /api/documents/{id}/download — stream fichier (user)
// ---------------------------------------------------------------------------

async fn download_document(
    State(state): State<Arc<AppState>>,
    Path(doc_id): Path<String>,
    guard: RoleGuard,
) -> Response {
    let found = sqlx::query_as::<_, DocumentRow>(&format!(
        "{SELECT_DOCUMENT} WHERE d.id = $1 AND d.deleted_at IS NULL"
    ))
    .bind(&doc_id)
    .fetch_optional(&state.pool)
    .await;
    let row = match found {
        Ok(Some(row)) => row,
        Ok(None) => return document_not_found(),
        Err(err) => return db_error("Lecture document", err),
    };

    // Cloisonnement (Task 3 v2, décision contrôleur : GET direct hors
    // domaine → 403, pas 404) — l'id absent reste 404 au-dessus.
    if let Err(response) = ensure_document_allowed(
        &state.pool,
        guard.payload(),
        &state.cfg.app_slug,
        row.type_id.as_deref(),
    )
    .await
    {
        return response;
    }

    // Résolution sous UPLOADS_DIR (stored_path = chemin relatif, généré
    // serveur) ; fichier absent du volume → 404 (jamais 500, contrat Task 7).
    let full = StdPath::new(&state.cfg.uploads_dir).join(&row.stored_path);
    let file = match tokio::fs::File::open(&full).await {
        Ok(file) => file,
        Err(err) => {
            error!("⚠️ Fichier introuvable sur le volume ({full:?}) : {err}");
            return document_not_found();
        }
    };

    let mime = row
        .mime_type
        .clone()
        .unwrap_or_else(|| "application/octet-stream".to_string());
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, mime.parse().expect("mime header"));
    // filename original, échappé pour Content-Disposition ; si non-ASCII,
    // repli sur le nom stocké (nettoyé, ASCII).
    let mut disposition_name = row.filename.replace(['"', '\\'], "_");
    if !disposition_name.is_ascii() {
        disposition_name = storage::sanitize_filename(&row.filename);
    }
    headers.insert(
        CONTENT_DISPOSITION,
        format!("attachment; filename=\"{disposition_name}\"")
            .parse()
            .expect("disposition header"),
    );

    // Stream (spec §8 : pas de lecture complète en mémoire).
    let stream = ReaderStream::new(file);
    let mut response = Body::from_stream(stream).into_response();
    *response.headers_mut() = headers;
    response
}

fn document_not_found() -> Response {
    detail_response(StatusCode::NOT_FOUND, "Document introuvable".to_string())
}

// ---------------------------------------------------------------------------
// PUT /api/documents/{id} — métadonnées + re-validation cohérence (manager)
// ---------------------------------------------------------------------------

/// Champs optionnels PUT : absent = inchangé, null = remis à NULL,
/// valeur = remplacement (shape `{titre?, date_debut?, date_fin?, notes?,
/// type_id?}` du plan, étendue v2 Task 4 : `status?` (4 états),
/// `retention_until?` (DATE future libre, manager), `metadata?` (revalidé)).
/// Task 7 : le champ legacy de fiche interne n'est plus accepté — le
/// rattachement identité d'un document se GÈRE par upload/versioning
/// (ext_*), pas par PUT.
#[derive(Debug, Default, Deserialize)]
struct DocumentUpdate {
    #[serde(default, deserialize_with = "dual_option")]
    titre: Option<Option<String>>,
    #[serde(default, deserialize_with = "dual_option")]
    date_debut: Option<Option<String>>,
    #[serde(default, deserialize_with = "dual_option")]
    date_fin: Option<Option<String>>,
    #[serde(default, deserialize_with = "dual_option")]
    notes: Option<Option<String>>,
    #[serde(default, deserialize_with = "dual_option")]
    type_id: Option<Option<String>>,
    /// Rattachement identité (Task 2, design 2026-11-29-ged-corrections-ia-
    /// liste) : `dual_option` PAIRE — absents = inchangés, les deux `null` =
    /// détachement (document général, CHECK 003 tout-ou-rien), les deux
    /// fournis = rattachement/changement (résolution SERVEUR fail-closed,
    /// snapshot rafraîchi ; le client ne transmet jamais ext_nom/ext_prenom).
    /// Un seul des deux → 422 « ensemble ». La cohérence type/kind est
    /// re-validée sur le kind EFFECTIF après changement.
    #[serde(default, deserialize_with = "dual_option")]
    ext_kind: Option<Option<String>>,
    #[serde(default, deserialize_with = "dual_option")]
    ext_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "dual_option")]
    status: Option<Option<String>>,
    #[serde(default, deserialize_with = "dual_option")]
    retention_until: Option<Option<String>>,
    #[serde(default, deserialize_with = "dual_option_json")]
    metadata: Option<Option<Value>>,
}

/// absent → None (inchangé) ; null → Some(None) ; valeur → Some(Some(v)).
fn dual_option<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

/// Variante JSON pour `metadata` (Task 4) : absent → None (inchangé) ;
/// null → Some(None) (remise à NULL) ; valeur JSON → Some(Some(v)).
fn dual_option_json<'de, D>(deserializer: D) -> Result<Option<Option<Value>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<Value>::deserialize(deserializer).map(Some)
}

/// Planifie la réindexation Meili d'un document (miroir [`reindex_document`])
/// : `search_status='pending'` + job extract enqueue — les deux écritures
/// dans UNE transaction sqlx (G9 : pas de fenêtre « pending sans job »,
/// le worker ré-extrait puis enchaîne le sync Meilisearch).
async fn enqueue_search_reindex(pool: &sqlx::PgPool, doc_id: &str) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE documents SET search_status = 'pending', updated_at = NOW() \
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(doc_id)
    .execute(&mut *tx)
    .await?;
    let job_id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'extract')")
        .bind(&job_id)
        .bind(doc_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

async fn update_document(
    State(state): State<Arc<AppState>>,
    Extension(ged): Extension<Arc<GedSettings>>,
    Path(doc_id): Path<String>,
    guard: RoleGuard,
    Json(input): Json<DocumentUpdate>,
) -> Response {
    // Gate dynamique (seuil documents_edit, défaut manager — design
    // 2026-12-02-fiche-personne, Task 1) : 403 byte-exact hub-client AVANT
    // la lecture ligne (miroir de l'ordre middleware historique).
    if let Err(response) = thresholds::check_threshold(
        &state.pool,
        &state.cfg.app_slug,
        guard.payload(),
        thresholds::TH_EDIT,
    )
    .await
    {
        return response;
    }
    let row = match sqlx::query_as::<_, DocumentRow>(&format!(
        "{SELECT_DOCUMENT} WHERE d.id = $1 AND d.deleted_at IS NULL"
    ))
    .bind(&doc_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return document_not_found(),
        Err(err) => return db_error("Lecture document", err),
    };

    // Cloisonnement (Task 3 v2) : document hors habilitations → 403
    // (fail-closed, miroir download), avant toute écriture.
    if let Err(response) = ensure_document_allowed(
        &state.pool,
        guard.payload(),
        &state.cfg.app_slug,
        row.type_id.as_deref(),
    )
    .await
    {
        return response;
    }

    // ---- dates fournies : parse AVANT toute écriture (422 « Date invalide »).
    let new_date_debut = match &input.date_debut {
        Some(Some(raw)) => match parse_date("date_debut", raw) {
            Ok(date) => Some(Some(date)),
            Err(response) => return response,
        },
        Some(None) => Some(None),
        None => None,
    };
    let new_date_fin = match &input.date_fin {
        Some(Some(raw)) => match parse_date("date_fin", raw) {
            Ok(date) => Some(Some(date)),
            Err(response) => return response,
        },
        Some(None) => Some(None),
        None => None,
    };

    // ---- status (v2 Task 4) : 4 états → 422 sinon (miroir PATCH).
    if let Some(Some(status)) = &input.status {
        if !DOCUMENT_STATUSES.contains(&status.as_str()) {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"detail": [{
                    "type": "enum",
                    "loc": ["body", "status"],
                    "msg": "Input should be 'brouillon', 'en_attente_signature', 'actif' or 'archive'",
                    "input": status,
                    "ctx": {"expected": "'brouillon', 'en_attente_signature', 'actif' or 'archive'"},
                }]})),
            )
                .into_response();
        }
    }

    // ---- retention_until (v2 Task 4) : DATE future libre (manager) —
    //         parse 422 miroir v1, passé → 422 « doit être une date
    //         future » ; null → prolongation retirée.
    let new_retention_until = match &input.retention_until {
        Some(Some(raw)) => match parse_date("retention_until", raw) {
            Ok(date) if date > Utc::now().date_naive() => Some(Some(date)),
            Ok(_) => {
                return detail_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "retention_until doit être une date future".to_string(),
                )
            }
            Err(response) => return response,
        },
        Some(None) => Some(None),
        None => None,
    };

    // ---- metadata (v2 Task 4) : REVALIDÉE au PUT (objet, profondeur, clés,
    //         taille — miroir upload) ; null → remise à NULL.
    let new_metadata = match &input.metadata {
        Some(Some(value)) => {
            let serialized = match serde_json::to_string(value) {
                Ok(text) => text,
                Err(err) => {
                    return detail_response(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        format!("Metadata invalide : sérialisation impossible ({err})"),
                    )
                }
            };
            match validate_metadata(&serialized, ged.ged_metadata_max_bytes) {
                Ok(valid) => Some(Some(valid)),
                Err(message) => return detail_response(StatusCode::UNPROCESSABLE_ENTITY, message),
            }
        }
        Some(None) => Some(None),
        None => None,
    };

    // ---- titre fourni non vide (422 pydantic loc ["body","titre"]).
    if let Some(Some(titre)) = &input.titre {
        if titre.is_empty() {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"detail": [{
                    "type": "string_too_short",
                    "loc": ["body", "titre"],
                    "msg": "String should have at least 1 character",
                    "input": "",
                    "ctx": {"min_length": 1},
                }]})),
            )
                .into_response();
        }
    }

    // ---- IDENTITÉ (Task 2, design 2026-11-29) : PAIRE EFFECTIVE ext_* —
    //         dual_option PAIRE : absents = inchangés, les deux `null` =
    //         détachement (document général), les deux fournis = rattachement
    //         / changement (résolution SERVEUR fail-closed, snapshot frais
    //         via `resolve_identity_or_422`, miroir upload). Un seul des
    //         deux fournis → 422 « ensemble ». Le CHECK 003 tout-ou-rien est
    //         respecté par l'écriture groupée des 5 colonnes ext_*.
    let new_ext: Option<Option<ResolvedIdentity>> = match (&input.ext_kind, &input.ext_id) {
        (None, None) => None,
        (Some(None), Some(None)) => Some(None),
        (Some(Some(ext_kind)), Some(Some(ext_id))) => Some(Some(
            match resolve_identity_or_422(&state, ext_kind, ext_id).await {
                Ok(identity) => identity,
                Err(response) => return response,
            },
        )),
        _ => {
            return detail_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "ext_kind et ext_id doivent être fournis ensemble".to_string(),
            );
        }
    };
    // Kind EFFECTIF après changement d'identité (cohérence type/kind, miroir
    // check upload : général → types « both » uniquement) — consommé par la
    // validation de type ci-dessous ET par la cohérence résiduelle.
    let effective_kind: Option<String> = match &new_ext {
        Some(Some(identity)) => Some(identity.ext_kind.clone()),
        Some(None) => None,
        None => row.ext_kind.clone(),
    };

    // ---- PAIRE EFFECTIVE (type) : design 2026-11-29 — `type_id` nullable :
    //         `Some(Some(id))` = change (re-validé ci-dessous),
    //         `Some(None)` = EFFACE le type (document sans type, visible par
    //         tous), absent = inchangé (Review Focus 4). Task 7 : le kind de
    //         la cohérence vient UNIQUEMENT de l'identité externe PORTÉE PAR
    //         LE DOCUMENT (`ext_kind`) — un doc rattaché à une identité
    //         client garde la sémantique « fiches client » au changement de
    //         type (général sans identité → None, type « both » requis).
    let new_type_id: Option<String> = match &input.type_id {
        Some(v) => v.clone(),
        None => row.type_id.clone(),
    };
    // Validation UNIQUEMENT sur changement EXPLICITE de type (`Some(Some)`)
    // : effacer (`Some(None)`) ou ne rien changer n'a pas de type visé à
    // re-valider. Le code du NOUVEAU type est capturé pour l'event IA
    // `corrected` (dashboard : le type_code tracé est celui du NOUVEAU).
    let mut new_type_code: Option<String> = None;
    if let Some(Some(id)) = &input.type_id {
        let (type_code, applies_to, new_type_domain) =
            match sqlx::query_as::<_, (String, String, String)>(
                "SELECT code, applies_to, domain FROM document_types WHERE id = $1",
            )
            .bind(id)
            .fetch_optional(&state.pool)
            .await
            {
                Ok(Some(row)) => {
                    new_type_code = Some(row.0.clone());
                    row
                }
                Ok(None) => {
                    return detail_response(StatusCode::NOT_FOUND, "Type introuvable".to_string())
                }
                Err(err) => return db_error("Édition lecture type", err),
            };
        // Task 2 : le kind de la cohérence est celui EFFECTIF après
        // changement d'identité (plus `row.ext_kind`).
        if let Err(response) = check_coherence(&applies_to, &type_code, effective_kind.as_deref()) {
            return response;
        }

        // Cloisonnement (Task 3 v2) : le type CIBLE doit être habilité
        // (miroir upload, après check_coherence) — déplacement hors
        // domaine → 403.
        let domains = allowed_domains(&state.pool, guard.payload(), &state.cfg.app_slug).await;
        if !type_allowed(domains.as_ref(), &new_type_domain) {
            return detail_response(StatusCode::FORBIDDEN, "Domaine non habilité".to_string());
        }
    }

    // ---- COHÉRENCE RÉSIDUELLE (Task 2) : identité changée SANS type fourni
    //      → le type EXISTANT doit rester cohérent avec le NOUVEAU kind.
    //      422 explicite (pas de mutation silencieuse de l'un par l'autre) :
    //      le flux nominal du design envoie identité + type DANS LE MÊME PUT
    //      (le select de l'éditeur se refiltre en direct sur le nouveau kind).
    if new_ext.is_some() && input.type_id.is_none() {
        if let Some(type_id) = &new_type_id {
            match sqlx::query_as::<_, (String, String)>(
                "SELECT applies_to, code FROM document_types WHERE id = $1",
            )
            .bind(type_id)
            .fetch_optional(&state.pool)
            .await
            {
                Ok(Some((applies_to, code))) => {
                    if check_coherence(&applies_to, &code, effective_kind.as_deref()).is_err() {
                        return detail_response(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            "Type incohérent avec la nouvelle identité — changez aussi le type"
                                .to_string(),
                        );
                    }
                }
                Ok(None) => {
                    return detail_response(StatusCode::NOT_FOUND, "Type introuvable".to_string())
                }
                Err(err) => return db_error("Édition lecture type", err),
            }
        }
        // Type NULL + identité fournie : rien à revalider (sans type, pas de
        // contrainte applies_to — un doc rattaché peut rester « sans type »).
    }

    // ---- UPDATE ciblé (seuls les champs fournis changent).
    let titre = input.titre.clone().flatten().unwrap_or(row.titre.clone());
    let notes = match &input.notes {
        Some(v) => v.clone(),
        None => row.notes.clone(),
    };
    let date_debut = new_date_debut.unwrap_or(row.date_debut);
    let date_fin = new_date_fin.unwrap_or(row.date_fin);
    let status = input.status.clone().flatten().unwrap_or(row.status.clone());
    let retention_until = new_retention_until.unwrap_or(row.retention_until);
    // Flag IA meta (Task 3, design 2026-11-29) : titre/dates PRÉSENTS =
    // voulus (dual_option — le front ne renvoie que les champs réellement
    // modifiés, dirty-tracking miroir retention_until) → flag tombé ;
    // metadata présent ET ≠ stockée → flag tombé (le front renvoie
    // TOUJOURS metadata : sans la comparaison JSONB, toute sauvegarde —
    // notes seules incluses — ferait tomber le flag) ; sinon inchangé
    // (miroir `ai_suggested`).
    let metadata_changed = new_metadata.is_some()
        && match &new_metadata {
            Some(value) => *value != row.metadata,
            None => false,
        };
    let metadata = new_metadata.unwrap_or(row.metadata.clone());
    let ai_meta_suggested = if input.titre.is_some()
        || input.date_debut.is_some()
        || input.date_fin.is_some()
        || metadata_changed
    {
        false
    } else {
        row.ai_meta_suggested
    };
    // Flag IA v1 : TOUTE modification humaine du type (changement ou
    // vidage — `input.type_id` présent) fait tomber `ai_suggested` ;
    // absent = inchangé (miroir `dual_option` du type lui-même).
    let ai_suggested = if input.type_id.is_some() {
        false
    } else {
        row.ai_suggested
    };
    // Éviction ciblée `ai_meta_keys` (migration 010, design 2026-11-30) :
    // une édition humaine retire EXACTEMENT les clés qu'elle modifie
    // (dual_option : champ ABSENT = inchangé = aucune clé touchée ; valeur
    // identique renvoyée = rien retiré non plus). Metadata : toute clé
    // dont la valeur diffère ou disparaît — une clé AJOUTÉE par l'humain
    // ne retire rien (elle n'était pas IA).
    let titre_changed = matches!(&input.titre, Some(Some(t)) if *t != row.titre);
    let date_debut_changed = input.date_debut.is_some() && date_debut != row.date_debut;
    let date_fin_changed = input.date_fin.is_some() && date_fin != row.date_fin;
    let mut ai_keys = row.ai_meta_keys.clone();
    if let Some(arr) = ai_keys.as_array_mut() {
        if titre_changed {
            arr.retain(|k| k.as_str() != Some("titre"));
        }
        if date_debut_changed {
            arr.retain(|k| k.as_str() != Some("date_debut"));
        }
        if date_fin_changed {
            arr.retain(|k| k.as_str() != Some("date_fin"));
        }
        if metadata_changed {
            // Vidage (metadata → NULL, le dialogue envoie null quand toutes
            // les paires sont supprimées) : TOUTES les anciennes clés sont
            // éviquées — sinon la réaddition humaine d'une clé ressortait
            // avec un badge IA faux persistant (revue finale Important 2).
            let old = row.metadata.as_ref().and_then(Value::as_object);
            let new = metadata.as_ref().and_then(Value::as_object);
            let diff: Vec<String> = match (old, new) {
                (Some(old), Some(new)) => old
                    .keys()
                    .chain(new.keys())
                    .filter(|k| old.get(*k) != new.get(*k))
                    .cloned()
                    .collect(),
                (Some(old), None) => old.keys().cloned().collect(),
                _ => Vec::new(),
            };
            if !diff.is_empty() {
                arr.retain(|k| {
                    k.as_str()
                        .map(|s| !diff.contains(&s.to_string()))
                        .unwrap_or(true)
                });
            }
        }
    }
    // ext_* (Task 2) : les 5 colonnes écrites ENSEMBLE (CHECK 003 tout-ou-
    // rien) — détachement = 5×NULL ; absent = valeurs du document inchangées.
    let (new_ext_source, new_ext_kind_col, new_ext_id_col, new_ext_nom_col, new_ext_prenom_col) =
        match &new_ext {
            Some(Some(identity)) => (
                Some(ResolvedIdentity::EXT_SOURCE.to_string()),
                Some(identity.ext_kind.clone()),
                Some(identity.ext_id.clone()),
                Some(identity.ext_nom.clone()),
                identity.ext_prenom.clone(),
            ),
            Some(None) => (None, None, None, None, None),
            None => (
                row.ext_source.clone(),
                row.ext_kind.clone(),
                row.ext_id.clone(),
                row.ext_nom.clone(),
                row.ext_prenom.clone(),
            ),
        };
    let updated = sqlx::query(
        "UPDATE documents SET titre = $2, date_debut = $3, date_fin = $4, notes = $5, \
         type_id = $6, status = $7, retention_until = $8, metadata = $9, \
         ai_suggested = $10, ext_source = $11, ext_kind = $12, ext_id = $13, \
         ext_nom = $14, ext_prenom = $15, ai_meta_suggested = $16, \
         ai_meta_keys = $17, updated_at = NOW() \
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(&doc_id)
    .bind(&titre)
    .bind(date_debut)
    .bind(date_fin)
    .bind(&notes)
    .bind(&new_type_id)
    .bind(&status)
    .bind(retention_until)
    .bind(&metadata)
    .bind(ai_suggested)
    .bind(&new_ext_source)
    .bind(&new_ext_kind_col)
    .bind(&new_ext_id_col)
    .bind(&new_ext_nom_col)
    .bind(&new_ext_prenom_col)
    .bind(ai_meta_suggested)
    .bind(&ai_keys)
    .execute(&state.pool)
    .await;
    if let Err(err) = updated {
        return db_error("Mise à jour document", err);
    }

    // Purge de la suggestion identity (Task 4, design 2026-12-02 §5.2 —
    // Review Focus 4) : tout rattachement qui POSE une identité (`Some(Some)
    // — ext_id NULL→Some OU changement) rend la suggestion obsolète, la
    // carte ne doit plus proposer un choix déjà tranché. Un détachement
    // (`Some(None)`) ne purge PAS : le document redevient rattachable, la
    // suggestion y retrouve son usage. Best-effort : un échec est loggé et
    // le rattachement RÉUSSIT quand même (le rattachement reste la source de
    // vérité ; la ligne est en CASCADE sur le document).
    if matches!(&new_ext, Some(Some(_))) {
        if let Err(err) =
            sqlx::query("DELETE FROM ai_suggestions WHERE document_id = $1 AND kind = 'identity'")
                .bind(&doc_id)
                .execute(&state.pool)
                .await
        {
            warn!("⚠️ Purge suggestion identity ({doc_id}) : {err}");
        }
    }

    // Events IA (design 2026-11-29-ged-ia-dashboard) : tracé UNIQUEMENT si
    // le doc portait une suggestion active ET que le PUT touche le type
    // (dual_option : absent = inchangé = aucun event). accepted = même type
    // que suggéré (code ANCIEN) ; corrected = autre type (code NOUVEAU) ;
    // cleared = vidage (code ANCIEN). Best-effort (record_event logge).
    if input.type_id.is_some() && row.ai_suggested {
        let (event, code): (&str, Option<String>) = if new_type_id == row.type_id {
            ("accepted", row.type_code.clone())
        } else {
            match &new_type_id {
                Some(_) => ("corrected", new_type_code.clone()),
                None => ("cleared", row.type_code.clone()),
            }
        };
        crate::ai::record_event(&state.pool, &doc_id, event, code.as_deref()).await;
    }

    // Design 2026-12-14-meta-fail-visibility (fix review Important) : une
    // écriture humaine des métadonnées efface l'état « relance échouée »
    // (dernier event = manual_edit ≠ meta_failed → l'id sort du bandeau du
    // panneau) même sans changement de type — c'est le remède naturel d'un
    // échec meta. Best-effort.
    if input.metadata.is_some() {
        crate::ai::record_event(&state.pool, &doc_id, "manual_edit", None).await;
    }

    // Hook rétention (Task 5, ruling contrôleur étendu) : recalcule si une
    // date effective change OU si le type change (la source
    // `retention_years` du document est alors différente — sans recalcul la
    // valeur resterait STALE sur l'ancienne durée). Un PUT titre/notes/
    // metadata/status/retention_until seul n'écrase JAMAIS la prolongation
    // manuelle.
    if date_debut != row.date_debut || date_fin != row.date_fin || new_type_id != row.type_id {
        if let Err(err) = recompute_for_document(&state.pool, &doc_id).await {
            error!("❌ Recalcul rétention après PUT ({doc_id}) : {err}");
        }
    }

    // Réindexation Meili (review finale + Task 2) : un changement de type —
    // modification OU vidage (`Some(None)`) — désynchronise la recherche :
    // le `type_code`/`domain` indexés dans Meili restent STALE (doc vidé
    // invisible du filtre `sans_type=true` en mode recherche, déplacement
    // rh↔medicosocial non cloisonné côté recherche). IDEM pour un changement
    // d'identité (`ext_id`/`ext_kind` sont indexés dans Meili — sans réindex,
    // le filtre par personne et les hits de recherche restent STALE). Miroir
    // exact de [`reindex_document`] : search_status='pending' + job extract.
    // Un PUT sans type ni identité ne déclenche RIEN. Best-effort, miroir du
    // hook rétention ci-dessus (un doc resté stale sans job est rattrapé par
    // le backfill au boot).
    if new_type_id != row.type_id || new_ext.is_some() {
        if let Err(err) = enqueue_search_reindex(&state.pool, &doc_id).await {
            error!("❌ Enqueue réindexation après PUT ({doc_id}) : {err}");
        }
    }

    // Hook sync Meili (revue builder Q1, design 2026-11-30) : une édition
    // humaine de titre/dates/metadata doit être VUE par la recherche (job
    // `sync` seul — pas de réextraction, le texte n'a pas changé ; miroir
    // de l'enfilement post-écriture de `ai.rs`). Sans lui, « ACME corrigé
    // à la main » restait introuvable jusqu'au prochain reindex.
    if titre_changed || date_debut_changed || date_fin_changed || metadata_changed {
        let sync_job_id = uuid::Uuid::new_v4().to_string();
        if let Err(err) =
            sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')")
                .bind(&sync_job_id)
                .bind(&doc_id)
                .execute(&state.pool)
                .await
        {
            error!("❌ Enqueue sync après PUT ({doc_id}) : {err}");
        }
    }

    // 200 = DocumentItem à jour (relecture JOIN).
    match sqlx::query_as::<_, DocumentRow>(&format!("{SELECT_DOCUMENT} WHERE d.id = $1"))
        .bind(&doc_id)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(Some(row)) => Json(document_item_json(&row)).into_response(),
        Ok(None) => document_not_found(),
        Err(err) => db_error("Relecture document", err),
    }
}

// ---------------------------------------------------------------------------
// PATCH /api/documents/{id}/status — actif ↔ archive (manager)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct StatusInput {
    status: String,
}

async fn patch_status(
    State(state): State<Arc<AppState>>,
    Path(doc_id): Path<String>,
    guard: RoleGuard,
    Json(input): Json<StatusInput>,
) -> Response {
    // Gate dynamique (seuil documents_edit, défaut manager — ruling 02/12 :
    // « marquer actif/archivé = édition de document ») AVANT la validation
    // body, miroir de l'ordre middleware historique.
    if let Err(response) = thresholds::check_threshold(
        &state.pool,
        &state.cfg.app_slug,
        guard.payload(),
        thresholds::TH_EDIT,
    )
    .await
    {
        return response;
    }
    // Validation body (enum, v2 Task 4 : 4 états) → 422 shape pydantic
    // loc ["body","status"] — miroir v1.
    if !DOCUMENT_STATUSES.contains(&input.status.as_str()) {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"detail": [{
                "type": "enum",
                "loc": ["body", "status"],
                "msg": "Input should be 'brouillon', 'en_attente_signature', 'actif' or 'archive'",
                "input": input.status,
                "ctx": {"expected": "'brouillon', 'en_attente_signature', 'actif' or 'archive'"},
            }]})),
        )
            .into_response();
    }

    // Cloisonnement (Task 3 v2) : ligne lue d'abord (404 absent, 403 hors
    // habilitations) puis UPDATE ciblé — miroir download/PUT.
    let row = match sqlx::query_as::<_, DocumentRow>(&format!(
        "{SELECT_DOCUMENT} WHERE d.id = $1 AND d.deleted_at IS NULL"
    ))
    .bind(&doc_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return document_not_found(),
        Err(err) => return db_error("Lecture document", err),
    };
    if let Err(response) = ensure_document_allowed(
        &state.pool,
        guard.payload(),
        &state.cfg.app_slug,
        row.type_id.as_deref(),
    )
    .await
    {
        return response;
    }

    let updated = sqlx::query(
        "UPDATE documents SET status = $2, updated_at = NOW() \
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(&doc_id)
    .bind(&input.status)
    .execute(&state.pool)
    .await;
    match updated {
        Ok(result) if result.rows_affected() == 1 => {}
        Ok(_) => return document_not_found(),
        Err(err) => return db_error("Changement statut", err),
    }

    match sqlx::query_as::<_, DocumentRow>(&format!("{SELECT_DOCUMENT} WHERE d.id = $1"))
        .bind(&doc_id)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(Some(row)) => Json(document_item_json(&row)).into_response(),
        Ok(None) => document_not_found(),
        Err(err) => db_error("Relecture document", err),
    }
}

// ---------------------------------------------------------------------------
// DELETE /api/documents/{id} — soft delete, fichier conservé (manager)
// ---------------------------------------------------------------------------

async fn delete_document(
    State(state): State<Arc<AppState>>,
    Extension(ged): Extension<Arc<GedSettings>>,
    Path(doc_id): Path<String>,
    guard: RoleGuard,
) -> Response {
    // Cloisonnement (Task 3 v2) : ligne lue d'abord (404 absent, 403 hors
    // habilitations) avant le soft delete.
    let row = match sqlx::query_as::<_, DocumentRow>(&format!(
        "{SELECT_DOCUMENT} WHERE d.id = $1 AND d.deleted_at IS NULL"
    ))
    .bind(&doc_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return document_not_found(),
        Err(err) => return db_error("Lecture document", err),
    };
    if let Err(response) = ensure_document_allowed(
        &state.pool,
        guard.payload(),
        &state.cfg.app_slug,
        row.type_id.as_deref(),
    )
    .await
    {
        return response;
    }

    let done = sqlx::query(
        "UPDATE documents SET deleted_at = NOW(), updated_at = NOW() \
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(&doc_id)
    .execute(&state.pool)
    .await;
    match done {
        Ok(result) if result.rows_affected() == 1 => {
            // Retrait de l'index Meilisearch best-effort (Task 7, ruling 7 :
            // cohérent avec la purge du sweep) — l'échec est loggé, JAMAIS
            // bloquant (le rebuild admin — WIPE de l'index puis re-push,
            // review finale I2 — réconcilie au pire les entrées orphelines).
            let client = MeiliClient::from_settings(&ged);
            if let Err(err) = client.delete_doc(&doc_id).await {
                warn!("⚠️ Retrait Meili ({doc_id}) impossible : {err}");
            }
            Json(json!({ "message": "Document supprimé" })).into_response()
        }
        Ok(_) => document_not_found(),
        Err(err) => db_error("Suppression document", err),
    }
}

// ---------------------------------------------------------------------------
// GET /api/documents/search — recherche Meilisearch à facettes (Task 7,
// layer USER) : filtre domaine INJECTÉ SERVEUR, repli SQL dégradé
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct SearchQuery {
    q: Option<String>,
    type_code: Option<String>,
    domain: Option<String>,
    status: Option<String>,
    /// Filtre identité externe (Task 5) : id amont exact / kind.
    ext_id: Option<String>,
    ext_kind: Option<String>,
    /// Filtre « sans type » (design 2026-11-29) : `true` → uniquement les
    /// documents sans type (`type_code` null dans l'index).
    sans_type: Option<String>,
    page: Option<i64>,
    page_size: Option<i64>,
}

/// Facettes canoniques de la recherche (spec v2 §5).
const SEARCH_FACETS: [&str; 3] = ["type_code", "domain", "status"];

/// Échappe une valeur de filtre Meilisearch (chaîne JSON) — une valeur
/// entrante contenant des guillemets ne peut pas casser la syntaxe du
/// filtre (miroir du confinement SQL `$n` paramétré).
fn meili_quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

/// Porte l'extrait cropé balisé de [`attach_snippet`] sur un hit : si
/// l'objet porte `_formatted.text_content` en string, insère `snippet` avec
/// cette valeur et retire `_formatted` — G2 : `_formatted` (et
/// `text_content` intégral) ne fuient JAMAIS dans les items.
///
/// spike 27/11 : mapping direct validé contre Meili v1.13.3, _formatted
/// suit même sans retrieve.
fn attach_snippet(hit: &mut Value) {
    let Some(obj) = hit.as_object_mut() else {
        return;
    };
    let snippet = obj
        .get("_formatted")
        .and_then(|formatted| formatted.get("text_content"))
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(snippet) = snippet {
        obj.insert("snippet".to_string(), Value::String(snippet));
    }
    obj.remove("_formatted");
}

async fn search_documents(
    State(state): State<Arc<AppState>>,
    Extension(ged): Extension<Arc<GedSettings>>,
    Query(query): Query<SearchQuery>,
    guard: RoleGuard,
) -> Response {
    // Mêmes défauts/caps que la liste v1 (page 1, page_size 20, cap 100
    // silencieux).
    let page = query.page.filter(|p| *p >= 1).unwrap_or(1);
    let page_size = query
        .page_size
        .filter(|s| *s >= 1)
        .unwrap_or(PAGE_SIZE_DEFAULT)
        .min(PAGE_SIZE_CAP);

    // Cloisonnement fail-closed (Task 3) : habilitations → filtre domaine
    // INJECTÉ SERVEUR (jamais pris dans la query, clause miroir SQL avec
    // les types « both » toujours visibles) ; `Some([])` → réponse vide
    // DIRECTE, sans appel Meili (ruling 5, cohérence fail-closed B).
    let domains = allowed_domains(&state.pool, guard.payload(), &state.cfg.app_slug).await;
    if let Some(list) = &domains {
        if list.is_empty() {
            return Json(json!({
                "items": [], "total": 0, "page": page, "page_size": page_size,
                "facets": {}, "degraded": false,
            }))
            .into_response();
        }
    }

    // Filtre Meilisearch : habilitations d'abord, puis filtres user
    // (valeurs échappées — jamais interpolées telles quelles).
    let mut clauses: Vec<String> = Vec::new();
    if let Some(list) = &domains {
        let quoted: Vec<String> = list.iter().map(|d| meili_quote(d)).collect();
        // Miroir de la clause SQL canonique (domain.rs) : les types « both »
        // restent visibles à tout utilisateur HABILITÉ, et un document SANS
        // type (`domain` null dans l'index — design 2026-11-29) est visible
        // par tous. Sans ces OR, les documents de types both (contrat/
        // avenant/justificatif — seedés) et les documents sans type
        // seraient invisibles en recherche pour tout user habilité.
        clauses.push(format!(
            "(domain IN [{}] OR domain = {} OR domain IS NULL)",
            quoted.join(", "),
            meili_quote("both")
        ));
    }
    if query.sans_type.as_deref() == Some("true") {
        // Design 2026-11-29 : « sans type » = `type_code` null dans l'index
        // (miroir du filtre SQL `type_id IS NULL`).
        clauses.push("type_code IS NULL".to_string());
    }
    if let Some(value) = query.type_code.as_deref().filter(|v| !v.is_empty()) {
        clauses.push(format!("type_code = {}", meili_quote(value)));
    }
    if let Some(value) = query.domain.as_deref().filter(|v| !v.is_empty()) {
        clauses.push(format!("domain = {}", meili_quote(value)));
    }
    if let Some(value) = query.status.as_deref().filter(|v| !v.is_empty()) {
        clauses.push(format!("status = {}", meili_quote(value)));
    }
    if let Some(value) = query.ext_id.as_deref().filter(|v| !v.is_empty()) {
        clauses.push(format!("ext_id = {}", meili_quote(value)));
    }
    if let Some(value) = query.ext_kind.as_deref().filter(|v| !v.is_empty()) {
        // Task 5 : le filtre cible l'attribut indexé `ext_kind` (identité
        // externe) — l'ancien attribut `kind` n'existe plus.
        clauses.push(format!("ext_kind = {}", meili_quote(value)));
    }
    // G2 : attributesToRetrieve — les hits n'embarquent JAMAIS
    // text_content (jusqu'à 2 Mo/doc × 20 hits pour un front qui ne
    // l'affiche pas) ; le texte reste en base (source de vérité) et sert
    // au MATCHING Meili sans être rapatrié.
    const SEARCH_ATTRIBUTES_TO_RETRIEVE: [&str; 14] = [
        "id",
        "titre",
        "filename",
        "ext_id",
        "person_name",
        "ext_kind",
        "type_code",
        "type_libelle",
        "domain",
        "status",
        "date_debut",
        "date_fin",
        "retention_until",
        "created_at",
    ];
    let mut body = json!({
        "q": query.q.as_deref().unwrap_or_default(),
        "facets": SEARCH_FACETS,
        "attributesToRetrieve": SEARCH_ATTRIBUTES_TO_RETRIEVE,
        // Snippets (viewer PDF) : Meili balise les occurrences et cropé
        // l'extrait (~30 mots) sur text_content — renvoyé via `_formatted`
        // même sans retrieve (spike 27/11), mappé en `snippet` par
        // [`attach_snippet`].
        "attributesToHighlight": ["text_content"],
        "attributesToCrop": ["text_content:30"],
        "highlightPreTag": "<mark>",
        "highlightPostTag": "</mark>",
        "page": page,
        "hitsPerPage": page_size,
    });
    if !clauses.is_empty() {
        body["filter"] = json!(clauses.join(" AND "));
    }

    let client = MeiliClient::from_settings(&ged);
    match client.search(body).await {
        Ok(result) => {
            // Mapping canonique du contrat : items = hits, total =
            // totalHits, facets = facetDistribution, degraded = false.
            let mut items = result.get("hits").cloned().unwrap_or_else(|| json!([]));
            if let Some(hits) = items.as_array_mut() {
                for hit in hits {
                    attach_snippet(hit);
                }
            }
            let total = result
                .get("totalHits")
                .and_then(Value::as_i64)
                .or_else(|| result.get("estimatedTotalHits").and_then(Value::as_i64))
                .unwrap_or(0);
            let facets = result
                .get("facetDistribution")
                .cloned()
                .unwrap_or_else(|| json!({}));
            Json(json!({
                "items": items, "total": total, "page": page, "page_size": page_size,
                "facets": facets, "degraded": false,
            }))
            .into_response()
        }
        Err(err) => {
            // Panne/timeout Meili → repli [`list_documents_sql`] (q en `q`
            // param v1, type_code résolu en type_id, domaine appliqué) +
            // `degraded: true` — JAMAIS de 500 (Review Focus 2).
            warn!("⚠️ Recherche Meili indisponible — repli SQL dégradé : {err}");
            let type_id = match query.type_code.as_deref().filter(|c| !c.is_empty()) {
                Some(code) => {
                    sqlx::query_as::<_, (String,)>("SELECT id FROM document_types WHERE code = $1")
                        .bind(code)
                        .fetch_optional(&state.pool)
                        .await
                        .ok()
                        .flatten()
                        .map(|(id,)| id)
                }
                None => None,
            };
            let params = ListParams {
                filters: ListFilters {
                    ext_id: query.ext_id.clone(),
                    type_id,
                    status: query.status.clone(),
                    q: query.q.clone(),
                    meta: None,
                    // G3 : le repli dégradé applique les MÊMES filtres que la
                    // liste v1 (domain intersecté à l'habilitation, kind de
                    // l'identité externe) — validation enum 422 incluse.
                    domain: query.domain.clone(),
                    ext_kind: query.ext_kind.clone(),
                    // Design 2026-11-29 : parité « sans type » avec la liste
                    // (clause `type_id IS NULL` via build_documents_filters).
                    sans_type: query.sans_type.clone(),
                },
                page,
                page_size,
            };
            match list_documents_sql(&state.pool, &params, domains.as_ref()).await {
                Ok((items, total)) => Json(json!({
                    "items": items, "total": total, "page": page, "page_size": page_size,
                    "facets": {}, "degraded": true,
                }))
                .into_response(),
                Err(response) => response,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// GET /api/documents/{id} — détail + aperçu text_content (Task 7, ruling 6 :
// gap spec §10 — la v1 n'a AUCUNE route détail)
// ---------------------------------------------------------------------------

/// Longueur de l'aperçu `text_content` (ruling 6 : 10 000 CARACTÈRES — le
/// texte complet reste en base ET dans Meilisearch).
const TEXT_PREVIEW_CHARS: usize = 10_000;

async fn document_detail(
    State(state): State<Arc<AppState>>,
    Path(doc_id): Path<String>,
    guard: RoleGuard,
) -> Response {
    let found = sqlx::query_as::<_, DocumentRow>(&format!(
        "{SELECT_DOCUMENT} WHERE d.id = $1 AND d.deleted_at IS NULL"
    ))
    .bind(&doc_id)
    .fetch_optional(&state.pool)
    .await;
    let row = match found {
        Ok(Some(row)) => row,
        Ok(None) => return document_not_found(),
        Err(err) => return db_error("Lecture document", err),
    };
    // Cloisonnement (Task 3, miroir download) : hors domaine → 403.
    if let Err(response) = ensure_document_allowed(
        &state.pool,
        guard.payload(),
        &state.cfg.app_slug,
        row.type_id.as_deref(),
    )
    .await
    {
        return response;
    }

    let mut item = document_item_json(&row);
    // Aperçu tronqué à 10 000 caractères (`chars().take` — frontière de
    // caractère sûre, jamais de panic multioctet) ; le texte COMPLET reste
    // en base (source de vérité, spec v2 §7). Un échec DB de la lecture
    // d'aperçu ne dégrade PAS la réponse 200 du détail — mais il est
    // LOGGÉ (G7) : le `ok()` silencieux masquait une panne SQL réelle.
    let preview: Option<String> = match sqlx::query_as::<_, (Option<String>,)>(
        "SELECT text_content FROM documents WHERE id = $1",
    )
    .bind(&doc_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some((text,))) => text.map(|text| text.chars().take(TEXT_PREVIEW_CHARS).collect()),
        Ok(None) => None,
        Err(err) => {
            warn!("⚠️ Aperçu text_content ({doc_id}) illisible : {err}");
            None
        }
    };
    item["text_content"] = json!(preview);
    Json(item).into_response()
}

// ---------------------------------------------------------------------------
// Suggestions IA d'un document (Task 4, design 2026-12-02-ged-identites-
// locales §5.2) — GET (user, consultation) / DELETE {kind} (manager,
// « ignorer ») : la carte UI identité lit `ai_suggestions`, aucune route ne
// le faisait (builder check). RGPD : `result` ne contient que des identités
// détectées (nom/prénom), jamais de contenu du document — contrat d'écriture
// des jobs IA (migration 012 + 017).
// ---------------------------------------------------------------------------

/// Kinds de suggestion (CHECK `ai_suggestions_kind_check`, migration 017).
const SUGGESTION_KINDS: [&str; 3] = ["classify", "meta", "identity"];

/// GET /api/documents/{id}/suggestions — TOUTES les suggestions du document
/// (tous kinds confondus), `created_at DESC` (la plus récente d'abord — un
/// document n'a normalement qu'une suggestion identity, l'écrasement étant
/// fait par store_suggestion). Shape `[{kind, result, createdAt(RFC3339)}]`
/// (tableau nu, camelCase épinglé). Miroir `document_detail` : 404
/// absent/soft-deleted puis 403 hors habilitations.
async fn document_suggestions(
    State(state): State<Arc<AppState>>,
    Path(doc_id): Path<String>,
    guard: RoleGuard,
) -> Response {
    let found = sqlx::query_as::<_, (Option<String>,)>(
        "SELECT type_id FROM documents WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(&doc_id)
    .fetch_optional(&state.pool)
    .await;
    let type_id = match found {
        Ok(Some((type_id,))) => type_id,
        Ok(None) => return document_not_found(),
        Err(err) => return db_error("Lecture document (suggestions)", err),
    };
    // Cloisonnement (miroir document_detail : GET direct hors domaine → 403).
    if let Err(response) = ensure_document_allowed(
        &state.pool,
        guard.payload(),
        &state.cfg.app_slug,
        type_id.as_deref(),
    )
    .await
    {
        return response;
    }

    let rows = sqlx::query_as::<_, (String, Value, chrono::DateTime<Utc>)>(
        "SELECT kind, result, created_at FROM ai_suggestions \
         WHERE document_id = $1 ORDER BY created_at DESC",
    )
    .bind(&doc_id)
    .fetch_all(&state.pool)
    .await;
    match rows {
        Ok(rows) => Json(json!(rows
            .iter()
            .map(|(kind, result, created_at)| json!({
                "kind": kind,
                "result": result,
                "createdAt": created_at.to_rfc3339(),
            }))
            .collect::<Vec<_>>()))
        .into_response(),
        Err(err) => db_error("Lecture suggestions", err),
    }
}

/// DELETE /api/documents/{id}/suggestions/{kind} — « Ignorer » une
/// suggestion : supprime la ligne `ai_suggestions` (document, kind). kind
/// hors enum → 422 (validation AVANT tout accès DB, miroir patch_status) ;
/// document inconnu → 404 ; aucune suggestion de ce kind → 404. 204 sans
/// corps.
async fn delete_document_suggestion(
    State(state): State<Arc<AppState>>,
    Path((doc_id, kind)): Path<(String, String)>,
    guard: RoleGuard,
) -> Response {
    if !SUGGESTION_KINDS.contains(&kind.as_str()) {
        return detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Kind invalide : classify, meta ou identity attendu".to_string(),
        );
    }
    // Miroir download/PUT/PATCH : ligne lue d'abord (404 absent, 403 hors
    // habilitations) avant toute écriture.
    let found = sqlx::query_as::<_, (Option<String>,)>(
        "SELECT type_id FROM documents WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(&doc_id)
    .fetch_optional(&state.pool)
    .await;
    let type_id = match found {
        Ok(Some((type_id,))) => type_id,
        Ok(None) => return document_not_found(),
        Err(err) => return db_error("Lecture document (suggestion)", err),
    };
    if let Err(response) = ensure_document_allowed(
        &state.pool,
        guard.payload(),
        &state.cfg.app_slug,
        type_id.as_deref(),
    )
    .await
    {
        return response;
    }

    let deleted = sqlx::query("DELETE FROM ai_suggestions WHERE document_id = $1 AND kind = $2")
        .bind(&doc_id)
        .bind(&kind)
        .execute(&state.pool)
        .await;
    match deleted {
        // `> 0` (pas `== 1`) : ai_suggestions n'a PAS de
        // UNIQUE(document_id, kind) (PK = id seulement) — si deux lignes
        // existent (théorique), les deux sont supprimées et le contrat reste
        // honnête : 204 dès qu'au moins une ligne a disparu, 404 sinon.
        Ok(result) if result.rows_affected() > 0 => StatusCode::NO_CONTENT.into_response(),
        Ok(_) => detail_response(StatusCode::NOT_FOUND, "Suggestion introuvable".to_string()),
        Err(err) => db_error("Suppression suggestion", err),
    }
}

// ---------------------------------------------------------------------------
// GET /api/documents/{id}/versions — chaîne de versioning (Task 8 v2,
// layer USER) : remontée au root (WITH RECURSIVE ascendant, cap 100) puis
// descendants, filtrés par habilitations, réponse `{items: [DocumentItem…
// par created_at ASC], root_id}` (spec §8)
// ---------------------------------------------------------------------------

async fn document_versions(
    State(state): State<Arc<AppState>>,
    Path(doc_id): Path<String>,
    guard: RoleGuard,
) -> Response {
    // Document visé : 404 absent/soft-deleted (miroir download), 403 hors
    // habilitations (garde ensure_document_allowed, décision contrôleur :
    // GET direct hors domaine → 403).
    let found = sqlx::query_as::<_, DocumentRow>(&format!(
        "{SELECT_DOCUMENT} WHERE d.id = $1 AND d.deleted_at IS NULL"
    ))
    .bind(&doc_id)
    .fetch_optional(&state.pool)
    .await;
    let row = match found {
        Ok(Some(row)) => row,
        Ok(None) => return document_not_found(),
        Err(err) => return db_error("Lecture document", err),
    };
    if let Err(response) = ensure_document_allowed(
        &state.pool,
        guard.payload(),
        &state.cfg.app_slug,
        row.type_id.as_deref(),
    )
    .await
    {
        return response;
    }

    // Cloisonnement fail-closed (Task 3 v2) : Some([]) → chaîne vide SANS
    // requête (la garde ci-dessus aurait déjà répondu 403 — ceinture).
    let domains = allowed_domains(&state.pool, guard.payload(), &state.cfg.app_slug).await;
    if let Some(list) = &domains {
        if list.is_empty() {
            return Json(json!({ "items": [], "root_id": Value::Null })).into_response();
        }
    }

    // 1. Remontée au ROOT (WITH RECURSIVE ascendant, plafonnée à
    //    VERSION_CHAIN_CAP — spec §8 : une base altérée ne peut JAMAIS
    //    provoquer de boucle infinie ; le root est le maillon le plus
    //    profond de la remontée). Les maillons soft-deleted restent
    //    traversés (la chaîne ne se casse pas — leur visibilité est traitée
    //    au filtre final).
    let root = sqlx::query_as::<_, (String,)>(
        "WITH RECURSIVE chain AS (\
             SELECT id, parent_document_id, 1 AS depth \
             FROM documents WHERE id = $1 \
             UNION ALL \
             SELECT d.id, d.parent_document_id, c.depth + 1 \
             FROM documents d JOIN chain c ON d.id = c.parent_document_id \
             WHERE c.depth < $2) \
         SELECT id FROM chain ORDER BY depth DESC LIMIT 1",
    )
    .bind(&doc_id)
    .bind(VERSION_CHAIN_CAP)
    .fetch_optional(&state.pool)
    .await;
    let root_id = match root {
        // G11 : fetch_optional → 404 propre si la remontée ne renvoie
        // rien (branche défensive — le document visé existe déjà, la
        // chaîne devrait toujours le contenir).
        Ok(Some((id,))) => id,
        Ok(None) => return document_not_found(),
        Err(err) => return db_error("Remontée versions", err),
    };

    // 2. Descendants du root (WITH RECURSIVE descendant, même cap
    //    défensif) + documents ACTIFS filtrés par habilitations (clause
    //    canonique : types `both` toujours visibles), tri created_at ASC.
    let mut sql = format!(
        "WITH RECURSIVE tree AS (\
             SELECT id, 1 AS depth FROM documents WHERE id = $1 \
             UNION ALL \
             SELECT d2.id, t.depth + 1 FROM documents d2 \
             JOIN tree t ON d2.parent_document_id = t.id WHERE t.depth < $2) \
         {SELECT_DOCUMENT} \
         WHERE d.deleted_at IS NULL AND d.id IN (SELECT id FROM tree)"
    );
    if domains.is_some() {
        // Design 2026-11-29 : un document SANS type est visible par tous
        // (`OR d.type_id IS NULL`, équivalent « both »).
        sql.push_str(
            " AND (t.domain = 'both' OR t.domain = ANY($3::text[]) \
                      OR d.type_id IS NULL)",
        );
    }
    sql.push_str(" ORDER BY d.created_at ASC, d.id ASC");
    let mut query = sqlx::query_as::<_, DocumentRow>(&sql)
        .bind(&root_id)
        .bind(VERSION_CHAIN_CAP);
    if let Some(list) = &domains {
        query = query.bind(list);
    }
    match query.fetch_all(&state.pool).await {
        Ok(rows) => {
            // G11 : root_id VISIBLE-ONLY — l'id du root n'est renvoyé QUE
            // s'il figure parmi les items visibles (filtrés domaine).
            // Sinon `null` : un user habilité rh remontant depuis un
            // maillon visible n'apprend JAMAIS l'uuid du root hors
            // domaine (anti-fuite ; la chaîne reste exploitable par ses
            // seuls maillons visibles).
            let root_visible = rows.iter().any(|row| row.id == root_id);
            Json(json!({
                "items": rows.iter().map(document_item_json).collect::<Vec<_>>(),
                "root_id": if root_visible { Value::from(root_id) } else { Value::Null },
            }))
            .into_response()
        }
        Err(err) => db_error("Chaîne de versions", err),
    }
}

// ---------------------------------------------------------------------------
// POST /api/documents/{id}/reindex — réextraction planifiée (manager)
// ---------------------------------------------------------------------------

async fn reindex_document(
    State(state): State<Arc<AppState>>,
    Path(doc_id): Path<String>,
    guard: RoleGuard,
) -> Response {
    // Cloisonnement (miroir PUT/PATCH) : ligne lue d'abord (404 absent,
    // 403 hors habilitations) avant toute écriture.
    let found = sqlx::query_as::<_, DocumentRow>(&format!(
        "{SELECT_DOCUMENT} WHERE d.id = $1 AND d.deleted_at IS NULL"
    ))
    .bind(&doc_id)
    .fetch_optional(&state.pool)
    .await;
    let row = match found {
        Ok(Some(row)) => row,
        Ok(None) => return document_not_found(),
        Err(err) => return db_error("Lecture document", err),
    };
    if let Err(response) = ensure_document_allowed(
        &state.pool,
        guard.payload(),
        &state.cfg.app_slug,
        row.type_id.as_deref(),
    )
    .await
    {
        return response;
    }

    // search_status='pending' + INSERT jobs(extract) — le worker
    // ré-extraira puis enchaînera le sync Meilisearch. Les deux écritures
    // passent dans UNE transaction sqlx (G9) : plus de fenêtre
    // « pending sans job » si l'INSERT échouait entre-temps (le document
    // serait resté pending, jamais rattrapé par le worker — le backfill ne
    // prend que les documents SANS job pending/running).
    let mut tx = match state.pool.begin().await {
        Ok(tx) => tx,
        Err(err) => return db_error("Transaction réindexation", err),
    };
    let updated = sqlx::query(
        "UPDATE documents SET search_status = 'pending', updated_at = NOW() \
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(&doc_id)
    .execute(&mut *tx)
    .await;
    match updated {
        Ok(result) if result.rows_affected() == 1 => {}
        Ok(_) => return document_not_found(),
        Err(err) => return db_error("Réindexation document", err),
    }
    let job_id = uuid::Uuid::new_v4().to_string();
    if let Err(err) =
        sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'extract')")
            .bind(&job_id)
            .bind(&doc_id)
            .execute(&mut *tx)
            .await
    {
        return db_error("Enqueue réindexation", err);
    }
    if let Err(err) = tx.commit().await {
        return db_error("Validation réindexation", err);
    }
    Json(json!({ "message": "Réindexation planifiée" })).into_response()
}

// ---------------------------------------------------------------------------
// POST /api/documents/{id}/analyze — détection IA à la demande (manager,
// design bouton « Détecter par l'IA » des actions). Miroir reindex :
// cloisonnement identique, enqueue de job en base, le worker fait le travail.
// ---------------------------------------------------------------------------

async fn analyze_document(
    State(state): State<Arc<AppState>>,
    Extension(ged): Extension<Arc<GedSettings>>,
    Path(doc_id): Path<String>,
    guard: RoleGuard,
) -> Response {
    // Cloisonnement (miroir reindex/PUT/PATCH) : ligne lue d'abord (404
    // absent, 403 hors habilitations) avant toute écriture.
    let found = sqlx::query_as::<_, DocumentRow>(&format!(
        "{SELECT_DOCUMENT} WHERE d.id = $1 AND d.deleted_at IS NULL"
    ))
    .bind(&doc_id)
    .fetch_optional(&state.pool)
    .await;
    let row = match found {
        Ok(Some(row)) => row,
        Ok(None) => return document_not_found(),
        Err(err) => return db_error("Lecture document", err),
    };
    if let Err(response) = ensure_document_allowed(
        &state.pool,
        guard.payload(),
        &state.cfg.app_slug,
        row.type_id.as_deref(),
    )
    .await
    {
        return response;
    }

    // Job `identity` (Task 2, design 2026-12-02) : enfilé AVANT le garde
    // service IA — la détection locale ne dépend pas de doc-ia (le corpus
    // existant est couvert par la ré-analyse manuelle). Uniquement knob
    // actif + document PAS déjà rattaché (le job se re-protège lui-même :
    // ext_id posé → Skipped, jamais d'écrasement d'un choix humain). Écriture
    // contrôlée (miroir enqueue ci-dessous) : une panne DB remonte 500.
    // On MÉMORISE l'enfilement : le 409 du garde IA l'annonce (follow-ups
    // reviews 02/12 — « aucun document analysé » serait faux quand le
    // rattachement local part).
    let identity_enqueued = ged.ged_identity_match && row.ext_id.is_none();
    if identity_enqueued {
        let identity_job_id = uuid::Uuid::new_v4().to_string();
        let enqueued =
            sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'identity')")
                .bind(&identity_job_id)
                .bind(&doc_id)
                .execute(&state.pool)
                .await;
        if let Err(err) = enqueued {
            return db_error("Enqueue détection identité", err);
        }
    }

    // Garde service IA : désactivé (settings) ou doc-ia absent de la
    // découverte M2M → 409 immédiat. Résolution LOCALE en cache (aucun
    // réseau lent ici — miroir ai_status) : l'utilisateur sait AVANT
    // d'attendre un job qui n'enrichirait jamais (le worker est best-effort,
    // aucun signal d'échec IA ne remonte au front). Wording ajusté si un job
    // identity a été enfilé (follow-ups reviews 02/12) : le rattachement
    // local EST parti — « aucun document analysé » serait mensonger.
    if !ged.ged_ai_enabled {
        return ai_unavailable(if identity_enqueued {
            "Service IA désactivé — rattachement local planifié si applicable"
        } else {
            "Service IA désactivé — aucun document analysé"
        });
    }
    if docia::resolve_docia(&state).await.is_err() {
        return ai_unavailable("Service IA indisponible — aucun document analysé");
    }

    // Mode par ÉTAT du document (choix utilisateur 30/11) : SANS type →
    // `classify` (classification, méta + sync en cascade côté worker) ;
    // DÉJÀ typé → `meta` SEULEMENT — jamais de re-classification, les types
    // posés par un humain restent inviolables (garde v1 : classify_document
    // refuse tout document typé).
    let mode = if row.type_id.is_none() {
        "classify"
    } else {
        "meta"
    };
    let job_id = uuid::Uuid::new_v4().to_string();
    let inserted = sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, $3)")
        .bind(&job_id)
        .bind(&doc_id)
        .bind(mode)
        .execute(&state.pool)
        .await;
    match inserted {
        Ok(_) => {}
        Err(err) => return db_error("Enqueue analyse IA", err),
    }
    let message = if mode == "classify" {
        "Détection IA planifiée"
    } else {
        "Analyse des métadonnées IA planifiée"
    };
    Json(json!({ "message": message, "mode": mode })).into_response()
}

/// 409 du garde service IA — JAMAIS 500 : une IA down/désactivée n'est pas
/// une erreur serveur (miroir ai_status qui répond `up:false` sans 5xx).
fn ai_unavailable(message: &'static str) -> Response {
    (StatusCode::CONFLICT, Json(json!({ "message": message }))).into_response()
}

// ---------------------------------------------------------------------------
// Admin — rebuild complet de l'index (Task 7) + journal des purges RGPD
// (Task 6), ADMIN en route_layer (byte-exact hub-client)
// ---------------------------------------------------------------------------

/// Routeur admin recherche/purge-log — fusionné dans [`super::ged_router`].
pub fn documents_admin_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/admin/search/reindex", post(admin_reindex))
        .route("/api/admin/purge-log", get(admin_purge_log))
        .route_layer(Extension(require_role(RoleLevel::ADMIN)))
        .with_state(state)
}

/// Taille d'un lot du rebuild (spec v2 §7 : SELECT par lots de 500).
const REINDEX_BATCH: i64 = 500;

/// Rebuild complet : settings réappliqués (facettes/filtres connus de
/// Meili), WIPE de l'index (review finale I2, spec v2 §7 : « vide l'index
/// puis re-push » — les entrées obsolètes, p.ex. soft-deletées pendant une
/// panne Meili dont le DELETE n'a jamais été délivré, sont éliminées ; le
/// push seul ne ferait qu'UPSERT les actifs), puis SELECT par lots de 500
/// (row + text_content) → push. Les documents soft-deleted restent HORS
/// index.
async fn admin_reindex(
    State(state): State<Arc<AppState>>,
    Extension(ged): Extension<Arc<GedSettings>>,
    _guard: RoleGuard,
) -> Response {
    let client = MeiliClient::from_settings(&ged);
    if let Err(err) = client.ensure_settings().await {
        error!("❌ Rebuild : settings Meili inapplicables : {err}");
        return detail_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Recherche indisponible".to_string(),
        );
    }

    // WIPE avant le push (I2) : échec → 500 sans push (réindexer sur un
    // index jamais purgé de ses obsolètes ne réconcilierait rien).
    if let Err(err) = client.delete_all().await {
        error!("❌ Rebuild : purge de l'index impossible : {err}");
        return detail_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Réindexation impossible".to_string(),
        );
    }

    let mut reindexed: i64 = 0;
    // Keyset pagination (G10) : curseur (created_at, id) du dernier maillon
    // du lot précédent — ordre ASC stable sous inserts concurrents (un
    // OFFSET sauterait ou dupliquerait des lots quand de nouvelles lignes
    // arrivent devant la fenêtre). Le tiebreaker `id` rend l'ordre total
    // même à created_at égal (bulk seed).
    let mut last_created: Option<chrono::DateTime<Utc>> = None;
    let mut last_id = String::new();
    loop {
        let rows = match sqlx::query_as::<_, DocumentRow>(&format!(
            "{SELECT_DOCUMENT} WHERE d.deleted_at IS NULL \
             AND ($1::timestamptz IS NULL OR (d.created_at, d.id) > ($1, $2)) \
             ORDER BY d.created_at ASC, d.id ASC LIMIT $3"
        ))
        .bind(last_created)
        .bind(&last_id)
        .bind(REINDEX_BATCH)
        .fetch_all(&state.pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => return db_error("Rebuild lecture documents", err),
        };
        if rows.is_empty() {
            break;
        }
        // text_content du lot (2e requête, clé = id) — tronqué à
        // `ged_text_max_bytes` comme le worker (PG reste la source complète).
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        let texts: std::collections::HashMap<String, Option<String>> =
            match sqlx::query_as::<_, (String, Option<String>)>(
                "SELECT id, text_content FROM documents WHERE id = ANY($1)",
            )
            .bind(&ids)
            .fetch_all(&state.pool)
            .await
            {
                Ok(rows) => rows.into_iter().collect(),
                Err(err) => return db_error("Rebuild lecture textes", err),
            };
        let docs: Vec<Value> = rows
            .iter()
            .map(|row| {
                let truncated = texts
                    .get(&row.id)
                    .cloned()
                    .flatten()
                    .map(|text| truncate_text(&text, ged.ged_text_max_bytes).to_string());
                meili_doc_json(row, truncated.as_deref())
            })
            .collect();
        if let Err(err) = client.push(&docs).await {
            error!("❌ Rebuild : push Meili impossible : {err}");
            return detail_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Réindexation impossible".to_string(),
            );
        }
        reindexed += docs.len() as i64;
        // Curseur keyset : dernier maillon du lot VIENT d'être traité — le
        // lot suivant reprend STRICTEMENT après lui (G10).
        if let Some(row) = rows.last() {
            last_created = Some(row.created_at);
            last_id = row.id.clone();
        }
        if (rows.len() as i64) < REINDEX_BATCH {
            break;
        }
    }
    Json(json!({ "message": format!("{reindexed} documents réindexés") })).into_response()
}

/// Ligne du journal des purges RGPD (`purge_log` — la ligne documents a
/// disparu, le journal reste : document_id/titre/filename/sha256/
/// retention_until/purged_at/details). `stored_path` volontairement absent.
/// Task 7 : la colonne legacy de fiche interne n'est plus lue ni écrite (la
/// purge journalise des DOCUMENTS, pas des fiches).
#[derive(Debug, sqlx::FromRow)]
struct PurgeLogRow {
    id: String,
    document_id: Option<String>,
    titre: String,
    filename: String,
    sha256: Option<String>,
    retention_until: Option<NaiveDate>,
    purged_at: chrono::DateTime<Utc>,
    details: Option<Value>,
}

fn purge_log_json(row: &PurgeLogRow) -> Value {
    json!({
        "id": row.id,
        "document_id": row.document_id,
        "titre": row.titre,
        "filename": row.filename,
        "sha256": row.sha256,
        "retention_until": row.retention_until.map(|d| d.to_string()),
        "purged_at": row.purged_at.to_rfc3339(),
        "details": row.details,
    })
}

#[derive(Debug, Deserialize)]
struct PurgeLogQuery {
    page: Option<i64>,
    page_size: Option<i64>,
}

async fn admin_purge_log(
    State(state): State<Arc<AppState>>,
    Query(query): Query<PurgeLogQuery>,
    _guard: RoleGuard,
) -> Response {
    // Défauts/caps miroir des listes v1 (page 1, page_size 20, cap 100).
    let page = query.page.filter(|p| *p >= 1).unwrap_or(1);
    let page_size = query
        .page_size
        .filter(|s| *s >= 1)
        .unwrap_or(PAGE_SIZE_DEFAULT)
        .min(PAGE_SIZE_CAP);
    let offset = (page - 1) * page_size;

    let rows = sqlx::query_as::<_, PurgeLogRow>(
        "SELECT id, document_id, titre, filename, sha256, retention_until, \
         purged_at, details FROM purge_log ORDER BY purged_at DESC, id DESC \
         LIMIT $1 OFFSET $2",
    )
    .bind(page_size)
    .bind(offset)
    .fetch_all(&state.pool)
    .await;
    match rows {
        Ok(rows) => {
            let total = sqlx::query_as::<_, (i64,)>("SELECT count(*) FROM purge_log")
                .fetch_one(&state.pool)
                .await
                .unwrap_or((0,));
            Json(json!({
                "items": rows.iter().map(purge_log_json).collect::<Vec<_>>(),
                "total": total.0,
                "page": page,
                "page_size": page_size,
            }))
            .into_response()
        }
        Err(err) => db_error("Journal des purges", err),
    }
}
