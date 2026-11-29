// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Partage externe via FileTransfert — M2M push + traçabilité (Task 9,
//! plan 2026-11-20-ged-am), spec GED §7 (flux `ged-share`, X-App-Slug).
//!
//! - `POST /api/documents/{id}/share-ft` (manager) : résout le service
//!   `file-transfert` via la découverte Hub (`state.m2m.get_service_by_slug`,
//!   cache + re-découverte forcée si absent — parité
//!   `call_discovered_service`), mint le token M2M (`get_token`), puis push
//!   reqwest multipart champ `file` (contrat FileTransfert) vers
//!   `{api_url}/api/dispatch/m2m/flux/{flux_id}/push` avec headers
//!   `Authorization: Bearer <m2m>`, `X-Slug: file-transfert`,
//!   `X-App-Slug: <slug app config>`, timeout 30 s. 2xx → INSERT
//!   `ft_shares` (status `queued`, transfer_id = champ « transfer_id »
//!   sinon « id » de la réponse) → 201. **Échec réseau/4xx/5xx → 503
//!   « FileTransfert injoignable » et AUCUNE ligne écrite** (Review
//!   Focus 4 : pas de ft_share orpheline, document intact).
//! - `GET /api/ft-shares?document_id=` (user) : historique des envois
//!   (sans filtre : tous, récents d'abord).
//! - `GET /api/ft-shares/{share_id}/refresh` (manager, FIX I-2 spec §7) :
//!   suivi du transfert — GET `{api_url}/api/dispatch/m2m/transfers/
//!   {transfer_id}` (mêmes headers que le push), `status` ∈
//!   {queued, sending, sent, dead} → UPDATE de la ligne → 200
//!   `{share_id, status}` ; FT 4xx/5xx/réseau/contrat inattendu → 503
//!   « FileTransfert injoignable », ligne intacte.
//! - `GET /api/ft/flux` (manager) : proxy JSON `GET {api_url}/api/dispatch/
//!   m2m/flux` (mêmes headers), réponse FT passée telle quelle.
//! - Document absent OU soft-deleted → 404 « Document introuvable » décidé
//!   AVANT tout appel FT (aucun push fantôme) ; fichier absent du volume →
//!   404 (miroir download Task 7).
//! - Le token M2M n'est JAMAIS loggé (convention parc).

use std::path::Path as StdPath;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{header::CONTENT_TYPE, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::{error, warn};

use hub_client::auth::{require_role, RoleGuard, RoleLevel};
use hub_client::state::AppState;

use super::detail_response;
use super::documents::{DocumentRow, SELECT_DOCUMENT};
use super::domain::{allowed_domains, ensure_document_allowed};

/// Slug EXACT du service cible (registre Hub, dépendance spec §7).
const FT_SLUG: &str = "file-transfert";

/// Timeout du push/proxy (contrat du plan Task 9).
const FT_TIMEOUT: Duration = Duration::from_secs(30);

/// Message d'indisponibilité (Review Focus 4 — identique sur discovery,
/// token, réseau et 4xx/5xx : l'UI affiche un seul libellé).
const FT_UNAVAILABLE: &str = "FileTransfert injoignable";

/// Client HTTP partagé (TLS rustls, pas de native-tls — aligné hub-client).
fn ft_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .use_rustls_tls()
            .build()
            .expect("client reqwest (rustls) — configuration statique valide")
    })
}

/// Routeur ft_shares — fusionné dans [`super::ged_router`] : lecture
/// (user) = historique ; push + proxy flux + refresh suivi (manager).
pub fn ft_shares_router(state: Arc<AppState>) -> Router {
    let read = Router::new()
        .route("/api/ft-shares", get(list_ft_shares))
        .route_layer(Extension(require_role(RoleLevel::USER)));
    let write = Router::new()
        .route("/api/documents/{id}/share-ft", post(share_document))
        .route("/api/ft-shares/{share_id}/refresh", get(refresh_ft_share))
        .route("/api/ft/flux", get(list_flux))
        .route_layer(Extension(require_role(RoleLevel::MANAGER)));
    read.merge(write).with_state(state)
}

// ---------------------------------------------------------------------------
// Résolution file-transfert — découverte Hub + token M2M
// ---------------------------------------------------------------------------

