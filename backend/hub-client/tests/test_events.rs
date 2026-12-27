// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests temps réel interne — parité socle Python (`hub_socle/events.py` +
//! `hub_socle/routes/events.py`, plan « temps réel socle » 2026-12-19) via
//! tower oneshot in-process (même pattern que test_core_routes.rs) :
//! - [`EventsHub`] : broadcast du JSON `{"type":…, "payload":…}` sérialisé
//!   une seule fois par emit, nb de livraisons, 0 sans souscripteur ;
//! - `GET /api/events/stream` : 401 sans auth (header OU `?token=`),
//!   `text/event-stream`, premier événement `connected`, événements émis
//!   livrés au client — le flux ne finit jamais : on ne lit QUE la/les
//!   premières frames via http-body-util (jamais de `to_bytes` complet).

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::request::Request;
use axum::http::{header::AUTHORIZATION, header::CONTENT_TYPE, StatusCode};
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use rand::SeedableRng;
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::pkcs8::LineEnding;
use rsa::traits::PublicKeyParts;
use rsa::{PrivateKey, PublicKey};
use serde_json::{json, Value};
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use hub_client::app::create_router;
use hub_client::config::Config;
use hub_client::events::EventsHub;
use hub_client::state::AppState;

// ---------------------------------------------------------------------------
// Harness — config, clés RSA/JWKS/tokens (même pattern que test_core_routes.rs)
// ---------------------------------------------------------------------------

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Config déterministe : Hub externe figé (10.0.0.1), app_host figé,
/// POSTGRES_HOST non résolvable (.invalid — build() → pool paresseux,
/// aucun réseau), APP_SOCLE_TARGET déclarée (socle_version).
fn test_config(server: &MockServer) -> BTreeMap<String, String> {
    let uri = server.uri();
    let rest = uri.strip_prefix("http://").expect("uri http://");
    let (host, port) = rest.rsplit_once(':').expect("host:port");
    map(&[
        ("APP_SLUG", "mon-app"),
        ("APP_NAME", "Mon Application"),
        ("APP_SOCLE_TARGET", "2.36.1"),
        ("HUB_INTERNAL_HOST", host),
        ("HUB_API_PORT", port), // partagé interne/externe (même cfg socle)
        ("HUB_HOST", "10.0.0.1"),
        ("APP_HOST", "10.0.0.42"),
        ("POSTGRES_HOST", "postgres.invalid"),
        ("API_PORT", "9045"),
        ("FRONTEND_PORT", "4250"),
    ])
}

