// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Client du service partagé **doc-ia** (v0.4, design
//! 2026-11-30-docia-branchement-ged §5.2) — intelligence documentaire du
//! parc : classification du type + extraction de métadonnées.
//!
//! Modèle d'appel M2M (miroir `proxy_metier.rs`) :
//! - [`resolve_docia`] : découverte Hub (cache, re-découverte forcée si
//!   absent) + mint token — le token n'est JAMAIS loggé ;
//! - [`post_analysis`] : `POST /api/v1/analyses` en multipart via reqwest
//!   DIRECT (le fichier est un binaire — `call_discovered_service` est
//!   JSON-only) ; headers `Authorization: Bearer` + `X-Slug: doc-ia` ;
//!   202 → id d'analyse ; tout autre cas → `None` ;
//! - [`poll_analysis`] : `GET /api/v1/analyses/{id}` via
//!   [`call_discovered_service`] (JSON, 401/404 gérés par le hub-client :
//!   resync token / re-découverte) — boucle 2 s jusqu'à un état terminal
//!   (`done`/`error`/`skipped`) ou épuisement de la patience (`None`) ;
//! - [`get_models`] : santé du modèle (sonde `ai_status`, shape doc-ia
//!   `{active, installed, ollama_ok}`).
//!
//! Best-effort absolu : aucune fonction ne panic ni ne bloquera jamais
//! l'ingestion — tout incident → `None`/[`DociaResolveError`], l'appelant
//! (jobs IA) journalise en `warn!` et le document reste sans suggestion.

use std::time::Duration;

use serde_json::Value;
use tracing::{error, info, warn};

use crate::settings::GedSettings;

use hub_client::m2m::{M2mError, ResponseFormat};
use hub_client::state::AppState;

/// Slug EXACT du service cible (registre Hub, depends.yaml).
pub const DOCIA_SLUG: &str = "doc-ia";

/// Timeout des appels POST/GET unitaires (l'analyse elle-même est
/// asynchrone — la patience globale est celle du polling, côté jobs IA).
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// Intervalle de polling d'une analyse (miroir worker doc-ia).
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// (api_url, token) du service doc-ia — miroir `proxy_metier::resolve_pm`.
#[derive(Clone, Debug)]
pub struct DociaTarget {
    pub base_url: String,
    pub token: String,
}

/// Client reqwest partagé (TLS rustls, pas de native-tls — aligné
/// hub-client).
fn docia_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .use_rustls_tls()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

/// Échec d'une étape de [`resolve_docia`] — best-effort absolu : l'appelant
/// journalise et continue sans IA (jamais de panic, jamais de blocage de
/// l'ingestion). Variante(s) miroir des branches `warn!`/`error!` de la
/// fonction.
#[derive(Debug)]
pub enum DociaResolveError {
    /// Service absent de la découverte Hub (cache + re-découverte vides).
    ServiceAbsent,
    /// Service découvert mais entrée registre incomplète (pas d'`api_url`).
    MissingApiUrl,
    /// Mint du token M2M impossible (cause hub-client : cooldown, hub
    /// injoignable, …).
    Token(M2mError),
}

impl std::fmt::Display for DociaResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ServiceAbsent => {
                write!(f, "service '{DOCIA_SLUG}' absent de la découverte Hub")
            }
            Self::MissingApiUrl => write!(f, "service '{DOCIA_SLUG}' découvert sans api_url"),
            Self::Token(err) => write!(f, "token M2M indisponible pour '{DOCIA_SLUG}' : {err}"),
        }
    }
}

impl std::error::Error for DociaResolveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Token(err) => Some(err),
            _ => None,
        }
    }
}

