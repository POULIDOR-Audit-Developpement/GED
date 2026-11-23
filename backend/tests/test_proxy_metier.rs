// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests du client M2M `proxy_metier` (Task 2, plan
//! 2026-11-22-ged-identities-ged-am) — module lib (PAS un routeur) :
//! - `lookup` : GET `/api/persons/lookup?q=&kind=&limit=` → items mappés
//!   (clés amont camelCase → PmPerson snake_case, source "philia"
//!   exigée — item non conforme ignoré) ;
//! - headers du contrat M2M : `Authorization: Bearer`, `X-Slug:
//!   proxy-metier`, `X-App-Slug: <slug config>` ;
//! - réseau injoignable → `Err(Response 503 {"detail":"proxy-metier
//!   injoignable"})` déjà construite ;
//! - 404 amont (« Personne introuvable ») : `resolve_by_id` → Ok(None),
//!   `lookup` id-mode → Ok(vec![]).
//!
//! Harness miroir `test_ft_shares.rs` : wiremock HUB (register + token +
//! discover listant proxy-metier vers le SECOND wiremock = faux PM).
//! Skip gracieux sans DB.

mod common;

use std::sync::Arc;

use common::{
    apply_app_migrations, fresh_pool, setup_test_db, state_with_jwks_isolated, teardown_db,
    test_config,
};
use ged_am::proxy_metier::{lookup, resolve_by_id, PM_UNAVAILABLE};
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Item conforme au contrat amont GELÉ (proxy-metier v3.14.0) : clés
/// toujours présentes, `""` possible en valeur (pass-through Philia).
fn pm_item(nom: &str) -> Value {
    json!({
        "source": "philia",
        "kind": "client",
        "id": "42",
        "nom": nom,
        "prenom": "Bernard",
        "ville": "Saint-Lô",
        "dateNaissance": "1952-03-14",
        "telephone": "02 33 10 20 30",
        "agencyId": "agence-nord",
    })
}

/// Contexte de test : state (M2M via le hub wiremock) + DB jetable +
/// wiremock du faux proxy-metier (`None` = URI morte, test réseau).
struct Ctx {
    state: Arc<AppState>,
    /// Serveur HUB simulé — conservé vivant pour la parité harness (miroir
    /// test_ft_shares) ; les échanges M2M passent par `state.m2m`.
    #[allow(dead_code)]
    hub: MockServer,
    pm: Option<MockServer>,
    db_name: String,
}

