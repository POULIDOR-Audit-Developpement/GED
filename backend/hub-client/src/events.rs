// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Temps réel interne — parité `hub_socle/events.py` +
//! `hub_socle/routes/events.py` (plan « temps réel socle » 2026-12-19) :
//! diffusion in-process d'événements métier vers le front de l'app via SSE.
//!
//! - [`EventsHub`] : canal `tokio::sync::broadcast` (capacité 256) portant le
//!   JSON `{"type": …, "payload": …}` **sérialisé une seule fois par emit** ;
//!   `emit` renvoie le nombre de livraisons (0 sans souscripteur, jamais
//!   d'erreur — parité `emit_event`) ; événements éphémères (aucun
//!   historique, parité Python). NB : le filtrage `target_user` du socle
//!   Python n'existe pas côté Rust v1 — diffusion à tous les souscripteurs.
//! - [`events_router`] : `GET /api/events/stream` — SSE axum 0.8, premier
//!   événement `connected`, keepalive par défaut (commentaire `:` ignoré par
//!   la spec SSE — parité du ping ~30 s Python) ; auth header
//!   `Authorization: Bearer` OU `?token=` (EventSource navigateur, parité
//!   `authenticate_websocket`), 401 avec le détail Python sinon.
//!
//! ⚠️ Flux **interne à chaque app** (`/api/events/stream`, données métier) :
//! distinct du flux Hub (`/hub/api/events/stream`, notifications
//! `user_message`/permissions). Un souscripteur trop lent (canal plein) est
//! signalé `Lagged` par tokio puis reprend — parité du drop silencieux
//! Python ; le désabonnement est le `drop` du `Receiver` (pas de fuite).

use std::convert::Infallible;
use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::broadcast::{self, error::RecvError};

use crate::auth::HubUser;
use crate::state::AppState;

/// Capacité du canal broadcast (plan : `broadcast::channel(256)`).
const EVENTS_CHANNEL_CAPACITY: usize = 256;

// ---------------------------------------------------------------------------
// EventsHub — parité hub_socle/events.py::EventsHub
// ---------------------------------------------------------------------------

/// Canal de diffusion in-process des événements métier (singleton porté par
/// [`AppState::events`]). Chaque emit sérialise UNE fois le message JSON puis
/// le publie à tous les souscripteurs actuels — le client SSE ne fait que
/// re-emballer la chaîne en `data: …\n\n`.
pub struct EventsHub {
    tx: broadcast::Sender<String>,
}

impl EventsHub {
    /// Nouveau canal broadcast (256 — amortit les pics ; souscripteur lent →
    /// `Lagged` et reprise, parité du drop silencieux Python).
    pub fn new() -> Self {
        let (tx, _rx) = broadcast::channel(EVENTS_CHANNEL_CAPACITY);
        Self { tx }
    }

    /// Publie `{"type": type_, "payload": payload}` aux souscripteurs et
    /// renvoie le nombre de livraisons (0 si aucun souscripteur — parité
    /// `emit_event`, jamais d'erreur).
    pub fn emit(&self, type_: &str, payload: Value) -> usize {
        // Sérialisation unique (preserve_order : l'ordre type→payload est
        // celui du socle Python). Value::to_string est infallible.
        let message = json!({ "type": type_, "payload": payload }).to_string();
        self.tx.send(message).unwrap_or(0)
    }

    /// Souscrit au flux d'événements — chaque client SSE ouvre sa propre
    /// souscription ; le désabonnement est le drop du `Receiver` (fermeture
    /// du canal quand le dernier souscripteur part).
    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.tx.subscribe()
    }
}

impl Default for EventsHub {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Routeur SSE — parité hub_socle/routes/events.py
// ---------------------------------------------------------------------------

/// Routeur SSE interne (monté par [`crate::app::create_router`] entre core et
/// backup, parité app.py:343-354 — les routers métier ne peuvent pas
/// l'écraser).
pub fn events_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/events/stream", get(events_stream))
        .with_state(state)
}

