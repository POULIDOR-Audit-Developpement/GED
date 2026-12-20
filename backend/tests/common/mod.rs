// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Harness commun des tests d'intégration ged-am (Task 5, plan
//! 2026-11-20-ged-am) — recopié du squelette
//! `HUBsocle/rust/app-skeleton/tests/test_items.rs` (fixtures RSA + wiremock
//! JWKS + PostgreSQL réel jetable, skip gracieux sans
//! `DATABASE_URL`/`HUB_TEST_DATABASE_URL`).
//!
//! Différence structurielle avec le squelette : le hub-client est EMBARQUÉ
//! (`backend/hub-client/`, path dep) → les dossiers de migrations fusionnés
//! sont `hub-client/migrations` (socle 090+) et `migrations` (app 001+),
//! tous deux relatifs au même `CARGO_MANIFEST_DIR`.
//!
//! Réutilisable par tous les tests suivants (documents, deadlines,
//! ft_shares — Tasks 7-9) : tout est `pub`.

// Harness partagé compilé dans CHAQUE binaire de test : un binaire donné
// n'emploie qu'une fraction des helpers (ex. test_worker n'écrit pas de
// multipart) → ~14 warnings dead_code par compilation d'un binaire isolé.
// `#![allow(dead_code)]` silencie le module entier (attribut interne,
// premier item après les `//!`).
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::request::Request;
use axum::http::{header::AUTHORIZATION, StatusCode};
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::pkcs8::LineEnding;
use rsa::traits::PublicKeyParts;
use rsa::{RsaPrivateKey, RsaPublicKey};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use ged_am::routes::ged_router;
use ged_am::settings::GedSettings;
use hub_client::app::create_router;
use hub_client::config::Config;
use hub_client::database::apply_migrations;
use hub_client::state::AppState;

// ---------------------------------------------------------------------------
// Harness — config, clés RSA/JWKS/tokens (patterns test_items.rs)
// ---------------------------------------------------------------------------

pub fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Config déterministe : Hub simulé (wiremock), POSTGRES_HOST non résolvable
/// (pool paresseux) — le pool réel vient de `fresh_pool(db.url)`.
pub fn test_config(server: &MockServer) -> BTreeMap<String, String> {
    let uri = server.uri();
    let rest = uri.strip_prefix("http://").expect("uri http://");
    let (host, port) = rest.rsplit_once(':').expect("host:port");
    map(&[
        ("APP_SLUG", "mon-app"),
        ("APP_NAME", "GED"),
        ("APP_SOCLE_TARGET", "2.36.1"),
        ("HUB_INTERNAL_HOST", host),
        ("HUB_API_PORT", port),
        ("HUB_HOST", "10.0.0.1"),
        ("APP_HOST", "10.0.0.42"),
        ("POSTGRES_HOST", "postgres.invalid"),
        ("API_PORT", "9045"),
        ("FRONTEND_PORT", "4250"),
        // Storage des documents en tmpdir par défaut — surchargé au besoin
        // (Task 7) via `cfg_map.insert("UPLOADS_DIR", …)`.
        ("UPLOADS_DIR", "/tmp/ged-am-tests/uploads"),
    ])
}

pub fn generate_key() -> RsaPrivateKey {
    let mut rng = rand::thread_rng();
    RsaPrivateKey::new(&mut rng, 2048).expect("clé RSA 2048 de test")
}

pub fn encode_token(key: &RsaPrivateKey, kid: &str, claims: Value) -> String {
    let pem = key.to_pkcs1_pem(LineEnding::LF).expect("PEM PKCS#1");
    let encoding =
        jsonwebtoken::EncodingKey::from_rsa_pem(pem.as_bytes()).expect("encoding key RSA");
    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
    header.kid = Some(kid.to_string());
    jsonwebtoken::encode(&header, &claims, &encoding).expect("encodage JWT")
}

/// JWT Hub de test : rôle de l'app porté par la claim `apps.{APP_SLUG}`
/// (lecture hub-client `RoleGuard` → `get_app_role_level(APP_SLUG)`).
/// Rôles : viewer | user | manager | admin (hiérarchie RoleLevel).
pub fn token_for(key: &RsaPrivateKey, sub: &str, role: &str) -> String {
    let now = chrono::Utc::now().timestamp();
    encode_token(
        key,
        "kid-test",
        json!({
            "sub": sub,
            "apps": {"mon-app": role},
            "type": "user",
            "exp": now + 600,
            "iat": now,
            "jti": "t1",
            "roles": [],
        }),
    )
}

