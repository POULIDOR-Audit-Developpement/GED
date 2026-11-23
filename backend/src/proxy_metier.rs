// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Client M2M proxy-metier — identités personnes externes Philia (Task 2,
//! plan 2026-11-22-ged-identities-ged-am).
//!
//! Module LIB (pas un routeur) : consommé par les routes de rattachement
//! (Tasks 4-6). Mécanique miroir `routes/ft_shares.rs` :
//! - résolution du service [`PM_SLUG`] via la découverte Hub
//!   (`state.m2m.get_service_by_slug`, re-découverte forcée si absent) ;
//! - token M2M minté (`get_token` — jamais loggé, convention parc) ;
//! - client reqwest partagé (OnceLock, TLS rustls) ;
//! - toute erreur (découverte, token, réseau, HTTP !2xx, contrat
//!   inattendu) → `Err(Response 503 {"detail":"proxy-metier
//!   injoignable"})` DÉJÀ construite : l'appelant la retourne telle
//!   quelle.
//!
//! Contrat amont GELÉ (proxy-metier v3.14.0) :
//! - `GET /api/persons/lookup?q=&kind=&limit=` → 200 `{"results":[item,…]}` ;
//! - `GET /api/persons/lookup?id=&kind=` → 404 `{"detail":"Personne
//!   introuvable"}` si inconnu ;
//! - item : clés TOUJOURS présentes (`""` possible en valeur —
//!   pass-through Philia) : `source` (= "philia"), `kind`
//!   ("client"|"salarie"), `id`, `nom`, `prenom`, `ville`,
//!   `dateNaissance`, `telephone`, `agencyId` ;
//! - headers : `Authorization: Bearer <m2m token hub>` + `X-Slug:
//!   proxy-metier` + `X-App-Slug: <slug app>`.

use std::sync::OnceLock;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::Response;
use serde_json::Value;
use tracing::{error, warn};

use hub_client::state::AppState;

use crate::routes::detail_response;

/// Slug EXACT du service cible (registre Hub, depends.yaml).
pub const PM_SLUG: &str = "proxy-metier";

/// Timeout des appels lookup (contrat du plan Task 2).
pub const PM_TIMEOUT: Duration = Duration::from_secs(30);

/// Message d'indisponibilité (identique sur discovery, token, réseau et
/// !2xx : l'UI affiche un seul libellé — miroir ft_shares).
pub const PM_UNAVAILABLE: &str = "proxy-metier injoignable";

// ---------------------------------------------------------------------------
// Identité personne externe
// ---------------------------------------------------------------------------

/// Identité personne externe résolue via proxy-metier — item du contrat
/// amont (clés camelCase mappées en snake_case).
#[derive(Clone, Debug)]
pub struct PmPerson {
    pub kind: String,
    pub ext_id: String,
    pub nom: String,
    pub prenom: Option<String>,
    pub ville: Option<String>,
    pub date_naissance: Option<String>,
    pub telephone: Option<String>,
    pub agency_id: Option<String>,
}

impl PmPerson {
    /// Item JSON amont → [`PmPerson`] ; `None` = item ignoré (source
    /// absente ou ≠ "philia", champs requis kind/id/nom absents ou non
    /// strings — la clé `source` est VALIDÉE). Clés optionnelles :
    /// null → None, `""` conservé tel quel (pass-through Philia).
    pub fn from_json(item: &Value) -> Option<PmPerson> {
        if item.get("source").and_then(Value::as_str) != Some("philia") {
            return None;
        }
        let opt_str = |key: &str| item.get(key).and_then(Value::as_str).map(String::from);
        Some(PmPerson {
            kind: item.get("kind")?.as_str()?.to_string(),
            ext_id: item.get("id")?.as_str()?.to_string(),
            nom: item.get("nom")?.as_str()?.to_string(),
            prenom: opt_str("prenom"),
            ville: opt_str("ville"),
            date_naissance: opt_str("dateNaissance"),
            telephone: opt_str("telephone"),
            agency_id: opt_str("agencyId"),
        })
    }
}

// ---------------------------------------------------------------------------
// Résolution proxy-metier — découverte Hub + token M2M
// ---------------------------------------------------------------------------

/// Client HTTP partagé (TLS rustls, pas de native-tls — aligné hub-client).
fn pm_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .use_rustls_tls()
            .build()
            .expect("client reqwest (rustls) — configuration statique valide")
    })
}

fn pm_unavailable() -> Response {
    detail_response(StatusCode::SERVICE_UNAVAILABLE, PM_UNAVAILABLE.to_string())
}