/// Flux SSE : auth (header Bearer OU `?token=`), premier événement
/// `connected`, puis diffusion broadcast. Le flux ne se termine jamais tant
/// que le canal broadcast vit (keepalive par défaut côté axum).
async fn events_stream(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let (mut parts, _body) = request.into_parts();

    // Auth — parité routes/events.py : header `Authorization: Bearer` d'abord
    // (`get_current_user`), sinon `?token=` (`authenticate_websocket`, chemin
    // EventSource navigateur). MÊME mécanique que les routes protégées :
    // l'extracteur [`HubUser`] porte toute la validation et les rejets 401
    // Python (détail exact + `WWW-Authenticate`) — pour `?token=` on injecte
    // le bearer dans les headers et on repasse par le même extracteur (aucune
    // validation réinventée). Header présent mais invalide → 401 (parité
    // header-first Python).
    if !parts.headers.contains_key(header::AUTHORIZATION) {
        if let Some(token) = query_token(parts.uri.query()) {
            if let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) {
                parts.headers.insert(header::AUTHORIZATION, value);
            }
        }
    }
    if let Err(rejection) = HubUser::from_request_parts(&mut parts, &()).await {
        return rejection;
    }

    // Premier événement : `connected` (parité Python — le client active ses
    // mappings à la réception, cf. useLiveEvents).
    let connected = Event::default().data(json!({ "type": "connected" }).to_string());
    let rx = state.events.subscribe();
    // Diffusion : chaque emit a déjà sérialisé le JSON ; skip des `Lagged`
    // (souscripteur trop lent → il rattrape au prochain emit). NB : pas de
    // `BroadcastStream` (tokio-stream absent du socle, contrainte « aucune
    // nouvelle dépendance ») — `unfold` fait le même pont via futures-util.
    let stream = futures_util::stream::once(async move { Ok::<_, Infallible>(connected) }).chain(
        futures_util::stream::unfold(rx, |mut rx| async move {
            loop {
                match rx.recv().await {
                    Ok(message) => {
                        return Some((Ok::<_, Infallible>(Event::default().data(message)), rx))
                    }
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return None,
                }
            }
        }),
    );
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// Token du paramètre `?token=` (le JWT via `encodeURIComponent` ne produit
/// pas de percent-encoding — décodage `%XX` minimal par robustesse).
fn query_token(query: Option<&str>) -> Option<String> {
    query?.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == "token").then(|| percent_decode(value))
    })
}

/// Décodage minimal `%XX` (aucune dépendance : les caractères réservés d'un
/// JWT — base64url + `.` — ne passent jamais par ici en pratique).
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(&value[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// Tests unitaires — logique pure (parsage query, sans réseau)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_query_token_extracts_token_param() {
        assert_eq!(
            query_token(Some("token=abc.def.ghi")),
            Some("abc.def.ghi".to_string())
        );
        // Autres paramètres présents, ordre quelconque.
        assert_eq!(
            query_token(Some("foo=1&token=abc&bar=2")),
            Some("abc".to_string())
        );
        // Absent / vide / paramètre vide.
        assert_eq!(query_token(None), None);
        assert_eq!(query_token(Some("")), None);
        assert_eq!(query_token(Some("token=")), Some(String::new()));
        // Percent-encoding minimal.
        assert_eq!(query_token(Some("token=a%20b")), Some("a b".to_string()));
    }

    #[tokio::test]
    async fn test_events_hub_multiple_subscribers_count_deliveries() {
        let hub = EventsHub::new();
        let mut rx1 = hub.subscribe();
        let mut rx2 = hub.subscribe();
        assert_eq!(hub.emit("x_changed", Value::Null), 2, "2 souscripteurs");
        let expected = json!({"type": "x_changed", "payload": null}).to_string();
        assert_eq!(rx1.recv().await.expect("rx1"), expected);
        assert_eq!(rx2.recv().await.expect("rx2"), expected);
        // Désabonnement par drop : plus aucune livraison au suivant.
        drop(rx1);
        assert_eq!(hub.emit("x_changed", Value::Null), 1);
    }
}
