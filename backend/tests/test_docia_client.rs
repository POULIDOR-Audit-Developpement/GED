// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Client doc-ia M2M (v0.4 bascule, plan 2026-11-30-ged-docia-bascule
//! Task 2) — doc-ia mocké par wiremock (jamais de service réel en test) :
//! - `post_analysis` : POST multipart (file + profile), headers
//!   `Authorization: Bearer` + `X-Slug: doc-ia`, 202 → id ;
//! - `poll_analysis` : GET via call_discovered_service jusqu'à un état
//!   terminal (done/error/skipped) ou épuisement de la patience ;
//! - `get_models` : santé du modèle (shape doc-ia {active, installed,
//!   ollama_ok}).
//!
//! Harness miroir `test_proxy_metier.rs` : DB jetable + wiremock HUB
//! (register + token + discover via `mount_hub_m2m_service` → doc-ia
//! pointe sur le SECOND wiremock). Skip gracieux sans DB.

mod common;

use std::sync::Arc;

use common::{
    apply_app_migrations, fresh_pool, map, setup_test_db, state_with_jwks_isolated, teardown_db,
    test_config,
};
use ged_am::settings::GedSettings;
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Contexte de test : state (M2M via le hub wiremock) + DB jetable +
/// wiremock du faux doc-ia.
struct Ctx {
    state: Arc<AppState>,
    /// Faux doc-ia — les échanges passent par `state.m2m` (discovery).
    ai: MockServer,
    db_name: String,
}

impl Ctx {
    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// Montage : DB jetable + HUB simulé (JWKS + register + token + discover
/// via `mount_hub_m2m_service` → doc-ia pointe sur `ai_uri`) + state.
/// Aucun routeur : le client est appelé directement (module lib).
async fn mount_at(ai_uri: &str, ai: MockServer) -> Option<Ctx> {
    let db = setup_test_db().await?;
    let hub = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let cfg = test_config(&hub);
    let registry_storage = tempfile::tempdir().expect("tempdir registry").keep();
    common::mount_hub_m2m_service(&hub, "doc-ia", "Doc IA", ai_uri).await;
    let state = state_with_jwks_isolated(&hub, pool, &key, cfg, registry_storage).await;
    Some(Ctx {
        state,
        ai,
        db_name: db.name,
    })
}

/// doc-ia joignable : wiremock réel pointé par la découverte.
async fn mount() -> Option<Ctx> {
    let ai = MockServer::start().await;
    mount_at(&ai.uri(), ai).await
}

/// Profil d'analyse ged-am de référence (catégories du catalogue).
fn profil() -> Value {
    json!({
        "categories": [{"code": "facture", "label": "Facture"}],
        "fields": [],
        "locale": "fra"
    })
}

#[tokio::test]
async fn post_analysis_202_returns_id() {
    let Some(ctx) = mount().await else { return };
    Mock::given(method("POST"))
        .and(path("/api/v1/analyses"))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({
            "id": "a1", "status": "pending"
        })))
        .mount(&ctx.ai)
        .await;

    let id = ged_am::docia::post_analysis(
        &ctx.state,
        b"%PDF-1.4 factice".to_vec(),
        "doc.pdf",
        "application/pdf",
        profil(),
    )
    .await
    .expect("202 → id d'analyse");
    assert_eq!(id, "a1");

    // Contract-test de la requête : headers M2M + multipart file/profile.
    let requetes = ctx.ai.received_requests().await.expect("requêtes");
    assert_eq!(requetes.len(), 1);
    let requete = &requetes[0];
    // wiremock 0.6 enregistre l'URL en forme-origin : une requête SANS
    // autorité (émission directe, `POST /api/v1/analyses`) est reconstruite
    // avec le placeholder `http://localhost` (wiremock request.rs,
    // `from_hyper` — authority None). L'HOST réel n'est donc pas observable
    // ici ; l'arrivée de la requête sur CE mock (celui de l'api_url
    // découverte — seul serveur doc-ia monté), sa réponse (id "a1") et le
    // bon chemin prouvent l'appel vers le service découvert.
    assert_eq!(
        requete.url.path(),
        "/api/v1/analyses",
        "chemin = endpoint doc-ia (mock = api_url découverte)"
    );
    let auth = requete
        .headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .expect("header Authorization présent");
    assert_eq!(auth, "Bearer m2m-test-token", "token minté du stub Hub");
    assert_eq!(
        requete.headers.get("x-slug").and_then(|v| v.to_str().ok()),
        Some("doc-ia"),
        "header X-Slug"
    );
    // Multipart : le profil (catégories ged-am) et le fichier sont portés.
    let corps = String::from_utf8_lossy(&requete.body).to_string();
    assert!(corps.contains("facture"), "part profile : catégories");
    assert!(corps.contains("doc.pdf"), "part file : filename");
    ctx.teardown().await;
}