/// JWKS + config branchés sur le serveur simulé (auth initialize fonctionnel,
/// cache disque redirigé tmpdir — zéro écriture dans l'arbre source).
async fn state_with_jwks(server: &MockServer, key: &PrivateKey, kid: &str) -> Arc<AppState> {
    let public = PublicKey::from(key);
    let jwks = json!({
        "keys": [{
            "kty": "RSA",
            "use": "sig",
            "alg": "RS256",
            "kid": kid,
            "n": B64.encode(public.n().to_be_bytes()),
            "e": B64.encode(public.e().to_be_bytes()),
        }]
    });
    Mock::given(method("GET"))
        .and(path("/api/auth/.well-known/jwks.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(jwks))
        .mount(server)
        .await;
    let cfg = Arc::new(Config::from_map(&test_config(server)));
    // Pool paresseux (aucune DB requise pour le flux SSE) + cache JWKS
    // tmpdir : initialize peut réussir et écrire son cache — jamais dans le
    // repo (convention G3).
    let pool = hub_client::database::connect_lazy(&cfg);
    let cache = tempfile::tempdir().expect("tmpdir").keep();
    let state = AppState::with_pool_and_jwks_cache(cfg, pool, cache.join("jwks.json"));
    state.auth.initialize().await.ok();
    state
}

/// State de test sans JWKS monté (routes 401 : rejet avant toute validation).
async fn simple_state(server: &MockServer) -> Arc<AppState> {
    let cfg = Arc::new(Config::from_map(&test_config(server)));
    AppState::build(cfg).await.expect("assemblage AppState")
}

fn generate_key() -> PrivateKey {
    let mut rng = rand::rngs::ChaCha8Rng::from_seed([42; 32]);
    PrivateKey::new(&mut rng, 2048).expect("clé RSA 2048 de test")
}

fn encode_token(key: &PrivateKey, kid: &str, claims: Value) -> String {
    let pem = key.to_pkcs1_pem(LineEnding::LF).expect("PEM PKCS#1");
    let encoding =
        jsonwebtoken::EncodingKey::from_rsa_pem(pem.as_bytes()).expect("encoding key RSA");
    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
    header.kid = Some(kid.to_string());
    jsonwebtoken::encode(&header, &claims, &encoding).expect("encodage JWT")
}

fn token(key: &PrivateKey, role: &str, token_type: &str) -> String {
    let now = chrono::Utc::now().timestamp();
    encode_token(
        key,
        "kid-test",
        json!({
            "sub": "alice",
            "apps": {"mon-app": role},
            "type": token_type,
            "exp": now + 600,
            "iat": now,
            "jti": "t1",
            "roles": [],
        }),
    )
}

fn get_req(uri: &str, token: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().uri(uri);
    if let Some(token) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    builder.body(Body::empty()).expect("requête GET")
}

/// Corps JSON d'une réponse (401 : shape parité FastAPI).
async fn body_json(response: axum::response::Response) -> Value {
    let body = axum::body::to_bytes(response.into_body(), 1_048_576)
        .await
        .expect("corps lisible");
    serde_json::from_slice(&body).unwrap_or(Value::Null)
}

/// Lit la prochaine frame de données du corps SSE (le flux ne finit jamais —
/// ne JAMAIS attendre la fin du corps avec `to_bytes`).
async fn next_sse_data(body: &mut Body) -> String {
    use http_body_util::BodyExt;
    let frame = body
        .frame()
        .await
        .expect("frame du flux attendue")
        .expect("frame lisible");
    let bytes = frame.into_data().expect("données de la frame");
    String::from_utf8(bytes.to_vec()).expect("utf8")
}

// ---------------------------------------------------------------------------
// Tests — EventsHub (unitaire)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_events_hub_emit_delivers_serialized_json() {
    let hub = EventsHub::new();
    let mut rx = hub.subscribe();

    let delivered = hub.emit("items_changed", json!({"id": 1}));
    assert_eq!(
        delivered, 1,
        "1 souscripteur → 1 livraison (parité emit_event)"
    );

    let message = rx.recv().await.expect("message diffusé");
    assert_eq!(
        message,
        json!({"type": "items_changed", "payload": {"id": 1}}).to_string(),
        "JSON type+payload sérialisé une seule fois par emit"
    );
}

#[tokio::test]
async fn test_events_hub_emit_without_subscriber_returns_zero() {
    let hub = EventsHub::new();
    // Aucun souscripteur → 0 livraison, jamais d'erreur (parité emit_event).
    assert_eq!(hub.emit("ping", json!({"tick": 1})), 0);

    // Souscription tardive : pas d'historique (événements éphémères, parité
    // Python) — le prochain emit est bien livré.
    let mut rx = hub.subscribe();
    assert_eq!(hub.emit("ping", json!({"tick": 2})), 1);
    assert_eq!(
        rx.recv().await.expect("message diffusé"),
        json!({"type": "ping", "payload": {"tick": 2}}).to_string()
    );
}

// ---------------------------------------------------------------------------
// Tests — GET /api/events/stream (auth, connected initial, diffusion)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_stream_requires_auth() {
    let server = MockServer::start().await;
    let state = simple_state(&server).await;
    let router = create_router(state, Router::new());

    // Sans header ni ?token= → 401 (shape parité auth.py:779).
    let response = router
        .clone()
        .oneshot(get_req("/api/events/stream", None))
        .await
        .expect("réponse in-process");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        body_json(response).await,
        json!({"detail": "Token d'authentification requis"})
    );

    // ?token= illisible → 401 (même mécanique de validation que les routes
    // protégées : détail = message de validation Python).
    let req = Request::builder()
        .uri("/api/events/stream?token=garbage")
        .body(Body::empty())
        .expect("requête GET avec token query");
    let response = router.oneshot(req).await.expect("réponse in-process");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = body_json(response).await;
    assert!(
        body["detail"]
            .as_str()
            .is_some_and(|d| d.starts_with("Clé de signature inconnue")),
        "détail parité Python attendu : {body}"
    );
}

