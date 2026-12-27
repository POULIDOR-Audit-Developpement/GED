// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests du partage externe FileTransfert (Task 9, plan 2026-11-20-ged-am)
//! — spec GED §7 (M2M sortant, X-App-Slug, flux `ged-share`).
//!
//! Pinés (Review Focus 4 du plan) :
//! - `POST /api/documents/{id}/share-ft` (manager) : push multipart
//!   **champ `file`** vers `{api_url}/api/dispatch/m2m/flux/{flux_id}/push`
//!   avec headers `Authorization: Bearer <m2m>`, `X-Slug: file-transfert`,
//!   `X-App-Slug` (slug de la config) → 201 + ligne `ft_shares`
//!   (status queued, transfer_id de la réponse FT) ;
//! - **FT down/500 → 503 « FileTransfert injoignable » et AUCUNE ligne
//!   écrite** (document + fichier intacts) ;
//! - `GET /api/ft-shares?document_id=` (user) : historique par document ;
//! - `GET /api/ft/flux` (manager) : proxy JSON, réponse FT passée telle
//!   quelle ;
//! - document absent/soft-deleted → 404 « Document introuvable », aucun
//!   appel FT.
//!
//! Harness : wiremock HUB exposant `/api/apps/register`, `/api/auth/token`
//! et `/api/apps/discover` (file-transfert listé, api_url = SECOND wiremock
//! = faux FT qui capture la requête). Storage du registry en tempdir
//! (`.hub_credentials` jamais dans le repo). Skip gracieux sans DB.

mod common;

use std::sync::Arc;

use common::{
    app_router, apply_app_migrations, encode_token, file_part, fresh_pool, grant_domains,
    multipart_request, request, serve, serve_raw, setup_test_db, state_with_jwks_isolated,
    teardown_db, test_config, text_part, MpPart,
};
use hub_client::state::AppState;
use rsa::RsaPrivateKey;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// id du type seedé `contrat` (both) — migration 001.
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

/// ids de flux FileTransfert des tests — le contrat RÉEL expose des id UUID
/// EN CHAÎNE (dispatch_flux.id VARCHAR(36) côté hubfiletransfert) : le fix
/// flux_id i64 → String (Task 12) aligne le handler GED sur ce contrat.
const FLUX_ID: &str = "3f6c1a2e-1c11-4f0e-9d1a-5f2e0000abcd";
const FLUX_ID_2: &str = "5b9d2f41-77aa-4c02-8e55-9a1b0000ef12";

/// Chemin du push dispatch côté FileTransfert (contrat M2M, spec §7).
fn push_path(flux_id: &str) -> String {
    format!("/api/dispatch/m2m/flux/{flux_id}/push")
}

/// Contexte de test : router + state + tokens + DB jetable + hub/FT wiremock.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    key: RsaPrivateKey,
    manager: String,
    admin: String,
    service: String,
    user: String,
    /// Gardé en vie pour la durée du test seulement (le chemin est câblé
    /// dans UPLOADS_DIR au montage) — jamais lu après construction.
    _uploads: tempfile::TempDir,
    db_name: String,
    /// Wiremock HUB gardé en vie (l'AppState pointe sur son URI) — jamais
    /// lu après construction.
    _hub: MockServer,
    ft: MockServer,
}