/// Résout (api_url, token M2M) du service [`DOCIA_SLUG`] : découverte
/// (cache, re-découverte forcée si absent — parité socle), api_url non
/// vide, mint token. Toute étape en échec → [`DociaResolveError`]
/// (l'appelant journalise). Le token n'est jamais loggé.
pub async fn resolve_docia(state: &AppState) -> Result<DociaTarget, DociaResolveError> {
    let service = match state.m2m.get_service_by_slug(DOCIA_SLUG).await {
        Some(service) => Some(service),
        None => state
            .m2m
            .discover_force()
            .await
            .into_iter()
            .find(|service| service.slug == DOCIA_SLUG),
    };
    let Some(service) = service else {
        warn!("⚠️ Service '{DOCIA_SLUG}' absent de la découverte Hub");
        return Err(DociaResolveError::ServiceAbsent);
    };
    if service.api_url.is_empty() {
        warn!("⚠️ Service '{DOCIA_SLUG}' découvert sans api_url");
        return Err(DociaResolveError::MissingApiUrl);
    }
    let token = state.m2m.get_token().await.map_err(|err| {
        error!("❌ Token M2M indisponible pour '{DOCIA_SLUG}': {err}");
        DociaResolveError::Token(err)
    })?;
    Ok(DociaTarget {
        base_url: service.api_url,
        token,
    })
}

/// `POST /api/v1/analyses` en multipart (fichier + profil JSON) — 202 →
/// id d'analyse (`Some`) ; tout autre statut/réseau/corps → `None`
/// (best-effort : le document restera sans suggestion).
pub async fn post_analysis(
    state: &AppState,
    file_bytes: Vec<u8>,
    filename: &str,
    mime: &str,
    profile: Value,
) -> Option<String> {
    let target = resolve_docia(state).await.ok()?;
    let profile_json = profile.to_string();
    let part_file = reqwest::multipart::Part::bytes(file_bytes)
        .file_name(filename.to_string())
        .mime_str(mime)
        .ok()?;
    let part_profile = reqwest::multipart::Part::text(profile_json);
    let form = reqwest::multipart::Form::new()
        .part("file", part_file)
        .part("profile", part_profile);
    let url = format!("{}/api/v1/analyses", target.base_url.trim_end_matches('/'));
    let reponse = docia_client()
        .post(&url)
        .timeout(CALL_TIMEOUT)
        .header("Authorization", format!("Bearer {}", target.token))
        .header("X-Slug", DOCIA_SLUG)
        .multipart(form)
        .send()
        .await
        .inspect_err(|err| warn!("⚠️ POST analyses doc-ia : {err}"))
        .ok()?;
    let statut = reponse.status();
    if statut != reqwest::StatusCode::ACCEPTED {
        warn!("⚠️ POST analyses doc-ia : HTTP {}", statut.as_u16());
        return None;
    }
    let corps: Value = reponse
        .json()
        .await
        .inspect_err(|err| warn!("⚠️ corps 202 doc-ia illisible : {err}"))
        .ok()?;
    corps
        .get("id")
        .and_then(Value::as_str)
        .map(String::from)
        .inspect(|id| {
            info!("🤖 doc-ia analyse créée {id} pour {}", filename);
        })
}