pub async fn serve(router: Router, req: Request<Body>) -> (StatusCode, Value) {
    let response = router.oneshot(req).await.expect("réponse in-process");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1_048_576)
        .await
        .expect("corps lisible");
    let json = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    };
    (status, json)
}

pub fn request(method: &str, uri: &str, token: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    match body {
        Some(value) => builder
            .header("content-type", "application/json")
            .body(Body::from(value.to_string()))
            .expect("requête JSON"),
        None => builder.body(Body::empty()).expect("requête"),
    }
}

// ---------------------------------------------------------------------------
// Multipart (Task 7) — construction minimale, boundary fixe en test
// ---------------------------------------------------------------------------

/// Boundary fixe (les tests n'ont aucun risque de collision de contenu).
pub const MULTIPART_BOUNDARY: &str = "gedamtestboundary42";

/// Partie d'un corps multipart/FormData : fichier (`filename` + content-type)
/// ou champ texte.
pub struct MpPart {
    pub name: String,
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub bytes: Vec<u8>,
}

/// Partie fichier du champ `files` (1 par fichier — convention Task 7).
pub fn file_part(
    name: &str,
    filename: &str,
    content_type: &str,
    bytes: impl Into<Vec<u8>>,
) -> MpPart {
    MpPart {
        name: name.to_string(),
        filename: Some(filename.to_string()),
        content_type: Some(content_type.to_string()),
        bytes: bytes.into(),
    }
}

/// Champ texte du formulaire (ext_id, type_id, dates, notes, titre…).
pub fn text_part(name: &str, value: &str) -> MpPart {
    MpPart {
        name: name.to_string(),
        filename: None,
        content_type: None,
        bytes: value.as_bytes().to_vec(),
    }
}

/// Requête POST multipart/FormData, corps construit à la main (style multer) —
/// même shape que ce que produirait un navigateur (`FormData` JS).
/// `token: None` → aucune entête Authorization (401 sans token).
pub fn multipart_request(uri: &str, token: Option<&str>, parts: &[MpPart]) -> Request<Body> {
    let mut body: Vec<u8> = Vec::new();
    for part in parts {
        body.extend_from_slice(format!("--{}\r\n", MULTIPART_BOUNDARY).as_bytes());
        match (&part.filename, &part.content_type) {
            (Some(filename), Some(ct)) => {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\n",
                        part.name, filename
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(format!("Content-Type: {ct}\r\n").as_bytes());
            }
            (Some(filename), None) => {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\n",
                        part.name, filename
                    )
                    .as_bytes(),
                );
            }
            _ => {
                body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{}\"\r\n", part.name)
                        .as_bytes(),
                );
            }
        }
        body.extend_from_slice(b"\r\n");
        body.extend_from_slice(&part.bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{}--\r\n", MULTIPART_BOUNDARY).as_bytes());

    let mut builder = Request::builder().method("POST").uri(uri).header(
        "content-type",
        format!("multipart/form-data; boundary={MULTIPART_BOUNDARY}"),
    );
    if let Some(token) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    builder.body(Body::from(body)).expect("requête multipart")
}

/// Variante avec headers additionnels (design 2026-12-20-ged-phase2 :
/// `X-App-Slug` de l'app déposante) — mêmes règles que [`multipart_request`].
pub fn multipart_request_with_headers(
    uri: &str,
    token: Option<&str>,
    parts: &[MpPart],
    extra: &[(&str, &str)],
) -> Request<Body> {
    let mut req = multipart_request(uri, token, parts);
    for (name, value) in extra {
        req.headers_mut().insert(
            axum::http::HeaderName::from_bytes(name.as_bytes()).expect("header name valide"),
            axum::http::HeaderValue::from_str(value).expect("header value valide"),
        );
    }
    req
}

/// Variante de [`serve`] pour les réponses binaires (download Task 7) :
/// statut + headers + octets bruts (pas de parse JSON).
pub async fn serve_raw(
    router: Router,
    req: Request<Body>,
) -> (StatusCode, axum::http::HeaderMap, axum::body::Bytes) {
    let response = router.oneshot(req).await.expect("réponse in-process");
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), 8_388_608)
        .await
        .expect("corps lisible");
    (status, headers, body)
}