impl Ctx {
    /// Token d'un sub/rôle arbitraire (habilitations en BASE via
    /// `common::grant_domains`).
    fn token_for(&self, sub: &str, role: &str) -> String {
        common::token_for(&self.key, sub, role)
    }

    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// Montage complet : DB jetable + HUB simulé (JWKS + register + token +
/// discover → file-transfert pointe sur le faux FT) + router de l'app.
/// `None` → DB absente (skip gracieux).
async fn mount() -> Option<Ctx> {
    let db = setup_test_db().await?;
    let hub = MockServer::start().await;
    let ft = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let uploads = tempfile::tempdir().expect("tempdir uploads");
    let registry_storage = tempfile::tempdir().expect("tempdir registry").keep();
    let mut cfg = test_config(&hub);
    cfg.insert(
        "UPLOADS_DIR".to_string(),
        uploads.path().to_string_lossy().to_string(),
    );
    common::mount_hub_m2m(&hub, Some(&ft.uri()), None).await;
    let state = state_with_jwks_isolated(&hub, pool, &key, cfg, registry_storage).await;
    // Cloisonnement v2 (Task 3) : fixtures v1 en visibilité complète.
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    // Review B : admin (bypass rôle) + service (bypass is_service_account)
    // pour les pins ft_shares hors domaine.
    let admin = common::token_for(&key, "root", "admin");
    let service = encode_token(
        &key,
        "kid-test",
        json!({
            "sub": "svc",
            "apps": {"mon-app": "manager"},
            "type": "service",
            "exp": chrono::Utc::now().timestamp() + 600,
            "iat": chrono::Utc::now().timestamp(),
            "jti": "t-svc",
            "roles": [],
        }),
    );
    Some(Ctx {
        router: app_router(state.clone()),
        state,
        key,
        manager,
        admin,
        service,
        user,
        _uploads: uploads,
        db_name: db.name,
        _hub: hub,
        ft,
    })
}

/// Monte le faux FT : push du flux → 201 {transfer_id} (ou {id} si
/// `id_field`).
async fn mock_ft_push(ctx: &Ctx, flux_id: &str, body: Value) {
    Mock::given(method("POST"))
        .and(path(push_path(flux_id)))
        .respond_with(ResponseTemplate::new(201).set_body_json(body))
        .mount(&ctx.ft)
        .await;
}

/// Seed direct d'une fiche client LOCALE `persons` (design 2026-12-02 :
/// l'upload résout l'identité par lecture locale — ce harness n'expose
/// AUCUN service M2M). Retourne l'ext_id ('42' = id de la fiche).
async fn seed_client(ctx: &Ctx, nom: &str) -> String {
    sqlx::query(
        "INSERT INTO persons (id, kind, nom, prenom) \
         VALUES ('42', 'client', $1, 'Bernard') \
         ON CONFLICT (id) \
         DO UPDATE SET nom = EXCLUDED.nom, updated_at = NOW()",
    )
    .bind(nom)
    .execute(&ctx.state.pool)
    .await
    .expect("seed persons");
    "42".to_string()
}

/// Upload un document (contrat sur une identité externe client) et retourne
/// son id. Le contenu est dérivé du nom de fichier : deux dépôts ne
/// partagent JAMAIS le même sha256 (dédoublonnage 409, Task 4 v2).
async fn upload_document(ctx: &Ctx, ext_id: &str, filename: &str) -> String {
    let content = format!("%PDF-1.4 contrat de test ({filename})").into_bytes();
    let parts: Vec<MpPart> = vec![
        file_part("files", filename, "application/pdf", content),
        text_part("ext_kind", "client"),
        text_part("ext_id", ext_id),
        text_part("type_id", SEED_CONTRAT),
        text_part("date_fin", "2027-06-30"),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "prérequis upload : {body}");
    body["items"][0]["id"].as_str().unwrap().to_string()
}

/// POST share-ft → (status, body).
async fn share_ft(
    ctx: &Ctx,
    doc_id: &str,
    token: Option<&str>,
    flux_id: &str,
) -> (axum::http::StatusCode, Value) {
    serve(
        ctx.router.clone(),
        request(
            "POST",
            &format!("/api/documents/{doc_id}/share-ft"),
            token,
            Some(json!({"flux_id": flux_id, "destination_label": "NAS partenaire"})),
        ),
    )
    .await
}

/// GET refresh du suivi d'un partage → (status, body).
async fn refresh_ft(
    ctx: &Ctx,
    share_id: &str,
    token: Option<&str>,
) -> (axum::http::StatusCode, Value) {
    serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/ft-shares/{share_id}/refresh"),
            token,
            None,
        ),
    )
    .await
}