/// Résout `(api_url, token_m2m)` du service [`FT_SLUG`] : découverte
/// (cache, re-découverte forcée si absent — parité socle), api_url non
/// vide, mint token. Toute étape en échec → `Err(503 « FileTransfert
/// injoignable »)`. Le token n'est jamais loggé.
async fn resolve_ft(state: &AppState) -> Result<(String, String), Response> {
    let service = match state.m2m.get_service_by_slug(FT_SLUG).await {
        Some(service) => Some(service),
        None => state
            .m2m
            .discover_force()
            .await
            .into_iter()
            .find(|service| service.slug == FT_SLUG),
    };
    let Some(service) = service else {
        warn!("⚠️ Service '{FT_SLUG}' absent de la découverte Hub");
        return Err(ft_unavailable());
    };
    if service.api_url.is_empty() {
        warn!("⚠️ Service '{FT_SLUG}' découvert sans api_url");
        return Err(ft_unavailable());
    }
    let token = state.m2m.get_token().await.map_err(|err| {
        error!("❌ Token M2M indisponible pour '{FT_SLUG}': {err}");
        ft_unavailable()
    })?;
    Ok((service.api_url, token))
}

fn ft_unavailable() -> Response {
    detail_response(StatusCode::SERVICE_UNAVAILABLE, FT_UNAVAILABLE.to_string())
}

fn document_not_found() -> Response {
    detail_response(StatusCode::NOT_FOUND, "Document introuvable".to_string())
}

fn db_error(context: &str, err: sqlx::Error) -> Response {
    error!("❌ {context}: {err}");
    detail_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Opération impossible : {err}"),
    )
}

// ---------------------------------------------------------------------------
// POST /api/documents/{id}/share-ft — push multipart (manager)
// ---------------------------------------------------------------------------

// FIX cross-layer (Task 12, frontend) : le plan Task 9 typait `flux_id: i64`
// mais FileTransfert identifie ses flux par des id UUID EN CHAÎNE (colonnes
// VARCHAR(36) dispatch_flux.id, cf. hubfiletransfert models.rs / FluxResponse)
// — un i64 rejetait tout partage réel (422 serde). Le champ est donc une
// String, réinjectée telle quelle dans l'URL du push.
#[derive(Debug, Deserialize)]
struct ShareFtInput {
    flux_id: String,
    destination_label: String,
}