#[tokio::test]
async fn post_analysis_500_returns_none() {
    let Some(ctx) = mount().await else { return };
    Mock::given(method("POST"))
        .and(path("/api/v1/analyses"))
        .respond_with(ResponseTemplate::new(500).set_body_string("doc-ia down"))
        .mount(&ctx.ai)
        .await;

    let id = ged_am::docia::post_analysis(
        &ctx.state,
        b"%PDF-1.4".to_vec(),
        "doc.pdf",
        "application/pdf",
        profil(),
    )
    .await;
    assert!(id.is_none(), "500 → None (best-effort)");
    ctx.teardown().await;
}

#[tokio::test]
async fn poll_analysis_done_returns_result() {
    let Some(ctx) = mount().await else { return };
    Mock::given(method("GET"))
        .and(path("/api/v1/analyses/a1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "a1",
            "status": "done",
            "processor": "text-v1",
            "result": {
                "text": "<2 Mo fictifs — amputé par store_suggestion>",
                "classification": [{"code": "facture", "confidence": 0.9, "alternates": []}],
                "fields": {},
                "warnings": []
            },
            "error": null,
            "created_at": "2026-11-30T00:00:00Z",
            "finished_at": "2026-11-30T00:00:01Z"
        })))
        .mount(&ctx.ai)
        .await;

    let corps = ged_am::docia::poll_analysis(&ctx.state, "a1", 10_000)
        .await
        .expect("done → Some");
    assert_eq!(corps["status"], "done");
    assert_eq!(
        corps["result"]["classification"][0]["code"], "facture",
        "shape doc-ia : classification NICHÉE sous result"
    );
    ctx.teardown().await;
}

#[tokio::test]
async fn poll_analysis_timeout_returns_none() {
    // Analyse toujours running → patience totale épuisée → None
    // (GED_AI_TIMEOUT_MS : patience du polling, best-effort).
    let Some(ctx) = mount().await else { return };
    Mock::given(method("GET"))
        .and(path("/api/v1/analyses/a2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "a2", "status": "running", "result": null, "error": null
        })))
        .mount(&ctx.ai)
        .await;

    let corps = ged_am::docia::poll_analysis(&ctx.state, "a2", 5_000).await;
    assert!(corps.is_none(), "patience épuisée (running) → None");
    ctx.teardown().await;
}

#[tokio::test]
async fn get_models_renvoie_la_sante_du_modele() {
    let Some(ctx) = mount().await else { return };
    Mock::given(method("GET"))
        .and(path("/api/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "active": "docia-llm",
            "installed": ["docia-llm:latest"],
            "ollama_ok": true
        })))
        .mount(&ctx.ai)
        .await;

    let corps = ged_am::docia::get_models(&ctx.state).await.expect("models");
    assert_eq!(corps["active"], "docia-llm");
    assert_eq!(corps["ollama_ok"], true);
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 5 — wait_for_docia (design 2026-12-17 : « attendre que l'IA soit
// disponible avant d'envoyer, next au premier fail ») — patience bornée
// GED_AI_TIMEOUT_MS, sonde GET /api/v1/models, ZÉRO envoi à l'aveugle.
// ---------------------------------------------------------------------------

/// doc-ia injoignable (aucune route mockée) → `false` DANS la patience
/// (GED_AI_TIMEOUT_MS court en test) — jamais d'attente infinie.
#[tokio::test]
async fn wait_for_docia_gives_up_within_patience() {
    let Some(ctx) = mount().await else { return };
    let ged = GedSettings::from_map(&map(&[("GED_AI_TIMEOUT_MS", "300")]));
    let debut = std::time::Instant::now();
    let up = ged_am::docia::wait_for_docia(&ctx.state, &ged).await;
    assert!(!up, "doc-ia muet → false");
    let elapsed = debut.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(15),
        "patience bornée (pas de boucle infinie) : {elapsed:?}"
    );
    ctx.teardown().await;
}

/// doc-ia joignable (GET /models 200) → `true` immédiatement (le sondage
/// ne retarde pas l'envoi quand le service est là).
#[tokio::test]
async fn wait_for_docia_true_when_models_ok() {
    let Some(ctx) = mount().await else { return };
    Mock::given(method("GET"))
        .and(path("/api/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"active": true})))
        .mount(&ctx.ai)
        .await;
    let ged = GedSettings::from_map(&map(&[("GED_AI_TIMEOUT_MS", "5000")]));
    let up = ged_am::docia::wait_for_docia(&ctx.state, &ged).await;
    assert!(up, "doc-ia joignable → true");
    ctx.teardown().await;
}