/// Chemin du transfert dispatch côté FileTransfert (contrat M2M, spec §7 —
/// même famille que le push).
fn transfer_path(transfer_id: &str) -> String {
    format!("/api/dispatch/m2m/transfers/{transfer_id}")
}

/// Montage du GET statut d'un transfert sur le faux FT.
async fn mock_ft_transfer(ctx: &Ctx, transfer_id: &str, status: u16, body: Value) {
    Mock::given(method("GET"))
        .and(path(transfer_path(transfer_id)))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(&ctx.ft)
        .await;
}

/// Lecture directe du statut d'une ligne ft_shares (contrôle DB).
async fn share_status(ctx: &Ctx, share_id: &str) -> String {
    let (status,): (String,) = sqlx::query_as("SELECT status FROM ft_shares WHERE id = $1")
        .bind(share_id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("ligne ft_shares");
    status
}

/// Requêtes capturées par le faux FT sur un chemin donné.
async fn ft_requests_at(ctx: &Ctx, route: &str) -> Vec<wiremock::Request> {
    ctx.ft
        .received_requests()
        .await
        .expect("requêtes FT enregistrées")
        .into_iter()
        .filter(|r| r.url.path() == route)
        .collect()
}

/// count(*) de ft_shares (lecture directe DB — Review Focus 4).
async fn count_ft_shares(ctx: &Ctx) -> i64 {
    let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM ft_shares")
        .fetch_one(&ctx.state.pool)
        .await
        .expect("count ft_shares");
    count
}

// ---------------------------------------------------------------------------
// Push multipart — 201 + traçabilité ft_shares (Review Focus 4 côté succès)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn share_document_pushes_multipart() {
    let Some(ctx) = mount().await else { return };
    mock_ft_push(&ctx, FLUX_ID, json!({"transfer_id": "t-123"})).await;

    // 401 sans token (byte-exact hub-client), 403 user (écriture = manager).
    let (status, body) =
        share_ft(&ctx, "00000000-0000-0000-0000-000000000000", None, FLUX_ID).await;
    assert_eq!(status, 401, "{body}");
    assert_eq!(body["detail"], "Token d'authentification requis", "{body}");

    let ext_id = seed_client(&ctx, "Dupont").await;
    let doc_id = upload_document(&ctx, &ext_id, "contrat-dupont.pdf").await;

    let (status, body) = share_ft(&ctx, &doc_id, Some(&ctx.user), FLUX_ID).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: manager, Actuel: user"}),
        "{body}"
    );

    // Partage manager → 201 {share_id, transfer_id, status}.
    let (status, body) = share_ft(&ctx, &doc_id, Some(&ctx.manager), FLUX_ID).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["transfer_id"], "t-123", "{body}");
    assert_eq!(body["status"], "queued", "{body}");
    assert!(body["share_id"].is_string(), "share_id attendu : {body}");

    // Requête capturée par le faux FT : UN push, multipart champ `file`
    // (octets + filename), headers du contrat M2M.
    let reqs = ft_requests_at(&ctx, &push_path(FLUX_ID)).await;
    assert_eq!(reqs.len(), 1, "UN seul push : {}", reqs.len());
    let req = &reqs[0];
    let auth = req
        .headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .expect("Authorization présent");
    assert!(
        auth.starts_with("Bearer ") && auth.len() > "Bearer ".len(),
        "Bearer non vide : {auth:?}"
    );
    assert_eq!(
        req.headers.get("x-slug").and_then(|v| v.to_str().ok()),
        Some("file-transfert"),
        "X-Slug cible"
    );
    let app_slug = req
        .headers
        .get("x-app-slug")
        .and_then(|v| v.to_str().ok())
        .expect("X-App-Slug présent");
    assert!(!app_slug.is_empty(), "X-App-Slug non vide");
    let body_text = String::from_utf8_lossy(&req.body);
    assert!(
        body_text.contains("name=\"file\""),
        "champ multipart `file` requis : {body_text}"
    );
    assert!(
        body_text.contains("filename=\"contrat-dupont.pdf\""),
        "filename transporté : {body_text}"
    );
    assert!(
        body_text.contains("%PDF-1.4"),
        "octets du fichier : {body_text}"
    );

    // Traçabilité : UNE ligne ft_shares (queued, t-123, partagé par « chef »).
    assert_eq!(count_ft_shares(&ctx).await, 1);
    let row: (String, Option<String>, String, String, Option<String>) = sqlx::query_as(
        "SELECT destination_label, transfer_id, status, shared_by, document_id \
         FROM ft_shares WHERE document_id = $1",
    )
    .bind(&doc_id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("ligne ft_shares");
    assert_eq!(row.0, "NAS partenaire");
    assert_eq!(row.1.as_deref(), Some("t-123"));
    assert_eq!(row.2, "queued");
    assert_eq!(row.3, "chef");
    assert_eq!(row.4.as_deref(), Some(doc_id.as_str()));

    // Le document reste intact (téléchargeable, octets identiques).
    let (status, _, bytes) = serve_raw(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{doc_id}/download"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        bytes.as_ref(),
        b"%PDF-1.4 contrat de test (contrat-dupont.pdf)"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// FT down → 503, AUCUNE ligne écrite (Review Focus 4)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn share_ft_down_503_no_row() {
    let Some(ctx) = mount().await else { return };
    // FT répond 500 sur le push.
    Mock::given(method("POST"))
        .and(path(push_path(FLUX_ID)))
        .respond_with(ResponseTemplate::new(500))
        .mount(&ctx.ft)
        .await;

    let ext_id = seed_client(&ctx, "Martin").await;
    let doc_id = upload_document(&ctx, &ext_id, "contrat-martin.pdf").await;

    let (status, body) = share_ft(&ctx, &doc_id, Some(&ctx.manager), FLUX_ID).await;
    assert_eq!(status, 503, "{body}");
    assert_eq!(
        body,
        json!({"detail": "FileTransfert injoignable"}),
        "{body}"
    );

    // AUCUNE ligne orpheline (Review Focus 4) — document intact.
    assert_eq!(count_ft_shares(&ctx).await, 0, "aucune ligne ft_shares");
    let (status, _, bytes) = serve_raw(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{doc_id}/download"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "document intact");
    assert_eq!(
        bytes.as_ref(),
        b"%PDF-1.4 contrat de test (contrat-martin.pdf)"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Historique par document — shape exacte, fallback transfer_id via « id »
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ft_shares_listed_by_document() {
    let Some(ctx) = mount().await else { return };
    // Deux flux : le push du doc2 répond « id » (fallback contrat plan).
    mock_ft_push(&ctx, FLUX_ID, json!({"transfer_id": "t-123"})).await;
    mock_ft_push(&ctx, FLUX_ID_2, json!({"id": "t-999"})).await;

    let ext_id = seed_client(&ctx, "Rossi").await;
    let doc1 = upload_document(&ctx, &ext_id, "contrat-1.pdf").await;
    let doc2 = upload_document(&ctx, &ext_id, "contrat-2.pdf").await;

    // 401 sans token sur la lecture aussi.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/ft-shares?document_id={doc1}"),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(status, 401, "{body}");
    assert_eq!(body["detail"], "Token d'authentification requis", "{body}");

    let (status, _) = share_ft(&ctx, &doc1, Some(&ctx.manager), FLUX_ID).await;
    assert_eq!(status, 201);
    let (status, _) = share_ft(&ctx, &doc2, Some(&ctx.manager), FLUX_ID_2).await;
    assert_eq!(status, 201);

    // Historique du doc1 (user) : UNE ligne, shape exacte à 7 clés.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/ft-shares?document_id={doc1}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let items = body.as_array().expect("tableau nu : {body}");
    assert_eq!(items.len(), 1, "{body}");
    let share = &items[0];
    let mut keys: Vec<&str> = share
        .as_object()
        .expect("objet")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "created_at",
            "destination_label",
            "document_id",
            "id",
            "shared_by",
            "status",
            "transfer_id",
        ],
        "shape ft_share exacte : {share}"
    );
    assert_eq!(share["document_id"], doc1);
    assert_eq!(share["transfer_id"], "t-123");
    assert_eq!(share["status"], "queued");
    assert_eq!(share["destination_label"], "NAS partenaire");
    assert_eq!(share["shared_by"], "chef");

    // Filtre par document : doc2 porte le fallback « id » → t-999.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/ft-shares?document_id={doc2}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let items = body.as_array().expect("tableau nu : {body}");
    assert_eq!(items.len(), 1, "{body}");
    assert_eq!(
        items[0]["transfer_id"], "t-999",
        "fallback champ « id » : {body}"
    );

    // Sans filtre : les 2 lignes.
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/ft-shares", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body.as_array().expect("tableau nu").len(), 2, "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Proxy flux — GET /api/ft/flux (manager), réponse FT passée telle quelle
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ft_flux_proxied() {
    let Some(ctx) = mount().await else { return };
    let flux_body = json!({"flux": [{"id": 7, "label": "ged-share", "destinations": ["NAS"]}]});
    Mock::given(method("GET"))
        .and(path("/api/dispatch/m2m/flux"))
        .respond_with(ResponseTemplate::new(200).set_body_json(flux_body.clone()))
        .mount(&ctx.ft)
        .await;

    // 401 sans token, 403 user (réservé manager).
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/ft/flux", None, None),
    )
    .await;
    assert_eq!(status, 401, "{body}");
    assert_eq!(body["detail"], "Token d'authentification requis", "{body}");
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/ft/flux", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: manager, Actuel: user"}),
        "{body}"
    );

    // Manager : le JSON FT est passé TEL QUEL.
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/ft/flux", Some(&ctx.manager), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, flux_body, "réponse FT intacte : {body}");

    // Headers du contrat M2M sur le proxy.
    let reqs: Vec<wiremock::Request> = ctx
        .ft
        .received_requests()
        .await
        .expect("requêtes FT")
        .into_iter()
        .filter(|r| r.url.path() == "/api/dispatch/m2m/flux")
        .collect();
    assert_eq!(reqs.len(), 1);
    let req = &reqs[0];
    assert_eq!(
        req.headers.get("x-slug").and_then(|v| v.to_str().ok()),
        Some("file-transfert")
    );
    let app_slug = req
        .headers
        .get("x-app-slug")
        .and_then(|v| v.to_str().ok())
        .expect("X-App-Slug présent");
    assert!(!app_slug.is_empty());

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Document absent ou soft-deleted → 404, AUCUN appel FT
// ---------------------------------------------------------------------------