/// State de test : JWKS servis par le serveur simulé, cache JWKS en tmpdir
/// (convention G3 : initialize peut écrire son cache — jamais dans le repo).
pub async fn state_with_jwks(
    server: &MockServer,
    pool: PgPool,
    key: &RsaPrivateKey,
    cfg_map: BTreeMap<String, String>,
) -> Arc<AppState> {
    let registry_storage = tempfile::tempdir().expect("tmpdir registry").keep();
    state_with_jwks_isolated(server, pool, key, cfg_map, registry_storage).await
}

/// State de test avec storage du registry redirigé (Task 9 : le register
/// M2M écrit `.hub_credentials` + lock — en tempdir, aucun état résiduel
/// partagé entre runs, parité `AppState::with_pool_isolated`).
pub async fn state_with_jwks_isolated(
    server: &MockServer,
    pool: PgPool,
    key: &RsaPrivateKey,
    cfg_map: BTreeMap<String, String>,
    registry_storage: PathBuf,
) -> Arc<AppState> {
    let public = RsaPublicKey::from(key);
    let jwks = json!({
        "keys": [{
            "kty": "RSA",
            "use": "sig",
            "alg": "RS256",
            "kid": "kid-test",
            "n": B64.encode(public.n().to_bytes_be()),
            "e": B64.encode(public.e().to_bytes_be()),
        }]
    });
    Mock::given(method("GET"))
        .and(path("/api/auth/.well-known/jwks.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(jwks))
        .mount(server)
        .await;
    let cfg = Arc::new(Config::from_map(&cfg_map));
    let cache = tempfile::tempdir().expect("tmpdir").keep();
    let state = AppState::with_pool_isolated(cfg, pool, registry_storage, cache.join("jwks.json"));
    state.auth.initialize().await.ok();
    state
}

/// Routes HUB simulées pour le M2M sortant (Task 9) : register (200 +
/// credentials), mint `client_credentials` (200 + access_token — sans
/// `expires_at` le fallback socle 28 min s'applique) et discovery listant
/// les services demandés — `ft_uri` : file-transfert (Task 9), `pm` :
/// proxy-metier (Task 2, plan 2026-11-22-ged-identities-ged-am ; l'entrée
/// n'est ajoutée à la réponse discover QUE si `Some`). 2e/3e wiremock =
/// faux service. Clé `services` acceptée par le discover hub-client
/// (parité : shared_services | services | apps).
pub async fn mount_hub_m2m(server: &MockServer, ft_uri: Option<&str>, pm: Option<&str>) {
    mount_hub_core(server).await;
    let mut services: Vec<Value> = Vec::new();
    if let Some(ft_uri) = ft_uri {
        services.push(json!({
            "slug": "file-transfert",
            "name": "FileTransfert",
            "api_url": ft_uri,
            "is_shared": true,
            "is_healthy": true,
        }));
    }
    if let Some(pm) = pm {
        services.push(json!({
            "slug": "proxy-metier",
            "name": "Proxy Métier",
            "api_url": pm,
            "is_shared": true,
            "is_healthy": true,
        }));
    }
    mount_discovery(server, services).await;
}

/// Montre register + token + discovery pour UN service partagé quelconque
/// (v0.4 bascule doc-ia : `mount_hub_m2m_service(&hub, "doc-ia", "Doc IA",
/// &uri)`). Auto-suffisant : registre + token + discovery du seul service.
pub async fn mount_hub_m2m_service(server: &MockServer, slug: &str, name: &str, service_uri: &str) {
    mount_hub_discovery(server, vec![service_entry(slug, name, service_uri)]).await;
}

/// Entrée de découverte (slug/name/api_url/is_shared/is_healthy).
fn service_entry(slug: &str, name: &str, service_uri: &str) -> Value {
    json!({
        "slug": slug,
        "name": name,
        "api_url": service_uri,
        "is_shared": true,
        "is_healthy": true,
    })
}

/// Discovery avec PLUSIEURS services partagés en UNE réponse (phase 2 :
/// doc-ia + app déposante `inv-si` dans le même Hub simulé — deux appels
/// de `mount_hub_m2m_service` créeraient deux mocks discovery concurrents,
/// le premier monté gagnant).
pub async fn mount_hub_discovery(server: &MockServer, services: Vec<Value>) {
    mount_hub_core(server).await;
    mount_discovery(server, services).await;
}

/// Variante directe multi-services (tuples slug/name/api_url).
pub async fn mount_hub_m2m_services(server: &MockServer, services: &[(&str, &str, &str)]) {
    let list: Vec<Value> = services
        .iter()
        .map(|(slug, name, uri)| service_entry(slug, name, uri))
        .collect();
    mount_hub_discovery(server, list).await;
}

/// PDF valide SANS couche texte (page avec un seul tracé vectoriel) —
/// pdftotext exit 0 avec < 20 caractères = « scan détecté » (lecture
/// unique T1). Validé hôte 2026-12-20 (pdftotext renvoie ~1 caractère).
pub fn scan_pdf() -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    out.extend_from_slice(
        b"1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
          2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
          3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >> endobj\n\
          4 0 obj << /Length 30 >> stream\n\
          1 w 10 10 m 100 100 l S\n\
          endstream endobj\n\
          trailer << /Root 1 0 R /Size 5 >>\n\
          %%EOF\n",
    );
    out
}

/// Core du stub Hub : register (credentials factices) + token M2M.
async fn mount_hub_core(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/api/apps/register"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "is_new": true,
            "credentials": {"client_id": "cid-test", "client_secret": "secret-test"},
        })))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/auth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "m2m-test-token",
        })))
        .mount(server)
        .await;
}