/// Poll `GET /api/v1/analyses/{id}` toutes les 2 s (via
/// [`hub_client::m2m::call_discovered_service`] : 401/404 gérés côté
/// hub-client). `Some(corps)` dès le PREMIER état terminal
/// (`done`/`error`/`skipped`) ; `None` si la patience
/// (`patience_ms`, patience TOTALE de polling) s'épuise ou si le service
/// devient définitivement injoignable.
pub async fn poll_analysis(state: &AppState, analysis_id: &str, patience_ms: u64) -> Option<Value> {
    let endpoint = format!("/api/v1/analyses/{analysis_id}");
    let echeance = tokio::time::Instant::now() + Duration::from_millis(patience_ms);
    loop {
        let mut terminal: Option<Value> = None;
        match state
            .m2m
            .call_discovered_service(
                DOCIA_SLUG,
                &endpoint,
                "GET",
                CALL_TIMEOUT,
                ResponseFormat::Json,
                None,
            )
            .await
        {
            Ok(reponse) if reponse.status == 200 => {
                // Corps 200 non JSON → warn + RE-POLLING (review M9 : la
                // patience est consommée comme promis, pas de sortie
                // immédiate).
                match reponse.json {
                    Some(corps) => match corps.get("status").and_then(Value::as_str) {
                        Some("done") | Some("error") | Some("skipped") => terminal = Some(corps),
                        _ => {}
                    },
                    None => warn!("⚠️ GET analyse doc-ia : corps non JSON — re-polling"),
                }
            }
            Ok(reponse) => {
                warn!(
                    "⚠️ GET analyse doc-ia : HTTP {} — re-polling",
                    reponse.status
                );
            }
            Err(err) => {
                warn!("⚠️ GET analyse doc-ia : {err} — re-polling");
            }
        }
        if let Some(corps) = terminal {
            return Some(corps);
        }
        if tokio::time::Instant::now() + POLL_INTERVAL > echeance {
            warn!(
                "⚠️ patience doc-ia épuisée (analyse {analysis_id} non terminée en {patience_ms} ms)"
            );
            return None;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// `GET /api/v1/models` — santé du modèle (Task 5 : sonde
/// `/api/admin/ai/status`). Shape doc-ia : `{active, installed,
/// ollama_ok}`. `None` si service indisponible.
pub async fn get_models(state: &AppState) -> Option<Value> {
    get_models_with_timeout(state, CALL_TIMEOUT).await
}

/// Variante à timeout COURT : la santé admin ne doit jamais bloquer plus
/// que `PROBE_TIMEOUT_MS` (miroir health.rs — une sonde ne patiente pas
/// le timeout LLM).
pub async fn get_models_with_timeout(state: &AppState, timeout: Duration) -> Option<Value> {
    let target = resolve_docia(state).await.ok()?;
    let url = format!("{}/api/v1/models", target.base_url.trim_end_matches('/'));
    let reponse = docia_client()
        .get(&url)
        .timeout(timeout)
        .header("Authorization", format!("Bearer {}", target.token))
        .header("X-Slug", DOCIA_SLUG)
        .send()
        .await
        .inspect_err(|err| warn!("⚠️ GET models doc-ia : {err}"))
        .ok()?;
    if !reponse.status().is_success() {
        warn!("⚠️ GET models doc-ia : HTTP {}", reponse.status().as_u16());
        return None;
    }
    reponse.json().await.ok()
}

/// Attend la disponibilité doc-ia AVANT l'envoi d'une analyse (design
/// 2026-12-17-ged-ia-depot-phase1 : « attendre simplement que l'IA soit
/// disponible avant d'envoyer le doc, next au premier fail ») — sonde
/// [`get_models_with_timeout`] toutes les 1 s jusqu'à joignable ou
/// échéance `GED_AI_TIMEOUT_MS` (knob existant). `false` = jamais
/// joignable dans la patience : l'appelant trace l'échec
/// (`classify_failed`/`meta_failed`) et passe à la suite — aucun envoi à
/// l'aveugle, AUCUN retry (l'envoi, quand il part, est unique).
///
/// Trade-off opérationnel (revue 2026-12-17) : pendant une panne doc-ia,
/// CHAQUE document en attente occupe un slot du worker jusqu'à la borne
/// (job `meta` en cascade = un second) — l'ingestion reste nominale
/// (l'extraction des autres documents avance entre deux slots libres) au
/// prix d'une file ralentie. En cas de panne connue, baisser
/// `GED_AI_TIMEOUT_MS` fait renoncer vite ; runbook documenté dans
/// `.env.example` (knob GED_AI_TIMEOUT_MS).
pub async fn wait_for_docia(state: &AppState, ged: &GedSettings) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_millis(ged.ged_ai_timeout_ms);
    loop {
        if get_models_with_timeout(state, Duration::from_secs(2))
            .await
            .is_some()
        {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            warn!(
                "⚠️ doc-ia injoignable après {} ms — envoi abandonné (aucun retry)",
                ged.ged_ai_timeout_ms
            );
            return false;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