#[tokio::test]
async fn share_ft_document_deleted_404() {
    let Some(ctx) = mount().await else { return };
    mock_ft_push(&ctx, FLUX_ID, json!({"transfer_id": "t-123"})).await;

    let ext_id = seed_client(&ctx, "Bernard").await;
    let doc_id = upload_document(&ctx, &ext_id, "contrat-bernard.pdf").await;

    // Document inconnu → 404.
    let (status, body) = share_ft(
        &ctx,
        "00000000-0000-0000-0000-000000000000",
        Some(&ctx.manager),
        FLUX_ID,
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body, json!({"detail": "Document introuvable"}), "{body}");

    // Document soft-deleted → 404.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = share_ft(&ctx, &doc_id, Some(&ctx.manager), FLUX_ID).await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body, json!({"detail": "Document introuvable"}), "{body}");

    // AUCUN push parti (404 décidé AVANT l'appel FT) ni ligne écrite.
    let reqs = ft_requests_at(&ctx, &push_path(FLUX_ID)).await;
    assert!(reqs.is_empty(), "aucun push sur 404 : {}", reqs.len());
    assert_eq!(count_ft_shares(&ctx).await, 0);

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Refresh du suivi (spec §7, FIX I-2) — GET /api/ft-shares/{id}/refresh :
// interroge le statut M2M du transfert côté FileTransfert et met à jour la
// ligne ft_shares. FT down/4xx/5xx/contrat inattendu → 503 SANS modifier
// la ligne (statut « queued » conservé à vie sinon).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn refresh_updates_status() {
    let Some(ctx) = mount().await else { return };
    mock_ft_push(&ctx, FLUX_ID, json!({"transfer_id": "t-123"})).await;
    // Le faux FT expose le suivi du transfert t-123 → « sent ».
    mock_ft_transfer(&ctx, "t-123", 200, json!({"status": "sent"})).await;

    let ext_id = seed_client(&ctx, "Dupont").await;
    let doc_id = upload_document(&ctx, &ext_id, "contrat-dupont.pdf").await;
    let (status, body) = share_ft(&ctx, &doc_id, Some(&ctx.manager), FLUX_ID).await;
    assert_eq!(status, 201, "{body}");
    let share_id = body["share_id"].as_str().unwrap().to_string();

    // Gates byte-exact (écriture = manager) : 401 sans token, 403 user.
    let (status, body) = refresh_ft(&ctx, &share_id, None).await;
    assert_eq!(status, 401, "{body}");
    assert_eq!(body["detail"], "Token d'authentification requis", "{body}");
    let (status, body) = refresh_ft(&ctx, &share_id, Some(&ctx.user)).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: manager, Actuel: user"}),
        "{body}"
    );

    // Partage inconnu → 404 « Partage introuvable ».
    let (status, body) = refresh_ft(
        &ctx,
        "00000000-0000-0000-0000-000000000000",
        Some(&ctx.manager),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body, json!({"detail": "Partage introuvable"}), "{body}");

    // Manager : refresh → 200 {share_id, status: "sent"} (shape à 2 clés).
    let (status, body) = refresh_ft(&ctx, &share_id, Some(&ctx.manager)).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        json!({"share_id": share_id, "status": "sent"}),
        "{body}"
    );

    // La ligne DB porte le nouveau statut.
    assert_eq!(share_status(&ctx, &share_id).await, "sent");

    // L'appel FT respecte le contrat M2M du push (headers).
    let reqs = ft_requests_at(&ctx, &transfer_path("t-123")).await;
    assert_eq!(reqs.len(), 1, "UN seul GET transfert : {}", reqs.len());
    let req = &reqs[0];
    let auth = req
        .headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .expect("Authorization présent");
    assert!(
        auth.starts_with("Bearer ") && auth.len() > "Bearer ".len(),
        "Bearer non vide : {auth:?}"
    );
    assert_eq!(
        req.headers.get("x-slug").and_then(|v| v.to_str().ok()),
        Some("file-transfert"),
        "X-Slug cible"
    );
    let app_slug = req
        .headers
        .get("x-app-slug")
        .and_then(|v| v.to_str().ok())
        .expect("X-App-Slug présent");
    assert!(!app_slug.is_empty(), "X-App-Slug non vide");

    ctx.teardown().await;
}