/// Discovery avec la liste de services donnée (chaque Value doit porter
/// slug/name/api_url/is_shared/is_healthy).
async fn mount_discovery(server: &MockServer, services: Vec<Value>) {
    Mock::given(method("GET"))
        .and(path("/api/apps/discover"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "services": services,
        })))
        .mount(server)
        .await;
}

/// Router complet de l'app (socle core/backup + métier GED) — mêmes
/// assemblage et settings que main.rs. Deux variantes (miroir
/// `state_with_jwks`/`_isolated`) : les tests n'exerçant PAS Meili/settings
/// utilisent [`app_router`] (défauts purs) ; ceux qui mockent Meili par
/// test (`MEILI_URL` du wiremock dans cfg_map) utilisent
/// [`app_router_with_ged`] avec les MÊMES settings que leur state.
pub fn app_router(state: Arc<AppState>) -> Router {
    app_router_with_ged(state, Arc::new(GedSettings::defaults()))
}

/// Variante settings explicites (Task 7b) : `ged_router` branchera
/// `Extension(ged)` sur le sous-arbre métier — les handlers lisent les
/// MÊMES valeurs que `state.cfg` ex-portait (ex. MEILI_URL du mock).
pub fn app_router_with_ged(state: Arc<AppState>, ged: Arc<GedSettings>) -> Router {
    create_router(state.clone(), ged_router(state, ged))
}

// ---------------------------------------------------------------------------
// Meilisearch simulé + extraction (Task 7, plan 2026-11-22-ged-am-v2)
// ---------------------------------------------------------------------------

/// Base Meilisearch simulée (Task 7) : endpoints « neutres » montés pour
/// TOUS les tests — health, création d'index, settings. Les mocks testés
/// (search / push / delete — capture ou panne) sont montés par chaque test
/// SUR CE MÊME serveur : aucun chevauchement de matchers avec ces mounts.
pub async fn mount_meili(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/health"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "status": "available" })))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/indexes"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "taskUid": 0 })))
        .mount(server)
        .await;
    // PATCH (pas PUT) : Meilisearch v1.13.3 a retiré PUT settings (405) —
    // miroir de MeiliClient::ensure_settings.
    Mock::given(method("PATCH"))
        .and(path("/indexes/documents/settings"))
        .respond_with(ResponseTemplate::new(204))
        .mount(server)
        .await;
}

/// Corps JSON des requêtes reçues par le serveur simulé pour (méthode,
/// chemin exact) — filtre le bruit (JWKS, health…) et parse les bodies.
pub async fn received_json(server: &MockServer, verb: &str, route: &str) -> Vec<Value> {
    let requests = server.received_requests().await.unwrap_or_default();
    requests
        .iter()
        .filter(|req| req.method.as_str() == verb && req.url.path() == route)
        .filter_map(|req| serde_json::from_slice(&req.body).ok())
        .collect()
}

/// Nombre de requêtes reçues pour (méthode, chemin exact) — SANS parse du
/// corps (une requête sans body — DELETE — n'est pas du JSON).
pub async fn received_count(server: &MockServer, verb: &str, route: &str) -> usize {
    let requests = server.received_requests().await.unwrap_or_default();
    requests
        .iter()
        .filter(|req| req.method.as_str() == verb && req.url.path() == route)
        .count()
}