#[tokio::test]
async fn test_stream_sends_connected_first() {
    let server = MockServer::start().await;
    let key = generate_key();
    let state = state_with_jwks(&server, &key, "kid-test").await;
    let router = create_router(state, Router::new());

    let bearer = token(&key, "user", "user");
    let response = router
        .oneshot(get_req("/api/events/stream", Some(&bearer)))
        .await
        .expect("réponse in-process");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/event-stream"),
        "Content-Type SSE (parité StreamingResponse Python)"
    );

    let mut body = response.into_body();
    let first = next_sse_data(&mut body).await;
    assert!(
        first.contains(r#"data: {"type":"connected"}"#),
        "premier événement attendu : connected — reçu : {first:?}"
    );
}

/// Chemin `?token=` (EventSource navigateur, cf. AuthContext.jsx:442) : le
/// flux s'ouvre et démarre par `connected` comme avec le header.
#[tokio::test]
async fn test_stream_accepts_token_query_param() {
    let server = MockServer::start().await;
    let key = generate_key();
    let state = state_with_jwks(&server, &key, "kid-test").await;
    let router = create_router(state, Router::new());

    let bearer = token(&key, "user", "user");
    let req = Request::builder()
        .uri(format!("/api/events/stream?token={bearer}"))
        .body(Body::empty())
        .expect("requête GET avec token query");
    let response = router.oneshot(req).await.expect("réponse in-process");
    assert_eq!(response.status(), StatusCode::OK);

    let mut body = response.into_body();
    let first = next_sse_data(&mut body).await;
    assert!(
        first.contains(r#"data: {"type":"connected"}"#),
        "premier événement attendu : connected — reçu : {first:?}"
    );
}

/// End-to-end : `emit` sur le hub de l'état → l'événement est livré au
/// client SSE ouvert (frame 1 = connected, frame 2 = items_changed).
#[tokio::test]
async fn test_stream_delivers_emitted_events() {
    let server = MockServer::start().await;
    let key = generate_key();
    let state = state_with_jwks(&server, &key, "kid-test").await;
    let router = create_router(state.clone(), Router::new());

    let bearer = token(&key, "user", "user");
    let response = router
        .oneshot(get_req("/api/events/stream", Some(&bearer)))
        .await
        .expect("réponse in-process");
    assert_eq!(response.status(), StatusCode::OK);

    // Emit APRÈS l'ouverture du flux : le client SSE est un souscripteur
    // vivant du hub de l'état (parité generator Python).
    let delivered = state.events.emit("items_changed", json!({"id": 7}));
    assert_eq!(delivered, 1, "le flux SSE souscrit au hub de AppState");

    let mut body = response.into_body();
    let first = next_sse_data(&mut body).await;
    assert!(
        first.contains(r#"data: {"type":"connected"}"#),
        "frame 1 attendue : connected — reçu : {first:?}"
    );
    let second = next_sse_data(&mut body).await;
    assert!(
        second.contains(r#"data: {"type":"items_changed","payload":{"id":7}}"#),
        "frame 2 attendue : items_changed avec payload — reçu : {second:?}"
    );
}