#[tokio::test]
async fn refresh_ft_down_503_status_kept() {
    let Some(ctx) = mount().await else { return };
    mock_ft_push(&ctx, FLUX_ID, json!({"transfer_id": "t-123"})).await;
    // Le suivi FT répond 500 (FT en erreur).
    mock_ft_transfer(&ctx, "t-123", 500, json!({"error": "boom"})).await;

    let ext_id = seed_client(&ctx, "Martin").await;
    let doc_id = upload_document(&ctx, &ext_id, "contrat-martin.pdf").await;
    let (status, body) = share_ft(&ctx, &doc_id, Some(&ctx.manager), FLUX_ID).await;
    assert_eq!(status, 201, "{body}");
    let share_id = body["share_id"].as_str().unwrap().to_string();

    // FT down → 503 « FileTransfert injoignable », ligne INCHANGÉE (queued).
    let (status, body) = refresh_ft(&ctx, &share_id, Some(&ctx.manager)).await;
    assert_eq!(status, 503, "{body}");
    assert_eq!(
        body,
        json!({"detail": "FileTransfert injoignable"}),
        "{body}"
    );
    assert_eq!(
        share_status(&ctx, &share_id).await,
        "queued",
        "statut conservé"
    );

    // Contrat inattendu (status hors enum) → 503 aussi, ligne inchangée.
    mock_ft_transfer(&ctx, "t-123", 200, json!({"status": "mystery"})).await;
    let (status, body) = refresh_ft(&ctx, &share_id, Some(&ctx.manager)).await;
    assert_eq!(status, 503, "{body}");
    assert_eq!(
        body,
        json!({"detail": "FileTransfert injoignable"}),
        "{body}"
    );
    assert_eq!(
        share_status(&ctx, &share_id).await,
        "queued",
        "statut conservé"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Cloisonnement (review B) — l'historique/refresh ft_shares d'un document
// hors habilitations est invisible : « filtre dans TOUTES les requêtes
// documents/deadlines/ft_shares » (spec §5, fail-closed).
// ---------------------------------------------------------------------------

/// INSERT direct d'un type avec domaine métier (miroir test_domain_scope).
async fn insert_med_type(ctx: &Ctx) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO document_types (id, code, libelle, applies_to, sort_order, domain) \
         VALUES ($1, 'dossier-med', 'Dossier médical', 'both', 50, 'medicosocial')",
    )
    .bind(&id)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct type medicosocial");
    id
}