async fn share_document(
    State(state): State<Arc<AppState>>,
    Path(doc_id): Path<String>,
    guard: RoleGuard,
    Json(input): Json<ShareFtInput>,
) -> Response {
    // ---- 1. Document actif (absent OU deleted → 404) — AVANT tout appel
    //         FT (aucun push fantôme, piné par test Task 9).
    let row = match sqlx::query_as::<_, DocumentRow>(&format!(
        "{SELECT_DOCUMENT} WHERE d.id = $1 AND d.deleted_at IS NULL"
    ))
    .bind(&doc_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return document_not_found(),
        Err(err) => return db_error("Lecture document (partage)", err),
    };

    // ---- 1bis. Cloisonnement (Task 3 v2) : partager un document hors
    //         habilitations → 403 « Domaine non habilité » (fail-closed,
    //         avant la lecture du fichier et tout appel FT). Document SANS
    //         type → visible par tous (garde `None`).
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

    // ---- 2. Octets du fichier (chemin relatif serveur re-résolu sous
    //         UPLOADS_DIR — jamais l'inverse, spec §8). Fichier manquant →
    //         404 (miroir download).
    let full = StdPath::new(&state.cfg.uploads_dir).join(&row.stored_path);
    let bytes = match tokio::fs::read(&full).await {
        Ok(bytes) => bytes,
        Err(err) => {
            error!("⚠️ Fichier introuvable sur le volume ({full:?}) : {err}");
            return document_not_found();
        }
    };

    // ---- 3. file-transfert joignable (découverte + token M2M) — 503 sinon.
    let (api_url, token) = match resolve_ft(&state).await {
        Ok(resolved) => resolved,
        Err(response) => return response,
    };

    // ---- 4. Push multipart champ `file` (contrat FileTransfert) — mime
    //         validé AVANT la construction de la part (les octets y sont
    //         consommés) ; mime DB invalide → octet-stream.
    let url = format!(
        "{}/api/dispatch/m2m/flux/{}/push",
        api_url.trim_end_matches('/'),
        input.flux_id
    );
    let mime = row
        .mime_type
        .clone()
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "application/octet-stream".to_string());
    // Sonde de validité mime (Part jetable, octets vides — mime_str refuse
    // les valeurs non en-tête) ; invalide → octet-stream.
    let mime_valid = reqwest::multipart::Part::bytes(Vec::new())
        .file_name("probe")
        .mime_str(&mime)
        .is_ok();
    let mime = if mime_valid {
        mime
    } else {
        "application/octet-stream".to_string()
    };
    let part = reqwest::multipart::Part::bytes(bytes)
        .file_name(row.filename.clone())
        .mime_str(&mime)
        .expect("mime validé par sonde");

    let response = match ft_client()
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("X-Slug", FT_SLUG)
        // Identification de l'app appelante (contrat M2M, spec §7).
        .header("X-App-Slug", state.cfg.app_slug.clone())
        .timeout(FT_TIMEOUT)
        .multipart(reqwest::multipart::Form::new().part("file", part))
        .send()
        .await
    {
        Ok(response) => response,
        Err(err) => {
            error!(
                "❌ Push FileTransfert (flux {}) : erreur réseau : {err}",
                input.flux_id
            );
            return ft_unavailable();
        }
    };
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let body_text = response.text().await.unwrap_or_default();
        error!(
            "❌ Push FileTransfert (flux {}) : HTTP {status} - {}",
            input.flux_id,
            body_text.chars().take(200).collect::<String>()
        );
        return ft_unavailable();
    }

    // ---- 5. transfer_id : champ « transfer_id » sinon « id » (contrat du
    //         plan) ; réponse non JSON → NULL (le partage reste tracé).
    let payload: Value = response.json().await.unwrap_or(Value::Null);
    let transfer_id = payload
        .get("transfer_id")
        .or_else(|| payload.get("id"))
        .and_then(value_to_optional_string)
        .filter(|id| !id.is_empty());

    // ---- 6. Traçabilité — SEULEMENT après un 2xx FT (Review Focus 4 :
    //         aucune ligne orpheline si le push échoue).
    let share_id = uuid::Uuid::new_v4().to_string();
    let shared_by = guard.payload().sub.clone();
    let inserted = sqlx::query(
        "INSERT INTO ft_shares (id, document_id, destination_label, transfer_id, \
         status, shared_by) VALUES ($1, $2, $3, $4, 'queued', $5)",
    )
    .bind(&share_id)
    .bind(&doc_id)
    .bind(&input.destination_label)
    .bind(&transfer_id)
    .bind(&shared_by)
    .execute(&state.pool)
    .await;
    if let Err(err) = inserted {
        return db_error("Insertion ft_share", err);
    }

    (StatusCode::CREATED, Json(json!({
        "share_id": share_id,
        "transfer_id": transfer_id,
        "status": "queued",
    })))
    .into_response()
}

/// `Value` → `String` (string telle quelle, nombre sans décimales).
fn value_to_optional_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// GET /api/ft-shares/{share_id}/refresh — suivi M2M du transfert (manager,
// FIX I-2 spec §7 : le statut n'est plus « queued » à vie)
// ---------------------------------------------------------------------------

/// Statuts de transfert exposés par le contrat FileTransfert (dispatch M2M).
const FT_TRANSFER_STATUSES: [&str; 4] = ["queued", "sending", "sent", "dead"];

/// Lit la ligne `ft_shares` par id — 404 « Partage introuvable » sinon.
async fn load_ft_share(
    pool: &sqlx::PgPool,
    share_id: &str,
) -> Result<FtShareRow, Response> {
    match sqlx::query_as::<_, FtShareRow>(
        "SELECT id, document_id, destination_label, transfer_id, status, shared_by, \
         created_at FROM ft_shares WHERE id = $1",
    )
    .bind(share_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(row)) => Ok(row),
        Ok(None) => Err(detail_response(
            StatusCode::NOT_FOUND,
            "Partage introuvable".to_string(),
        )),
        Err(err) => Err(db_error("Lecture ft_share (refresh)", err)),
    }
}

