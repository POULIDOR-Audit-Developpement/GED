// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests de la route `GET /api/persons/lookup` (Task 4, plan
//! 2026-11-22-ged-identities-ged-am) — recherche d'identités externes
//! Philia avec repli cache dégradé :
//! - proxy OK → 200 `degraded:false`, résultats du proxy (clés épinglées :
//!   kind/extId/nom/prenom/ville/dateNaissance/telephone/agencyId/cachedAt,
//!   cachedAt null) ET ligne `person_cache` écrite (specs D4) ;
//! - proxy KO (503 amont) → 200 `degraded:true`, lecture `person_cache`
//!   (cachedAt RFC3339 non null, telephone null — pas de colonne), AUCUNE
//!   écriture cache (COUNT inchangé) ;
//! - rôle < MANAGER → 403 byte-exact hub-client ;
//! - q court / kind invalide → 422.
//!
//! Harness miroir `test_ft_shares.rs` : wiremock HUB (register + token +
//! discover listant proxy-metier vers le SECOND wiremock = faux PM).
//! Skip gracieux sans DB.

mod common;

use std::sync::Arc;

use common::{
    app_router, apply_app_migrations, fresh_pool, request, serve, setup_test_db,
    state_with_jwks_isolated, teardown_db, test_config,
};
use hub_client::state::AppState;
use rsa::RsaPrivateKey;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Item conforme au contrat amont GELÉ (miroir `pm_item` de
/// test_proxy_metier) — clés toujours présentes, `""` possible.
fn pm_item(nom: &str) -> Value {
    json!({
        "source": "philia",
        "kind": "client",
        "id": "201",
        "nom": nom,
        "prenom": "Eve",
        "ville": "Saint-Lô",
        "dateNaissance": "1952-03-14",
        "telephone": "02 33 10 20 30",
        "agencyId": "agence-nord",
    })
}

/// Contexte de test : router + state + tokens + DB jetable + hub/PM wiremock.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    key: RsaPrivateKey,
    manager: String,
    user: String,
    db_name: String,
    hub: MockServer,
    pm: MockServer,
}