impl Ctx {
    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// Montage : DB jetable + HUB simulé (JWKS + register + token + discover
/// → proxy-metier pointe sur `pm_uri`) + state. Aucun routeur : le
/// client M2M est appelé directement (module lib).
async fn mount_at(pm_uri: &str, pm: Option<MockServer>) -> Option<Ctx> {
    let db = setup_test_db().await?;
    let hub = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let cfg = test_config(&hub);
    let registry_storage = tempfile::tempdir().expect("tempdir registry").keep();
    common::mount_hub_m2m(&hub, None, Some(pm_uri)).await;
    let state = state_with_jwks_isolated(&hub, pool, &key, cfg, registry_storage).await;
    Some(Ctx {
        state,
        hub,
        pm,
        db_name: db.name,
    })
}

/// PM joignable : wiremock réel pointé par la découverte.
async fn mount() -> Option<Ctx> {
    let pm = MockServer::start().await;
    mount_at(&pm.uri(), Some(pm)).await
}

/// PM injoignable : la découverte pointe sur une URI morte (port fermé)
/// — erreur réseau réelle de reqwest.
async fn mount_dead_pm() -> Option<Ctx> {
    mount_at("http://127.0.0.1:1", None).await
}

/// Monte le lookup PM : 200 `{"results":[…]}`.
async fn mock_pm_lookup(ctx: &Ctx, body: Value) {
    Mock::given(method("GET"))
        .and(path("/api/persons/lookup"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(ctx.pm.as_ref().expect("wiremock PM"))
        .await;
}

/// Requêtes capturées par le faux PM sur /api/persons/lookup.
async fn pm_requests(ctx: &Ctx) -> Vec<wiremock::Request> {
    ctx.pm
        .as_ref()
        .expect("wiremock PM")
        .received_requests()
        .await
        .expect("requêtes PM enregistrées")
        .into_iter()
        .filter(|r| r.url.path() == "/api/persons/lookup")
        .collect()
}

/// Corps JSON d'une `Err(Response)` (503 déjà construite).
async fn response_json(response: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), 1_048_576)
        .await
        .expect("corps lisible");
    serde_json::from_slice(&bytes).expect("corps JSON {\"detail\": …}")
}

// ---------------------------------------------------------------------------
// lookup — succès : items mappés, headers + query du contrat M2M
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lookup_success_parses_items() {
    let Some(ctx) = mount().await else { return };
    // Deux items : le second SANS source (contrat rompu) doit être ignoré.
    mock_pm_lookup(
        &ctx,
        json!({
            "results": [
                pm_item("DUPONT"),
                {"kind": "client", "id": "99", "nom": "SANS-SOURCE"},
            ],
        }),
    )
    .await;

    let persons = lookup(&ctx.state, Some("dup"), None, Some("client"), 20)
        .await
        .expect("lookup OK");
    assert_eq!(persons.len(), 1, "item sans source ignoré : {persons:?}");
    let p = &persons[0];
    assert_eq!(p.kind, "client");
    assert_eq!(p.ext_id, "42");
    assert_eq!(p.nom, "DUPONT");
    assert_eq!(p.prenom.as_deref(), Some("Bernard"));
    assert_eq!(
        p.date_naissance.as_deref(),
        Some("1952-03-14"),
        "dateNaissance → date_naissance"
    );
    assert_eq!(p.ville.as_deref(), Some("Saint-Lô"));
    assert_eq!(p.telephone.as_deref(), Some("02 33 10 20 30"));
    assert_eq!(p.agency_id.as_deref(), Some("agence-nord"));

    // Requête capturée : chemin + query + headers du contrat M2M.
    let reqs = pm_requests(&ctx).await;
    assert_eq!(reqs.len(), 1, "UN seul lookup : {}", reqs.len());
    let req = &reqs[0];
    let query = req.url.query().expect("query string présente");
    assert!(query.contains("q=dup"), "param q : {query}");
    assert!(query.contains("kind=client"), "param kind : {query}");
    assert!(query.contains("limit=20"), "param limit : {query}");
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
        Some("proxy-metier"),
        "X-Slug cible"
    );
    assert_eq!(
        req.headers.get("x-app-slug").and_then(|v| v.to_str().ok()),
        Some("mon-app"),
        "X-App-Slug = slug de la config"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Réseau injoignable → Err(503) déjà construite
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lookup_network_error_is_503() {
    let Some(ctx) = mount_dead_pm().await else { return };
    let err = lookup(&ctx.state, Some("dup"), None, None, 20)
        .await
        .expect_err("503 attendue sur réseau mort");
    assert_eq!(err.status(), 503, "{err:?}");
    let body = response_json(err).await;
    assert_eq!(body, json!({"detail": PM_UNAVAILABLE}), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// 404 amont (« Personne introuvable ») — resolve_by_id → Ok(None),
// lookup id-mode → Ok(vec![])
// ---------------------------------------------------------------------------

#[tokio::test]
async fn resolve_by_id_404_is_none() {
    let Some(ctx) = mount().await else { return };
    Mock::given(method("GET"))
        .and(path("/api/persons/lookup"))
        .respond_with(
            ResponseTemplate::new(404).set_body_json(json!({"detail": "Personne introuvable"})),
        )
        .mount(ctx.pm.as_ref().expect("wiremock PM"))
        .await;

    let person = resolve_by_id(&ctx.state, "client", "42")
        .await
        .expect("404 → Ok(None), jamais Err");
    assert!(person.is_none(), "attendu None : {person:?}");

    // Même 404 via lookup en mode id → vec![] (jamais Err) — contrat
    // d'interface de `lookup`.
    let persons = lookup(&ctx.state, None, Some("42"), Some("client"), 1)
        .await
        .expect("404 id-mode → Ok(vec![])");
    assert!(persons.is_empty(), "{persons:?}");

    // La requête en mode id porte id + kind (pas de q, pas de limit).
    let reqs = pm_requests(&ctx).await;
    assert_eq!(reqs.len(), 2, "resolve_by_id + lookup : {}", reqs.len());
    let query = reqs[0].url.query().expect("query string présente");
    assert!(query.contains("id=42"), "param id : {query}");
    assert!(query.contains("kind=client"), "param kind : {query}");
    assert!(!query.contains("q="), "pas de q en mode id : {query}");

    ctx.teardown().await;
}