/// GET /api/ft-shares/{share_id}/refresh (manager) — lit la ligne, résout
/// file-transfert (503 si injoignable), interroge
/// `{api_url}/api/dispatch/m2m/transfers/{transfer_id}` (mêmes headers que
/// le push, timeout 30 s) : 2xx + `status` ∈ {queued, sending, sent, dead}
/// → UPDATE de la ligne → 200 `{share_id, status}`. FT 4xx/5xx/réseau ou
/// contrat inattendu (status absent/inconnu) → 503 « FileTransfert
/// injoignable » SANS modifier la ligne.
async fn refresh_ft_share(
    State(state): State<Arc<AppState>>,
    Path(share_id): Path<String>,
    guard: RoleGuard,
) -> Response {
    // ---- 1. Ligne ft_shares (404 « Partage introuvable »).
    let row = match load_ft_share(&state.pool, &share_id).await {
        Ok(row) => row,
        Err(response) => return response,
    };

    // ---- 1bis. Cloisonnement (review B, miroir share_document) : charger
    //         le document du partage puis appliquer la garde domaine —
    //         doc absent OU soft-deleted → 404 « Document introuvable »,
    //         hors habilitations → 403 « Domaine non habilité ». AVANT tout
    //         appel FT (la garde ne fuit ni l'existence du transfert).
    let doc_type = match sqlx::query_as::<_, (Option<String>,)>(
        "SELECT type_id FROM documents WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(&row.document_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some((type_id,))) => type_id,
        Ok(None) => return document_not_found(),
        Err(err) => return db_error("Lecture document (refresh)", err),
    };
    if let Err(response) = ensure_document_allowed(
        &state.pool,
        guard.payload(),
        &state.cfg.app_slug,
        doc_type.as_deref(),
    )
    .await
    {
        return response;
    }

    // ---- 2. transfer_id requis pour interroger FileTransfert (push sans
    //         réponse JSON exploitable → colonne NULL, rien à suivre).
    let Some(transfer_id) = row.transfer_id.filter(|id| !id.is_empty()) else {
        return detail_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Transfer inconnu : ce partage n'a pas d'identifiant FileTransfert".to_string(),
        );
    };

    // ---- 3. file-transfert joignable (découverte + token M2M) — 503 sinon.
    let (api_url, token) = match resolve_ft(&state).await {
        Ok(resolved) => resolved,
        Err(response) => return response,
    };

    // ---- 4. GET du statut M2M (mêmes headers que le push, contrat §7).
    let url = format!(
        "{}/api/dispatch/m2m/transfers/{transfer_id}",
        api_url.trim_end_matches('/')
    );
    let response = match ft_client()
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("X-Slug", FT_SLUG)
        .header("X-App-Slug", state.cfg.app_slug.clone())
        .timeout(FT_TIMEOUT)
        .send()
        .await
    {
        Ok(response) => response,
        Err(err) => {
            error!("❌ Refresh transfert FT ({transfer_id}) : erreur réseau : {err}");
            return ft_unavailable();
        }
    };
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let body_text = response.text().await.unwrap_or_default();
        error!(
            "❌ Refresh transfert FT ({transfer_id}) : HTTP {status} - {}",
            body_text.chars().take(200).collect::<String>()
        );
        return ft_unavailable();
    }
    let payload: Value = match response.json().await {
        Ok(payload) => payload,
        Err(err) => {
            error!("❌ Refresh transfert FT ({transfer_id}) : corps illisible : {err}");
            return ft_unavailable();
        }
    };

    // ---- 5. Contrat : champ « status » string ∈ enum — absent, non string
    //         ou hors enum = contrat inattendu → 503 SANS toucher la ligne.
    let Some(new_status) = payload.get("status").and_then(Value::as_str) else {
        error!(
            "❌ Refresh transfert FT ({transfer_id}) : champ status absent : {payload}"
        );
        return ft_unavailable();
    };
    if !FT_TRANSFER_STATUSES.contains(&new_status) {
        error!(
            "❌ Refresh transfert FT ({transfer_id}) : status inconnu '{new_status}'"
        );
        return ft_unavailable();
    }

    // ---- 6. UPDATE + 200 {share_id, status}.
    let updated = sqlx::query("UPDATE ft_shares SET status = $2 WHERE id = $1")
        .bind(&share_id)
        .bind(new_status)
        .execute(&state.pool)
        .await;
    if let Err(err) = updated {
        return db_error("Update statut ft_share", err);
    }

    (
        StatusCode::OK,
        Json(json!({"share_id": share_id, "status": new_status})),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// GET /api/ft-shares?document_id= — historique des envois (user)
// ---------------------------------------------------------------------------

/// Ligne ft_shares — shape du plan (miroir SELECT de [`load_ft_share`] et
/// [`list_ft_shares`]).
#[derive(Debug, sqlx::FromRow)]
struct FtShareRow {
    id: String,
    document_id: String,
    destination_label: Option<String>,
    transfer_id: Option<String>,
    status: String,
    shared_by: String,
    created_at: DateTime<Utc>,
}

/// Shape ft_share du plan — tableau nu, created_at rfc3339.
fn ft_share_json(row: &FtShareRow) -> Value {
    json!({
        "id": row.id,
        "document_id": row.document_id,
        "destination_label": row.destination_label,
        "transfer_id": row.transfer_id,
        "status": row.status,
        "shared_by": row.shared_by,
        "created_at": row.created_at.to_rfc3339(),
    })
}

#[derive(Debug, Deserialize)]
struct FtSharesQuery {
    document_id: Option<String>,
}

async fn list_ft_shares(
    State(state): State<Arc<AppState>>,
    Query(query): Query<FtSharesQuery>,
    guard: RoleGuard,
) -> Response {
    // Cloisonnement (review B, spec §5 « toutes les requêtes ft_shares ») :
    // l'historique de partage d'un document hors habilitations est invisible
    // — `Some([])` → réponse vide SANS requête (miroir des lectures GED).
    let domains =
        allowed_domains(&state.pool, guard.payload(), &state.cfg.app_slug).await;
    if let Some(list) = &domains {
        if list.is_empty() {
            return Json(json!([])).into_response();
        }
    }

    // JOIN documents + LEFT JOIN document_types pour la clause domaine
    // (types « both » toujours visibles à un habilité ; design 2026-11-29 :
    // un document SANS type est visible par tous) ; G18 :
    // `d.deleted_at IS NULL` — un document soft-deleté sort de l'historique
    // (cohérence avec le refresh, qui répond déjà 404 sur le même maillon ;
    // la ligne reste en base pour la traçabilité, seule la LECTURE la
    // masque). $2 = habilitations.
    let mut sql = "SELECT f.id, f.document_id, f.destination_label, f.transfer_id, \
         f.status, f.shared_by, f.created_at FROM ft_shares f \
         JOIN documents d ON d.id = f.document_id AND d.deleted_at IS NULL \
         LEFT JOIN document_types t ON t.id = d.type_id \
         WHERE ($1::text IS NULL OR f.document_id = $1)"
        .to_string();
    if domains.is_some() {
        sql.push_str(" AND (t.domain = 'both' OR t.domain = ANY($2::text[]) \
                      OR d.type_id IS NULL)");
    }
    sql.push_str(" ORDER BY f.created_at DESC, f.id DESC");
    let mut rows_q = sqlx::query_as::<_, FtShareRow>(&sql).bind(&query.document_id);
    if let Some(list) = &domains {
        rows_q = rows_q.bind(list);
    }
    let rows = rows_q.fetch_all(&state.pool).await;
    match rows {
        Ok(rows) => {
            let items: Vec<Value> = rows.iter().map(ft_share_json).collect();
            Json(json!(items)).into_response()
        }
        Err(err) => db_error("Historique ft_shares", err),
    }
}

// ---------------------------------------------------------------------------
// GET /api/ft/flux — proxy JSON vers file-transfert (manager)
// ---------------------------------------------------------------------------

async fn list_flux(State(state): State<Arc<AppState>>, _guard: RoleGuard) -> Response {
    let (api_url, token) = match resolve_ft(&state).await {
        Ok(resolved) => resolved,
        Err(response) => return response,
    };
    let url = format!("{}/api/dispatch/m2m/flux", api_url.trim_end_matches('/'));
    let response = match ft_client()
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("X-Slug", FT_SLUG)
        .header("X-App-Slug", state.cfg.app_slug.clone())
        .timeout(FT_TIMEOUT)
        .send()
        .await
    {
        Ok(response) => response,
        Err(err) => {
            error!("❌ Proxy flux FileTransfert : erreur réseau : {err}");
            return ft_unavailable();
        }
    };
    if !response.status().is_success() {
        let status = response.status().as_u16();
        error!("❌ Proxy flux FileTransfert : HTTP {status}");
        return ft_unavailable();
    }

    // Réponse FT passée TELLE QUELLE (statut FT conservé, corps brut,
    // Content-Type FT propagé).
    let ft_status =
        StatusCode::from_u16(response.status().as_u16()).unwrap_or(StatusCode::OK);
    let content_type = response.headers().get(CONTENT_TYPE).cloned();
    let bytes = match response.bytes().await {
        Ok(bytes) => bytes,
        Err(err) => {
            error!("❌ Proxy flux FileTransfert : corps illisible : {err}");
            return ft_unavailable();
        }
    };
    let mut proxied = (ft_status, bytes).into_response();
    if let Some(content_type) = content_type {
        if let Ok(value) = axum::http::HeaderValue::from_bytes(content_type.as_bytes()) {
            proxied.headers_mut().insert(CONTENT_TYPE, value);
        }
    }
    proxied
}