/// Résout `(api_url, token_m2m)` du service [`PM_SLUG`] : découverte
/// (cache, re-découverte forcée si absent — parité socle), api_url non
/// vide, mint token. Toute étape en échec → `Err(503 « proxy-metier
/// injoignable »)`. Le token n'est jamais loggé.
pub async fn resolve_pm(state: &AppState) -> Result<(String, String), Response> {
    let service = match state.m2m.get_service_by_slug(PM_SLUG).await {
        Some(service) => Some(service),
        None => state
            .m2m
            .discover_force()
            .await
            .into_iter()
            .find(|service| service.slug == PM_SLUG),
    };
    let Some(service) = service else {
        warn!("⚠️ Service '{PM_SLUG}' absent de la découverte Hub");
        return Err(pm_unavailable());
    };
    if service.api_url.is_empty() {
        warn!("⚠️ Service '{PM_SLUG}' découvert sans api_url");
        return Err(pm_unavailable());
    }
    let token = state.m2m.get_token().await.map_err(|err| {
        error!("❌ Token M2M indisponible pour '{PM_SLUG}': {err}");
        pm_unavailable()
    })?;
    Ok((service.api_url, token))
}

// ---------------------------------------------------------------------------
// GET /api/persons/lookup — noyau partagé lookup / resolve_by_id
// ---------------------------------------------------------------------------

/// Issue d'un appel lookup : items du 200 amont, ou 404 (« Personne
/// introuvable »). Toute autre anomalie (réseau, !2xx, corps illisible,
/// clé `results` absente) → `Err(503)` déjà construite.
enum LookupOutcome {
    Found(Vec<Value>),
    NotFound,
}

/// GET `{api_url}/api/persons/lookup` (headers du contrat M2M, timeout
/// [`PM_TIMEOUT`]). `params` : couples (clé, valeur) — absent = non
/// envoyé.
async fn call_lookup(state: &AppState, params: &[(&str, &str)]) -> Result<LookupOutcome, Response> {
    let (api_url, token) = resolve_pm(state).await?;
    let url = format!("{}/api/persons/lookup", api_url.trim_end_matches('/'));
    let response = match pm_client()
        .get(&url)
        .query(params)
        .header("Authorization", format!("Bearer {token}"))
        .header("X-Slug", PM_SLUG)
        // Identification de l'app appelante (contrat M2M).
        .header("X-App-Slug", state.cfg.app_slug.clone())
        .timeout(PM_TIMEOUT)
        .send()
        .await
    {
        Ok(response) => response,
        Err(err) => {
            error!("❌ Lookup proxy-metier : erreur réseau : {err}");
            return Err(pm_unavailable());
        }
    };

    // 404 amont = « Personne introuvable » (mode id) — signal nominal.
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(LookupOutcome::NotFound);
    }
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let body_text = response.text().await.unwrap_or_default();
        error!(
            "❌ Lookup proxy-metier : HTTP {status} - {}",
            body_text.chars().take(200).collect::<String>()
        );
        return Err(pm_unavailable());
    }
    let payload: Value = match response.json().await {
        Ok(payload) => payload,
        Err(err) => {
            error!("❌ Lookup proxy-metier : corps illisible : {err}");
            return Err(pm_unavailable());
        }
    };
    let Some(items) = payload.get("results").and_then(Value::as_array) else {
        error!(
            "❌ Lookup proxy-metier : clé 'results' absente : {}",
            payload.to_string().chars().take(200).collect::<String>()
        );
        return Err(pm_unavailable());
    };
    Ok(LookupOutcome::Found(items.clone()))
}

/// Recherche d'identités : `q` (texte libre) et/ou `id`, `kind` optionnels,
/// `limit` toujours transmis. 404 amont (mode id sans correspondance) →
/// `Ok(vec![])`. Items non conformes (sans `source` "philia") ignorés.
pub async fn lookup(
    state: &AppState,
    q: Option<&str>,
    id: Option<&str>,
    kind: Option<&str>,
    limit: u32,
) -> Result<Vec<PmPerson>, Response> {
    let mut params: Vec<(&str, &str)> = Vec::new();
    if let Some(q) = q {
        params.push(("q", q));
    }
    if let Some(id) = id {
        params.push(("id", id));
    }
    if let Some(kind) = kind {
        params.push(("kind", kind));
    }
    let limit_text = limit.to_string();
    params.push(("limit", &limit_text));

    match call_lookup(state, &params).await? {
        LookupOutcome::NotFound => Ok(Vec::new()),
        LookupOutcome::Found(items) => Ok(items.iter().filter_map(PmPerson::from_json).collect()),
    }
}

/// Résolution exacte d'une identité par (kind, ext_id) —
/// `GET /api/persons/lookup?id=&kind=` : 404 amont → `Ok(None)` ;
/// 200 → premier item conforme (`None`-from_json = contrat rompu → 503) ;
/// autre !2xx / réseau → `Err(503)`.
pub async fn resolve_by_id(
    state: &AppState,
    kind: &str,
    ext_id: &str,
) -> Result<Option<PmPerson>, Response> {
    let params = [("id", ext_id), ("kind", kind)];
    match call_lookup(state, &params).await? {
        LookupOutcome::NotFound => Ok(None),
        LookupOutcome::Found(items) => match items.iter().filter_map(PmPerson::from_json).next() {
            Some(person) => Ok(Some(person)),
            None => {
                error!(
                    "❌ Resolve proxy-metier (kind={kind}, id={ext_id}) : réponse 200 sans item \
                     conforme (source 'philia' + kind/id/nom)"
                );
                Err(pm_unavailable())
            }
        },
    }
}