/// Binaire présent sur l'hôte ? — tests d'extraction réelle (Tasks 6-7) :
/// skip gracieux si poppler/tesseract absents (rejeu in-container via
/// verify-feature, paquets installés par le Dockerfile).
pub fn has_bin(bin: &str) -> bool {
    std::process::Command::new("which")
        .arg(bin)
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

/// PDF minimal VALIDE (catalog, page, contenu texte, Helvetica, xref avec
/// offsets calculés) — suffisant pour pdftotext (texte ASCII dans un objet
/// /Contents). Partagé test_worker (extraction) / test_search (sync).
pub fn minimal_pdf(text: &str) -> Vec<u8> {
    let stream = format!("BT /F1 18 Tf 72 720 Td ({text}) Tj ET\n");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
         /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref_pos = out.len();
    out.extend(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend(b"0000000000 65535 f \n");
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

// ---------------------------------------------------------------------------
// Harness DB — même base jetable que le squelette
// ---------------------------------------------------------------------------

pub struct TestDb {
    pub url: String,
    pub name: String,
}

pub fn swap_dbname(url: &str, dbname: &str) -> String {
    let (core, query) = match url.split_once('?') {
        Some((c, q)) => (c, Some(q)),
        None => (url, None),
    };
    let base = core.rsplit_once('/').map(|(b, _)| b).unwrap_or(core);
    match query {
        Some(q) => format!("{base}/{dbname}?{q}"),
        None => format!("{base}/{dbname}"),
    }
}

pub fn base_url() -> String {
    std::env::var("DATABASE_URL")
        .or_else(|_| std::env::var("HUB_TEST_DATABASE_URL"))
        .unwrap_or_default()
}

/// Habilitations domaines d'un sub (cloisonnement RH / Social v2,
/// Task 3) — INSERT `user_domains` (idempotent). Les tokens admin/service
/// restent en bypass : aucune ligne à leur sub. Les tests v1 dont les
/// fixtures attendent une visibilité complète passent par
/// `grant_domains(pool, sub, &["rh", "medicosocial"])`.
pub async fn grant_domains(pool: &PgPool, sub: &str, domains: &[&str]) {
    for domain in domains {
        sqlx::query(
            "INSERT INTO user_domains (sub, domain) VALUES ($1, $2) \
             ON CONFLICT (sub, domain) DO NOTHING",
        )
        .bind(sub)
        .bind(domain)
        .execute(pool)
        .await
        .expect("INSERT user_domains");
    }
}

/// Base PostgreSQL jetable ; `None` → skip gracieux (DB absente/injoignable).
pub async fn setup_test_db() -> Option<TestDb> {
    let base = base_url();
    if base.is_empty() {
        eprintln!("⏭️ SKIP test ged-am : DATABASE_URL absent");
        return None;
    }
    let admin = match PgPool::connect(&base).await {
        Ok(pool) => pool,
        Err(err) => {
            eprintln!("⏭️ SKIP test ged-am : DATABASE_URL injoignable ({err})");
            return None;
        }
    };
    let name = format!(
        "ged_am_test_{}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    );
    if let Err(err) = sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
    {
        eprintln!("⏭️ SKIP test ged-am : CREATE DATABASE impossible ({err})");
        admin.close().await;
        return None;
    }
    admin.close().await;
    Some(TestDb {
        url: swap_dbname(&base, &name),
        name,
    })
}

pub async fn fresh_pool(url: &str) -> PgPool {
    PgPool::connect(url).await.expect("pool de test")
}

/// Migrations de l'app (001 GED) + crate socle embarquée (090+ outbox) —
/// dossiers FUSIONNÉS, hub-client embarqué dans backend/ (≠ squelette).
pub async fn apply_app_migrations(pool: &PgPool) {
    let crate_migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("hub-client/migrations");
    let app_migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    apply_migrations(pool, vec![crate_migrations, app_migrations])
        .await
        .expect("migrations app + crate");
}

pub async fn teardown_db(name: &str) {
    let admin = PgPool::connect(&swap_dbname(&base_url(), "postgres"))
        .await
        .expect("admin reconnect");
    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
        .execute(&admin)
        .await;
    admin.close().await;
}