#[tokio::test]
async fn ft_shares_domain_scoped() {
    let Some(ctx) = mount().await else { return };
    let med_id = insert_med_type(&ctx).await;

    // Document Social créé + partagé par l'ADMIN (bypass) — le push
    // FT réussit (2xx) donc la ligne ft_shares existe.
    let parts: Vec<MpPart> = vec![
        file_part("files", "med.pdf", "application/pdf", b"m".to_vec()),
        text_part("type_id", &med_id),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.admin), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let med_doc_id = body["items"].as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    mock_ft_push(&ctx, FLUX_ID, json!({"transfer_id": "t-9"})).await;
    let (status, body) = share_ft(&ctx, &med_doc_id, Some(&ctx.admin), FLUX_ID).await;
    assert_eq!(status, 201, "admin bypass au partage : {body}");
    let share_id = body["share_id"].as_str().unwrap().to_string();

    // u-rh (habilité rh, manager) : partage possible d'un doc both mais PAS
    // accès à celui-ci — ni l'historique…
    grant_domains(&ctx.state.pool, "u-rh", &["rh"]).await;
    let rh_manager = ctx.token_for("u-rh", "manager");
    let rh_user = ctx.token_for("u-rh", "user");

    // Historique SANS filtre : le share du doc medicosocial est invisible.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/ft-shares", Some(&rh_user), None),
    )
    .await;
    assert_eq!(
        list.as_array().unwrap().len(),
        0,
        "u-rh ne voit pas les partages du medicosocial : {list}"
    );

    // Historique AVEC filtre document_id explicite : invisible aussi (pas
    // de fuite d'existence par l'UUID).
    let (_, list) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/ft-shares?document_id={med_doc_id}"),
            Some(&rh_user),
            None,
        ),
    )
    .await;
    assert_eq!(
        list.as_array().unwrap().len(),
        0,
        "filtre document_id hors domaine → vide : {list}"
    );

    // Refresh du partage d'un doc hors domaine → 403 AVANT tout appel FT
    // (miroir share_document : 404 doc absent, 403 hors habilitations).
    let (status, body) = refresh_ft(&ctx, &share_id, Some(&rh_manager)).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body, json!({"detail": "Domaine non habilité"}), "{body}");

    // Bypass : admin et service voient l'historique (les listes échappent
    // au cloisonnement) et le refresh passe la garde domaine.
    for token in [&ctx.admin, &ctx.service] {
        let (_, list) = serve(
            ctx.router.clone(),
            request("GET", "/api/ft-shares", Some(token), None),
        )
        .await;
        let items = list.as_array().expect("tableau ft_shares");
        assert_eq!(items.len(), 1, "bypass voit le partage : {list}");
        assert_eq!(items[0]["document_id"], med_doc_id, "{list}");

        // Le refresh bypass atteint le FT réel : mock du suivi → 200.
        mock_ft_transfer(&ctx, "t-9", 200, json!({"status": "sent"})).await;
        let (status, body) = refresh_ft(&ctx, &share_id, Some(token)).await;
        assert_eq!(status, 200, "bypass refresh : {body}");
        assert_eq!(body["status"], "sent", "{body}");
    }

    // Le doc contrat (both) reste visible à u-rh dans l'historique.
    let ext_id = seed_client(&ctx, "Dupont").await;
    let contrat_id = upload_document(&ctx, &ext_id, "contrat-dupont.pdf").await;
    let (status, body) = share_ft(&ctx, &contrat_id, Some(&ctx.manager), FLUX_ID).await;
    assert_eq!(status, 201, "{body}");
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/ft-shares", Some(&rh_user), None),
    )
    .await;
    let items = list.as_array().expect("tableau ft_shares");
    assert_eq!(items.len(), 1, "u-rh voit le partage du doc both : {list}");
    assert_eq!(items[0]["document_id"], contrat_id, "{list}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// G18 — list ft_shares : les partages d'un document soft-deleté sortent de
// l'historique (cohérence avec le refresh 404)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ft_shares_list_hides_deleted_documents() {
    let Some(ctx) = mount().await else { return };
    mock_ft_push(&ctx, FLUX_ID, json!({"transfer_id": "t-123"})).await;
    mock_ft_push(&ctx, FLUX_ID_2, json!({"id": "t-999"})).await;

    let ext_id = seed_client(&ctx, "Gone").await;
    let doc_alive = upload_document(&ctx, &ext_id, "contrat-vivant.pdf").await;
    let doc_gone = upload_document(&ctx, &ext_id, "contrat-supprime.pdf").await;
    let (status, _) = share_ft(&ctx, &doc_alive, Some(&ctx.manager), FLUX_ID).await;
    assert_eq!(status, 201);
    let (status, _) = share_ft(&ctx, &doc_gone, Some(&ctx.manager), FLUX_ID_2).await;
    assert_eq!(status, 201);

    // Soft delete du second : sa ligne ft_shares reste en base (traçabilité)
    // mais doit SORTIR de la liste (le document n'est plus visible, le
    // refresh répond déjà 404 — la liste suivait).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{doc_gone}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    // Refresh du partage du doc supprimé → 404 (cohérence existante).
    let share_gone: (String,) = sqlx::query_as("SELECT id FROM ft_shares WHERE document_id = $1")
        .bind(&doc_gone)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("ligne ft_shares du doc supprimé");
    let (status, _) = refresh_ft(&ctx, &share_gone.0, Some(&ctx.manager)).await;
    assert_eq!(status, 404, "refresh d'un doc supprimé : 404");

    // Liste SANS filtre : SEUL le partage du doc vivant reste.
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/ft-shares", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let items = body.as_array().expect("tableau ft_shares");
    assert_eq!(
        items.len(),
        1,
        "le partage du doc supprimé est masqué : {body}"
    );
    assert_eq!(items[0]["document_id"], doc_alive, "{body}");

    // Filtre document_id sur le doc supprimé → liste vide.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/ft-shares?document_id={doc_gone}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body.as_array().expect("tableau").len(), 0, "{body}");

    ctx.teardown().await;
}