impl Ctx {
    /// Token d'un sub/rôle arbitraire.
    fn token_for(&self, sub: &str, role: &str) -> String {
        common::token_for(&self.key, sub, role)
    }

    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// Montage complet : DB jetable + HUB simulé (JWKS + register + token +
/// discover → proxy-metier pointe sur le faux PM) + router de l'app.
/// `None` → DB absente (skip gracieux).
async fn mount() -> Option<Ctx> {
    let db = setup_test_db().await?;
    let hub = MockServer::start().await;
    let pm = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let cfg = test_config(&hub);
    let registry_storage = tempfile::tempdir().expect("tempdir registry").keep();
    common::mount_hub_m2m(&hub, None, Some(&pm.uri())).await;
    let state = state_with_jwks_isolated(&hub, pool, &key, cfg, registry_storage).await;
    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    Some(Ctx {
        router: app_router(state.clone()),
        state,
        key,
        manager,
        user,
        db_name: db.name,
        hub,
        pm,
    })
}

/// Monte le lookup PM : 200 `{"results":[…]}` (mode frais).
async fn mock_pm_lookup(ctx: &Ctx, body: Value) {
    Mock::given(method("GET"))
        .and(path("/api/persons/lookup"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&ctx.pm)
        .await;
}

/// PM en panne : le proxy répond 503 → le client M2M (réseau OK, !2xx)
/// construit `Err(503 « proxy-metier injoignable »)`.
async fn mock_pm_down(ctx: &Ctx) {
    Mock::given(method("GET"))
        .and(path("/api/persons/lookup"))
        .respond_with(ResponseTemplate::new(503).set_body_json(json!({"detail": "panne pm"})))
        .mount(&ctx.pm)
        .await;
}

/// Seed direct d'une ligne person_cache (état dégradé pré-existant).
async fn seed_cache(ctx: &Ctx) {
    sqlx::query(
        "INSERT INTO person_cache (ext_source, ext_kind, ext_id, nom, prenom, ville, \
         date_naissance, agency_id) \
         VALUES ('philia', 'client', '201', 'DUPONT', 'Eve', 'Saint-Lô', '1952-03-14', \
         'agence-nord')",
    )
    .execute(&ctx.state.pool)
    .await
    .expect("seed person_cache");
}

/// Nombre de lignes person_cache.
async fn cache_count(ctx: &Ctx) -> i64 {
    sqlx::query_as::<_, (i64,)>("SELECT COUNT(*) FROM person_cache")
        .fetch_one(&ctx.state.pool)
        .await
        .expect("count person_cache")
        .0
}

// ---------------------------------------------------------------------------
// Succès : 200 degraded:false + alimentation du cache (specs D4)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lookup_success_upserts_cache() {
    let Some(ctx) = mount().await else { return };
    mock_pm_lookup(&ctx, json!({"results": [pm_item("DUPONT")]})).await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/persons/lookup?q=dup&kind=client&limit=15",
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["degraded"], json!(false), "proxy OK : mode frais");
    let results = body["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1, "{body}");
    let item = &results[0];
    // Clés EXACTES épinglées (pas de ext_kind/ext_id snake_case) :
    for key in [
        "kind",
        "extId",
        "nom",
        "prenom",
        "ville",
        "dateNaissance",
        "telephone",
        "agencyId",
        "cachedAt",
    ] {
        assert!(
            item.get(key).is_some(),
            "clé épinglée '{key}' absente : {item}"
        );
    }
    assert_eq!(item.as_object().unwrap().len(), 9, "aucune clé extra : {item}");
    assert_eq!(item["kind"], "client");
    assert_eq!(item["extId"], "201");
    assert_eq!(item["nom"], "DUPONT");
    assert_eq!(item["prenom"], "Eve");
    assert_eq!(item["ville"], "Saint-Lô", "données fraîches du proxy");
    assert_eq!(item["dateNaissance"], "1952-03-14");
    assert_eq!(item["agencyId"], "agence-nord");
    assert_eq!(item["cachedAt"], Value::Null, "cachedAt null en mode frais");

    // Specs D4 : le lookup frais alimente le cache (1 ligne écrite).
    assert_eq!(cache_count(&ctx).await, 1, "person_cache alimentée");
    let row: (String, Option<String>) =
        sqlx::query_as("SELECT nom, prenom FROM person_cache WHERE ext_id = '201'")
            .fetch_one(&ctx.state.pool)
            .await
            .expect("ligne cache");
    assert_eq!(row, ("DUPONT".to_string(), Some("Eve".to_string())));

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Dégradé : PM 503 → lecture cache, cachedAt renseigné, AUCUNE écriture
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lookup_degraded_reads_cache_without_writing() {
    let Some(ctx) = mount().await else { return };
    mock_pm_down(&ctx).await;
    seed_cache(&ctx).await;
    let before = cache_count(&ctx).await;
    assert_eq!(before, 1);

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/persons/lookup?q=dup&kind=client&limit=15",
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["degraded"], json!(true), "proxy KO : mode dégradé");
    let results = body["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1, "ligne cache retrouvée : {body}");
    let item = &results[0];
    assert_eq!(item["extId"], "201");
    assert_eq!(item["nom"], "DUPONT");
    assert_eq!(item["ville"], "Saint-Lô", "ville venant du cache");
    assert_eq!(
        item["telephone"],
        Value::Null,
        "pas de colonne telephone en cache → toujours null"
    );
    let cached_at = item["cachedAt"].as_str().expect("cachedAt renseigné");
    assert!(
        chrono::DateTime::parse_from_rfc3339(cached_at).is_ok(),
        "cachedAt RFC3339 : {cached_at}"
    );

    // AUCUNE écriture cache en mode dégradé (upsert_many jamais appelé).
    assert_eq!(cache_count(&ctx).await, before, "COUNT inchangé");

    // Le PM a bien été appelé (le repli ne court-circuite pas le frais).
    let requests = ctx.pm.received_requests().await.unwrap_or_default();
    assert_eq!(requests.len(), 1, "1 appel PM : {}", requests.len());

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Rôles : < MANAGER → 403 byte-exact hub-client
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lookup_requires_manager() {
    let Some(ctx) = mount().await else { return };
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/persons/lookup?q=dup",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: manager, Actuel: user"}),
        "message byte-exact hub-client"
    );

    // Sans token → 401 (« Token d'authentification requis »).
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/persons/lookup?q=dup", None, None),
    )
    .await;
    assert_eq!(status, 401, "{body}");
    assert_eq!(body, json!({"detail": "Token d'authentification requis"}));

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Validations : q < 2 → 422, kind invalide → 422
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lookup_validations() {
    let Some(ctx) = mount().await else { return };

    // q trop court (1 caractère) → 422 message épinglé.
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/persons/lookup?q=d", Some(&ctx.manager), None),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"],
        json!("Recherche trop courte (2 caractères minimum)"),
        "message épinglé : {body}"
    );

    // q absent → même 422 (0 caractère).
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/persons/lookup", Some(&ctx.manager), None),
    )
    .await;
    assert_eq!(status, 422, "q absent : {body}");

    // kind invalide → 422.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/persons/lookup?q=dupont&kind=inconnu",
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert!(body["detail"].is_string(), "422 forme {{\"detail\": …}} : {body}");

    // Aucun appel PM ni écriture cache pour une requête invalide.
    let requests = ctx.pm.received_requests().await.unwrap_or_default();
    assert!(requests.is_empty(), "aucun appel PM : {}", requests.len());
    assert_eq!(cache_count(&ctx).await, 0);

    ctx.teardown().await;
}
