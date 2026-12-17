// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests API des types de documents (Task 6, plan 2026-11-20-ged-am) —
//! spec GED §4 (document_types paramétrable admin) et §5 (API).
//!
//! Pinés :
//! - GET (user) : tableau nu trié actif=true d'abord puis libellé en ordre
//!   ALPHABÉTIQUE insensible à la casse (`sort_order` ignoré par le tri,
//!   design 2026-11-30-refonte-vues-ged), shape {id, code, libelle,
//!   applies_to, sort_order, actif} ;
//! - écritures admin-only (403 manager byte-exact hub-client) ;
//! - code dupliqué → 422 « Code déjà utilisé » ; validations body → 422
//!   pydantic-shape (loc ["body","code"]/["body","libelle"], enum applies_to) ;
//! - DELETE avec documents liés (actifs OU soft-deleted) → 409 « Type utilisé
//!   par des documents » (RESTRICT logique, spec §4), sinon soft actif=false.
//!
//! PostgreSQL réel jetable via `HUB_TEST_DATABASE_URL` (skip gracieux sans).

mod common;

use common::{
    app_router, apply_app_migrations, fresh_pool, grant_domains, request, serve, setup_test_db,
    state_with_jwks, teardown_db, test_config,
};
use serde_json::{json, Value};
use wiremock::MockServer;

/// id du type seedé `contrat` (migration 001).
const SEED_TYPE_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";
/// id du type seedé `diplome` (applies_to salarie — seul non « both »).
const SEED_TYPE_DIPLOME: &str = "f10f8d85-f5d7-4ff8-bb65-057ccd9e04cf";

/// Catalogue seedé (migrations 001 + 006) : (code, libellé). Les tests
/// d'ordre calculent l'attendu en triant ces libellés (insensible à la casse).
const SEEDED_TYPES: &[(&str, &str)] = &[
    ("contrat", "Contrat"),
    ("avenant", "Avenant"),
    ("justificatif", "Justificatif"),
    ("diplome", "Diplôme"),
    ("facture", "Facture"),
    ("devis", "Devis"),
    ("attestation", "Attestation"),
    ("bulletin_salaire", "Bulletin de salaire"),
    ("certificat", "Certificat"),
    ("piece_identite", "Pièce d'identité"),
    ("rib", "RIB"),
    ("courrier", "Courrier"),
    ("assurance", "Assurance"),
    ("autre", "Autre"),
];

// ---------------------------------------------------------------------------
// GET /api/document-types — tableau nu trié (actif d'abord, libellé alpha)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_document_types_seeds_ordered() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    // Cloisonnement v2 (Task 3) : la liste des types est filtrée par les
    // habilitations — les fixtures v1 attendent la visibilité complète
    // (grants rh + medicosocial pour le user « alice » ; admin bypass).
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let router = app_router(state.clone());

    // Lecture ouverte au rôle user (viewer → 403, cf. test gates plus bas).
    let user = common::token_for(&key, "alice", "user");
    let (status, body) = serve(
        router,
        request("GET", "/api/document-types", Some(&user), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    let items = body.as_array().expect("tableau nu (pas de pagination)");
    // Migration 006 (design 2026-11-29-ged-generalisation) : le catalogue
    // seedé passe de 4 à 14 types (10 types ajoutés, sort_order 5-14).
    assert_eq!(
        items.len(),
        14,
        "14 seed types (4 v1 + 10 de la 006) : {body}"
    );

    // Ordre (design 2026-11-30-refonte-vues-ged) : actif=true d'abord (tous
    // actifs au seed), puis TRI ALPHABÉTIQUE insensible à la casse sur le
    // libellé — `sort_order` est ignoré par le tri (conservé en base).
    let mut expected: Vec<&str> = SEEDED_TYPES.iter().map(|(_, l)| *l).collect();
    expected.sort_by_key(|libelle| libelle.to_lowercase());
    let libelles: Vec<&str> = items
        .iter()
        .map(|t| t["libelle"].as_str().expect("libelle string"))
        .collect();
    assert_eq!(
        libelles, expected,
        "ORDER BY actif DESC, lower(libelle) ASC : {libelles:?}"
    );

    // Shape exacte d'un item (aucun champ en plus, aucun en moins) — v2 I4
    // (review finale) : `domain` + `retention_years` exposés (classification
    // visible/correctible admin, habilitations en lecture live). Design
    // 2026-12-14-preview-key : `preview_key` exposé (champ affiché en liste).
    let obj = items[0].as_object().expect("objet");
    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "actif",
            "applies_to",
            "code",
            "domain",
            "has_default_meta",
            "id",
            "libelle",
            "meta_schema",
            "preview_key",
            "retention_years",
            "sort_order"
        ],
        "shape DocumentType : {obj:?}"
    );
    assert_eq!(
        obj.len(),
        11,
        "set de clés épinglé (aucune extra) : {obj:?}"
    );
    assert_eq!(
        items[0]["code"], "assurance",
        "alpha : « Assurance » en tête"
    );
    assert_eq!(items[0]["libelle"], "Assurance");
    assert_eq!(items[0]["applies_to"], "both");
    assert_eq!(
        items[0]["sort_order"], 13,
        "sort_order seedé exposé tel quel"
    );
    assert_eq!(items[0]["actif"], true);
    assert_eq!(items[0]["domain"], "both", "seed assurance → both (I4)");
    assert_eq!(
        items[0]["retention_years"],
        json!(null),
        "assurance → NULL (jamais purgée) : {}",
        items[0]
    );
    // Le tri n'est plus par sort_order : diplôme (sort_order 4) est au
    // milieu de la liste alpha — retrouvé par code.
    let diplome = items
        .iter()
        .find(|t| t["code"] == "diplome")
        .expect("diplome seedé");
    assert_eq!(diplome["applies_to"], "salarie", "diplome → salarie");
    assert_eq!(diplome["sort_order"], 4);
    assert_eq!(
        diplome["retention_years"],
        json!(null),
        "diplome → NULL (jamais purgée)"
    );

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// GET — le tri ignore `sort_order` (design 2026-11-30-refonte-vues-ged)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_document_types_ignores_sort_order() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let router = app_router(state.clone());
    let admin = common::token_for(&key, "root", "admin");
    let user = common::token_for(&key, "alice", "user");

    // `sort_order` volontairement INVERSÉ : « Zzz… » porte 1, « Aaa… » porte
    // 99. Le tri alphabétique doit passer outre (et l'UI n'expose plus ce
    // champ : il ne doit jamais réordonner la liste).
    for (code, libelle, sort_order) in [
        ("test-zzz", "Zzz tri alpha", 1),
        ("test-aaa", "Aaa tri alpha", 99),
    ] {
        let payload = json!({
            "code": code,
            "libelle": libelle,
            "applies_to": "both",
            "sort_order": sort_order,
        });
        let (status, body) = serve(
            router.clone(),
            request("POST", "/api/document-types", Some(&admin), Some(payload)),
        )
        .await;
        assert_eq!(status, 201, "{body}");
    }

    let (status, body) = serve(
        router,
        request("GET", "/api/document-types", Some(&user), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let items = body.as_array().expect("tableau nu");
    let position = |libelle: &str| {
        items
            .iter()
            .position(|t| t["libelle"] == libelle)
            .unwrap_or_else(|| panic!("{libelle} absent de la liste : {items:?}"))
    };
    let aaa = position("Aaa tri alpha");
    let zzz = position("Zzz tri alpha");
    // « Aaa » (sort_order 99) AVANT « Zzz » (sort_order 1) : l'ordre alpha
    // ignore sort_order. « Aaa » devance aussi tout le seed (« Assurance »
    // en tête du catalogue).
    assert!(aaa < zzz, "tri alpha : {aaa} < {zzz}, liste : {items:?}");
    assert_eq!(aaa, 0, "« Aaa tri alpha » en tête de liste");

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// POST — admin-only (401/403 byte-exact), 201 shape, validations 422
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_type_admin_only() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());

    let admin = common::token_for(&key, "root", "admin");
    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    // Migration 006 : le code « attestation » est seedé — le test utilise un
    // code libre (le POST doit rester une CRÉATION, pas un conflit d'unicité).
    let payload = json!({
        "code": "attestation-crud",
        "libelle": "Attestation d'accueil",
        "applies_to": "both",
        "sort_order": 5,
    });

    // 401 sans token (message hub-client byte-exact).
    let (status, body) = serve(
        router.clone(),
        request("POST", "/api/document-types", None, Some(payload.clone())),
    )
    .await;
    assert_eq!(status, 401);
    assert_eq!(body["detail"], "Token d'authentification requis", "{body}");

    // 403 manager (écritures réservées au rôle admin).
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&manager),
            Some(payload.clone()),
        ),
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: admin, Actuel: manager"}),
        "écritures types = admin : {body}"
    );

    // 403 user.
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&user),
            Some(payload.clone()),
        ),
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: admin, Actuel: user"}),
        "{body}"
    );

    // admin → 201 + shape exacte.
    let (status, body) = serve(
        router.clone(),
        request("POST", "/api/document-types", Some(&admin), Some(payload)),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["code"], "attestation-crud");
    assert_eq!(body["libelle"], "Attestation d'accueil");
    assert_eq!(body["applies_to"], "both");
    assert_eq!(body["sort_order"], 5);
    assert_eq!(body["actif"], true, "créé actif");
    assert_eq!(body["id"].as_str().unwrap().len(), 36, "id uuid4");

    // sort_order omis → défaut 0.
    let (status, body) = serve(
        router,
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({
                "code": "ordonnance",
                "libelle": "Ordonnance",
                "applies_to": "client",
            })),
        ),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["sort_order"], 0, "sort_order omis → défaut 0 : {body}");

    state.pool.close().await;
    teardown_db(&db.name).await;
}

#[tokio::test]
async fn create_type_validation_422_pydantic_shape() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    // Cloisonnement v2 (Task 3) : visibilité complète pour la relecture.
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let router = app_router(state.clone());
    let admin = common::token_for(&key, "root", "admin");

    // code vide → 422 shape, loc ["body","code"].
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({"code": "", "libelle": "L", "applies_to": "both"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": [{
            "type": "string_too_short",
            "loc": ["body", "code"],
            "msg": "String should have at least 1 character",
            "input": "",
            "ctx": {"min_length": 1},
        }]}),
        "shape pydantic v2 byte-exact : {body}"
    );

    // libellé vide → loc ["body","libelle"].
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({"code": "c", "libelle": "", "applies_to": "both"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"][0]["loc"],
        json!(["body", "libelle"]),
        "{body}"
    );

    // applies_to invalide → 422 shape enum.
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({"code": "c", "libelle": "L", "applies_to": "inconnu"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["detail"][0]["type"], "enum", "{body}");
    assert_eq!(
        body["detail"][0]["loc"],
        json!(["body", "applies_to"]),
        "{body}"
    );

    // Rien n'a été écrit (3 validations rejetées + les 14 seeds v1+006).
    let user = common::token_for(&key, "alice", "user");
    let (_, list) = serve(
        router,
        request("GET", "/api/document-types", Some(&user), None),
    )
    .await;
    assert_eq!(
        list.as_array().unwrap().len(),
        14,
        "aucun type écrit : {list}"
    );

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// Unicité du code — POST et PUT → 422 « Code déjà utilisé »
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_duplicate_code_422() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());
    let admin = common::token_for(&key, "root", "admin");

    // POST code déjà pris par le seed « contrat » → 422 détail simple.
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({"code": "contrat", "libelle": "X", "applies_to": "both"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Code déjà utilisé"}),
        "unicité code : {body}"
    );

    // PUT : renommer un type vers un code existant → même refus.
    let (_, created) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({"code": "libre", "libelle": "Libre", "applies_to": "both"})),
        ),
    )
    .await;
    let id = created["id"].as_str().unwrap();
    let (status, body) = serve(
        router,
        request(
            "PUT",
            &format!("/api/document-types/{id}"),
            Some(&admin),
            Some(json!({"code": "avenant", "libelle": "Libre", "applies_to": "both"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body, json!({"detail": "Code déjà utilisé"}), "{body}");

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// PUT /{id} — mise à jour admin, 404 « Type introuvable »
// ---------------------------------------------------------------------------

#[tokio::test]
async fn put_type_updates_and_404() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());
    let admin = common::token_for(&key, "root", "admin");
    let manager = common::token_for(&key, "chef", "manager");

    // 404 sur id inconnu.
    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            "/api/document-types/00000000-0000-0000-0000-000000000000",
            Some(&admin),
            Some(json!({"code": "x", "libelle": "X", "applies_to": "both"})),
        ),
    )
    .await;
    assert_eq!(status, 404);
    assert_eq!(body, json!({"detail": "Type introuvable"}), "{body}");

    // manager → 403 (admin requis).
    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            &format!("/api/document-types/{SEED_TYPE_DIPLOME}"),
            Some(&manager),
            Some(json!({"code": "diplome", "libelle": "Diplôme", "applies_to": "both"})),
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: admin, Actuel: manager"}),
        "{body}"
    );

    // admin → 200 champs mis à jour.
    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            &format!("/api/document-types/{SEED_TYPE_DIPLOME}"),
            Some(&admin),
            Some(json!({
                "code": "diplome",
                "libelle": "Diplôme et qualification",
                "applies_to": "both",
                "sort_order": 9,
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["libelle"], "Diplôme et qualification");
    assert_eq!(body["applies_to"], "both");
    assert_eq!(body["sort_order"], 9);
    assert_eq!(body["actif"], true, "inchangé par PUT");

    // Validation au PUT : libellé vide → 422 loc ["body","libelle"].
    let (status, body) = serve(
        router,
        request(
            "PUT",
            &format!("/api/document-types/{SEED_TYPE_DIPLOME}"),
            Some(&admin),
            Some(json!({"code": "diplome", "libelle": "", "applies_to": "both"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"][0]["loc"],
        json!(["body", "libelle"]),
        "{body}"
    );

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// DELETE — 409 si documents liés (RESTRICT logique), sinon soft actif=false
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delete_type_with_documents_409() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());
    let admin = common::token_for(&key, "root", "admin");

    // Document lié inséré DIRECTEMENT en base (document général — sans
    // fiche : la suppression du CRUD persons, Task 7, retire ce détour).
    let pool_doc = fresh_pool(&db.url).await;
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, \
         size_bytes, sha256, uploaded_by) \
         VALUES ($1, $2, 'Contrat', 'c.pdf', 'general/none/contrat/d1_c.pdf', 10, $3, 'root')",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(SEED_TYPE_CONTRAT)
    .bind(&"a".repeat(64))
    .execute(&pool_doc)
    .await
    .expect("insert document direct");
    pool_doc.close().await;

    // DELETE type avec document ACTIF lié → 409 (pas un soft delete).
    let (status, body) = serve(
        router.clone(),
        request(
            "DELETE",
            &format!("/api/document-types/{SEED_TYPE_CONTRAT}"),
            Some(&admin),
            None,
        ),
    )
    .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Type utilisé par des documents"}),
        "RESTRICT logique : {body}"
    );

    // Type toujours actif en base (aucune écriture).
    let pool_check = fresh_pool(&db.url).await;
    let actif: (bool,) = sqlx::query_as("SELECT actif FROM document_types WHERE id = $1")
        .bind(SEED_TYPE_CONTRAT)
        .fetch_one(&pool_check)
        .await
        .expect("type intact");
    assert!(actif.0, "409 : le type n'est PAS désactivé");
    pool_check.close().await;

    // Document passé en soft-delete (deleted_at) → RESTRICT toujours (409).
    let pool_doc = fresh_pool(&db.url).await;
    sqlx::query("UPDATE documents SET deleted_at = NOW() WHERE type_id = $1")
        .bind(SEED_TYPE_CONTRAT)
        .execute(&pool_doc)
        .await
        .expect("soft delete document direct");
    pool_doc.close().await;
    let (status, body) = serve(
        router.clone(),
        request(
            "DELETE",
            &format!("/api/document-types/{SEED_TYPE_CONTRAT}"),
            Some(&admin),
            None,
        ),
    )
    .await;
    assert_eq!(status, 409, "soft-deleted compte aussi : {body}");
    assert_eq!(
        body,
        json!({"detail": "Type utilisé par des documents"}),
        "{body}"
    );

    // Type sans document → soft delete OK (« Type désactivé »).
    let (status, body) = serve(
        router.clone(),
        request(
            "DELETE",
            &format!("/api/document-types/{SEED_TYPE_DIPLOME}"),
            Some(&admin),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({"message": "Type désactivé"}), "{body}");

    // En base : actif=false (la ligne reste — pas de hard delete).
    let pool_check = fresh_pool(&db.url).await;
    let actif: (bool,) = sqlx::query_as("SELECT actif FROM document_types WHERE id = $1")
        .bind(SEED_TYPE_DIPLOME)
        .fetch_one(&pool_check)
        .await
        .expect("type conservé");
    assert!(!actif.0, "soft delete : actif=false");
    pool_check.close().await;

    // Second DELETE → 404 « Type introuvable » (désactivé = plus référencable).
    let (status, body) = serve(
        router.clone(),
        request(
            "DELETE",
            &format!("/api/document-types/{SEED_TYPE_DIPLOME}"),
            Some(&admin),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body, json!({"detail": "Type introuvable"}), "{body}");

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// toggle + liste — actif=false placé APRÈS les actifs (tri actif d'abord)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn toggle_then_list() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    // Cloisonnement v2 (Task 3) : visibilité complète pour les fixtures v1.
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let router = app_router(state.clone());
    let admin = common::token_for(&key, "root", "admin");
    let user = common::token_for(&key, "alice", "user");

    // Type créé avec sort_order=0 (ignoré par le tri alpha : il se classe
    // par libellé comme les autres).
    // Migration 006 : le code « attestation » est seedé — code libre ici.
    let (_, created) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({
                "code": "attestation-toggle",
                "libelle": "Attestation",
                "applies_to": "both",
                "sort_order": 0,
            })),
        ),
    )
    .await;
    let id = created["id"].as_str().unwrap();

    // Désactivation (toggle).
    let (status, body) = serve(
        router.clone(),
        request(
            "DELETE",
            &format!("/api/document-types/{id}"),
            Some(&admin),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({"message": "Type désactivé"}), "{body}");

    // Liste : les ACTIFS en ordre ALPHABÉTIQUE de libellé (le sort_order=0
    // du créé n'influence plus rien), l'INACTIF en dernier (tri actif
    // d'abord), avec actif=false (visible pour l'admin qui peut le
    // réactiver — la liste reste lisible côté user).
    let (_, list) = serve(
        router,
        request("GET", "/api/document-types", Some(&user), None),
    )
    .await;
    let items = list.as_array().unwrap();
    assert_eq!(
        items.len(),
        15,
        "l'inactif reste listé (14 seeds + le créé) : {list}"
    );
    let codes: Vec<&str> = items.iter().map(|t| t["code"].as_str().unwrap()).collect();
    let mut sorted_seeds: Vec<&(&str, &str)> = SEEDED_TYPES.iter().collect();
    sorted_seeds.sort_by_key(|(_, libelle)| libelle.to_lowercase());
    let expected: Vec<&str> = sorted_seeds.iter().map(|(code, _)| *code).collect();
    assert_eq!(
        &codes[..14],
        expected.as_slice(),
        "actifs d'abord en ordre alpha, inactif en dernier : {codes:?}"
    );
    assert_eq!(codes[14], "attestation-toggle", "inactif en dernier");
    assert_eq!(items[14]["actif"], false, "{list}");

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// Gates — GET ouvert au user, fermé au viewer
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_types_requires_user() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());

    // viewer → 403 « Requis: user ».
    let viewer = common::token_for(&key, "viewer1", "viewer");
    let (status, body) = serve(
        router.clone(),
        request("GET", "/api/document-types", Some(&viewer), None),
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: user, Actuel: viewer"}),
        "{body}"
    );

    // user → 200 (lecture ouverte).
    let user = common::token_for(&key, "alice", "user");
    let (status, _) = serve(
        router,
        request("GET", "/api/document-types", Some(&user), None),
    )
    .await;
    assert_eq!(status, 200);

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// PUT domain (review finale I4, spec §9/§10) — classification éditable admin
// ---------------------------------------------------------------------------

/// L'admin peut voir ET corriger la classification RH/Social d'un type :
/// `type_json` expose `domain` + `retention_years` (lecture), le PUT
/// accepte `domain` (enum rh/medicosocial/both → 422 sinon), absent =
/// inchangé. Les habilitations s'appliquent immédiatement (lecture live,
/// rien à faire côté rétention : domain n'affecte pas retention_until).
#[tokio::test]
async fn put_updates_domain_visible_in_read() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let router = app_router(state.clone());
    let admin = common::token_for(&key, "root", "admin");
    let user = common::token_for(&key, "alice", "user");

    // PUT domain=rh sur le type seedé contrat (domain both, rétention 5).
    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            &format!("/api/document-types/{SEED_TYPE_CONTRAT}"),
            Some(&admin),
            Some(json!({
                "code": "contrat",
                "libelle": "Contrat",
                "applies_to": "both",
                "domain": "rh",
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["domain"], "rh", "domain changé : {body}");
    assert_eq!(body["retention_years"], 5, "rétention inchangée : {body}");

    // Lecture (user) reflète immédiatement la classification corrigée.
    let (status, body) = serve(
        router.clone(),
        request("GET", "/api/document-types", Some(&user), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let items = body.as_array().expect("tableau");
    let contrat = items
        .iter()
        .find(|t| t["id"] == json!(SEED_TYPE_CONTRAT))
        .expect("contrat présent");
    assert_eq!(contrat["domain"], "rh", "lecture live : {contrat}");
    assert_eq!(
        contrat["retention_years"], 5,
        "rétention exposée : {contrat}"
    );

    // PUT SANS domain → inchangé (reste rh).
    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            &format!("/api/document-types/{SEED_TYPE_CONTRAT}"),
            Some(&admin),
            Some(json!({
                "code": "contrat",
                "libelle": "Contrat",
                "applies_to": "both",
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["domain"], "rh", "absent = inchangé : {body}");

    state.pool.close().await;
    teardown_db(&db.name).await;
}

/// PUT `domain` hors enum → 422 propre `{"detail": "…"}` (jamais panic,
/// jamais 500).
#[tokio::test]
async fn put_domain_invalid_422() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());
    let admin = common::token_for(&key, "root", "admin");

    let (status, body) = serve(
        router,
        request(
            "PUT",
            &format!("/api/document-types/{SEED_TYPE_CONTRAT}"),
            Some(&admin),
            Some(json!({
                "code": "contrat",
                "libelle": "Contrat",
                "applies_to": "both",
                "domain": "inconnu",
            })),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"], "Domaine invalide : rh, medicosocial ou both attendu",
        "{body}"
    );

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// G16 — POST accepte domain + retention_years (miroir PUT ; POST minimal
// inchangé : domain='both', retention NULL)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_type_accepts_domain_and_retention() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());
    let admin = common::token_for(&key, "root", "admin");

    // POST avec domain=rh + retention_years=3 → persistés, lus tels quels.
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({
                "code": "g16-rh",
                "libelle": "Type RH G16",
                "applies_to": "both",
                "domain": "rh",
                "retention_years": 3,
            })),
        ),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["domain"], "rh", "{body}");
    assert_eq!(body["retention_years"], 3, "{body}");
    let (domain, retention): (String, Option<i32>) =
        sqlx::query_as("SELECT domain, retention_years FROM document_types WHERE code = 'g16-rh'")
            .fetch_one(&state.pool)
            .await
            .expect("lecture type");
    assert_eq!(domain, "rh", "persisté");
    assert_eq!(retention, Some(3), "persisté");

    // POST SANS ces champs → comportement v1 (domain='both', retention NULL).
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({
                "code": "g16-minimal",
                "libelle": "Type minimal G16",
                "applies_to": "both",
            })),
        ),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["domain"], "both", "défaut v1 inchangé : {body}");
    assert!(
        body["retention_years"].is_null(),
        "rétention NULL par défaut : {body}"
    );

    // POST domain hors enum → 422 propre.
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({
                "code": "g16-bad-domain",
                "libelle": "Type G16",
                "applies_to": "both",
                "domain": "inconnu",
            })),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"], "Domaine invalide : rh, medicosocial ou both attendu",
        "{body}"
    );

    // POST retention_years hors bornes (0 et 101) → 422.
    for years in [0, 101] {
        let (status, body) = serve(
            router.clone(),
            request(
                "POST",
                "/api/document-types",
                Some(&admin),
                Some(json!({
                    "code": format!("g16-bad-years-{years}"),
                    "libelle": "Type G16",
                    "applies_to": "both",
                    "retention_years": years,
                })),
            ),
        )
        .await;
        assert_eq!(status, 422, "retention_years={years} : {body}");
        assert_eq!(
            body["detail"], "retention_years doit être entre 1 et 100",
            "{body}"
        );
    }

    // POST retention_years=null → créé, jamais purgée automatiquement.
    let (status, body) = serve(
        router,
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({
                "code": "g16-null-years",
                "libelle": "Type G16 null",
                "applies_to": "both",
                "retention_years": null,
            })),
        ),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert!(body["retention_years"].is_null(), "{body}");

    // Les 422 n'ont rien écrit (3 valides seulement).
    let count: (i64,) =
        sqlx::query_as("SELECT count(*) FROM document_types WHERE code LIKE 'g16-%'")
            .fetch_one(&state.pool)
            .await
            .expect("count");
    assert_eq!(count.0, 3, "les 422 n'écrivent rien : {}", count.0);

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// BUG-01 — validation charset du `code` (composant du chemin de stockage)
// ---------------------------------------------------------------------------

/// Le `code` d'un type alimente le chemin de stockage (`build_stored_path`,
/// arbo `{kind}/{ext_id}/{type_code}/{YYYY}/{MM}`) : sans validation à la
/// création/édition, un type au code hostile est CRÉABLE mais ses uploads
/// échouent plus tard en 422 « Chemin hors du répertoire de stockage »
/// (PathEscape) — détecté tard, côté utilisateur (BUG-01). L'API refuse donc
/// tout code hors `^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$` (alnum ASCII + tiret :
/// miroir `is_safe_component` storage.rs ; 1ᵉʳ caractère alphanumérique et
/// 64 max : composant de chemin lisible) — 422 shape pydantic v2
/// `string_pattern_mismatch`, au POST comme au PUT.
#[tokio::test]
async fn type_code_charset_rejected() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());
    let admin = common::token_for(&key, "root", "admin");

    // Cas hostiles : espace, accents (non-ASCII), séparateurs de chemin,
    // métacaractères, tiret en tête, longueur > 64.
    let hostiles = [
        "contrat spécial",
        "àccents",
        "../escape",
        "CDI/CDD",
        "code@x",
        "-ledash",
        &"a".repeat(65),
    ];

    // POST : 422 shape pydantic v2 byte-exact (1ᵉʳ cas), puis type/loc pour
    // tous les autres.
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({"code": hostiles[0], "libelle": "L", "applies_to": "both"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": [{
            "type": "string_pattern_mismatch",
            "loc": ["body", "code"],
            "msg": "String should match pattern '^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'",
            "input": hostiles[0],
            "ctx": {"pattern": "^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$"},
        }]}),
        "shape pydantic v2 byte-exact : {body}"
    );
    for code in &hostiles[1..] {
        let (status, body) = serve(
            router.clone(),
            request(
                "POST",
                "/api/document-types",
                Some(&admin),
                Some(json!({"code": code, "libelle": "L", "applies_to": "both"})),
            ),
        )
        .await;
        assert_eq!(status, 422, "code={code:?} : {body}");
        assert_eq!(
            body["detail"][0]["type"], "string_pattern_mismatch",
            "code={code:?} : {body}"
        );
        assert_eq!(body["detail"][0]["loc"], json!(["body", "code"]), "{body}");
    }

    // PUT : même refus (le renommage ne peut pas réintroduire un code hostile).
    let (_, created) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({"code": "valide-put", "libelle": "L", "applies_to": "both"})),
        ),
    )
    .await;
    assert_eq!(created["code"], "valide-put", "le type de base est créé");
    let id = created["id"].as_str().unwrap();
    for code in ["contrat spécial", "../escape"] {
        let (status, body) = serve(
            router.clone(),
            request(
                "PUT",
                &format!("/api/document-types/{id}"),
                Some(&admin),
                Some(json!({"code": code, "libelle": "L", "applies_to": "both"})),
            ),
        )
        .await;
        assert_eq!(status, 422, "PUT code={code:?} : {body}");
        assert_eq!(
            body["detail"][0]["type"], "string_pattern_mismatch",
            "PUT code={code:?} : {body}"
        );
    }
    // Le code en base est inchangé après les PUT refusés.
    let stored: (String,) = sqlx::query_as("SELECT code FROM document_types WHERE id = $1")
        .bind(id)
        .fetch_one(&state.pool)
        .await
        .expect("lecture type");
    assert_eq!(stored.0, "valide-put", "PUT refusés : code inchangé");

    // Rien n'a été écrit à côté : les seeds (14 : v1 + 006) + le type du PUT
    // seulement.
    let count: (i64,) = sqlx::query_as("SELECT count(*) FROM document_types")
        .fetch_one(&state.pool)
        .await
        .expect("count");
    assert_eq!(count.0, 15, "les 422 n'écrivent rien : {}", count.0);

    state.pool.close().await;
    teardown_db(&db.name).await;
}

/// Les codes conformes passent : alnum + tiret, de 1 à 64 caractères
/// (bornes incluses), majuscules acceptées (miroir `is_safe_component`).
#[tokio::test]
async fn type_code_charset_accepted() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());
    let admin = common::token_for(&key, "root", "admin");

    for (index, code) in ["a", "contrat-travail", "PV2024", &"x".repeat(64)]
        .into_iter()
        .enumerate()
    {
        let (status, body) = serve(
            router.clone(),
            request(
                "POST",
                "/api/document-types",
                Some(&admin),
                Some(json!({
                    "code": code,
                    "libelle": format!("Type {index}"),
                    "applies_to": "both",
                })),
            ),
        )
        .await;
        assert_eq!(status, 201, "code={code:?} : {body}");
        assert_eq!(body["code"], code, "{body}");
    }

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// Migration 006 — catalogue élargi : les 10 nouveaux types sont seedés
// (UUIDs figés, design 2026-11-29-ged-generalisation)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn seed_catalogue_elargi() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let router = app_router(state.clone());
    let user = common::token_for(&key, "alice", "user");
    let (status, body) = serve(
        router,
        request("GET", "/api/document-types", Some(&user), None),
    )
    .await;
    assert_eq!(status, 200);
    let codes: Vec<&str> = body
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["code"].as_str().unwrap())
        .collect();
    for code in [
        "facture",
        "devis",
        "attestation",
        "bulletin_salaire",
        "certificat",
        "piece_identite",
        "rib",
        "courrier",
        "assurance",
        "autre",
    ] {
        assert!(codes.contains(&code), "type manquant : {code}");
    }

    // Domaines/rétentions par défaut posés par la 006 (facture : both/10 ans
    // ; bulletin_salaire : rh/5 ans ; les 8 autres : both/rétention NULL =
    // jamais purgée).
    let facture = body
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["code"] == "facture")
        .expect("facture présent");
    assert_eq!(facture["domain"], "both");
    assert_eq!(facture["retention_years"], 10);
    let bulletin = body
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["code"] == "bulletin_salaire")
        .expect("bulletin_salaire présent");
    assert_eq!(bulletin["domain"], "rh");
    assert_eq!(bulletin["retention_years"], 5);
    assert_eq!(bulletin["applies_to"], "salarie");
    for code in [
        "devis",
        "attestation",
        "certificat",
        "piece_identite",
        "rib",
        "courrier",
        "assurance",
        "autre",
    ] {
        let item = body
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["code"] == code)
            .unwrap_or_else(|| panic!("{code} présent"));
        assert_eq!(item["domain"], "both", "{code}");
        assert!(
            item["retention_years"].is_null(),
            "{code} : rétention NULL (jamais purgée) : {item}"
        );
    }

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// meta_schema (design 2026-11-29-ged-corrections-ia-liste, Task 1) — champs
// de métadonnées suggérés par type. NULL = pas de champs suggérés ; valeur =
// tableau [{key ≤64, label non vide, kind ∈ text|number|date}] (422 sinon,
// clé dupliquée → 422). PUT : absent = inchangé, null = NULL (dual_option,
// miroir retention_years).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn meta_schema_roundtrip_and_validation() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());
    let admin = common::token_for(&key, "root", "admin");

    // POST avec meta_schema valide → persisté et exposé tel quel.
    let schema = json!([
        {"key": "mois", "label": "Mois", "kind": "text"},
        {"key": "net_a_payer", "label": "Net à payer", "kind": "number"},
    ]);
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({
                "code": "t-meta",
                "libelle": "Type meta",
                "applies_to": "both",
                "meta_schema": schema,
            })),
        ),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["meta_schema"], schema, "{body}");

    // GET (admin) → meta_schema lu depuis la base.
    let (status, body) = serve(
        router.clone(),
        request("GET", "/api/document-types", Some(&admin), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let item = body
        .as_array()
        .expect("tableau")
        .iter()
        .find(|t| t["code"] == "t-meta")
        .expect("type t-meta présent");
    assert_eq!(item["meta_schema"], schema, "{item}");

    // POST clé vide → 422.
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({
                "code": "t-meta-bad-key",
                "libelle": "Type meta",
                "applies_to": "both",
                "meta_schema": [{"key": "", "label": "Mois", "kind": "text"}],
            })),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");

    // POST kind invalide → 422.
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({
                "code": "t-meta-bad-kind",
                "libelle": "Type meta",
                "applies_to": "both",
                "meta_schema": [{"key": "mois", "label": "Mois", "kind": "money"}],
            })),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");

    // POST clé dupliquée → 422.
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({
                "code": "t-meta-dup",
                "libelle": "Type meta",
                "applies_to": "both",
                "meta_schema": [
                    {"key": "mois", "label": "Mois", "kind": "text"},
                    {"key": "mois", "label": "Mois bis", "kind": "text"},
                ],
            })),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");

    // PUT sans meta_schema → inchangé (dual_option) ; PUT null → NULL.
    let type_id: String = sqlx::query_scalar("SELECT id FROM document_types WHERE code = 't-meta'")
        .fetch_one(&state.pool)
        .await
        .expect("type t-meta");
    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            &format!("/api/document-types/{type_id}"),
            Some(&admin),
            Some(json!({
                "code": "t-meta",
                "libelle": "Type meta (édité)",
                "applies_to": "both",
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["meta_schema"], schema, "absent = inchangé : {body}");

    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            &format!("/api/document-types/{type_id}"),
            Some(&admin),
            Some(json!({
                "code": "t-meta",
                "libelle": "Type meta (édité)",
                "applies_to": "both",
                "meta_schema": serde_json::Value::Null,
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body["meta_schema"].is_null(),
        "null = NULL (pas de champs suggérés) : {body}"
    );

    state.pool.close().await;
    teardown_db(&db.name).await;
}

/// Design 2026-12-14-preview-key : l'admin choisit quel champ suggéré
/// s'affiche en mini-fiche dans la liste. Pinés :
/// - POST valide → 201 + `preview_key` renvoyé ;
/// - POST hors schéma → 422 ;
/// - PUT `null` → effacé (dual_option) ;
/// - `reset-meta` : clé perso hors base par défaut → NULL.
#[tokio::test]
async fn preview_key_choix_et_validation() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());
    let admin = common::token_for(&key, "root", "admin");

    let schema = json!([
        {"key": "nom_prenom", "label": "Nom Prenom", "kind": "text"},
        {"key": "mois", "label": "Mois", "kind": "number"},
    ]);

    // 1. POST valide → 201 + preview_key renvoyé.
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({
                "code": "type_preview_test",
                "libelle": "Test preview",
                "applies_to": "both",
                "meta_schema": schema,
                "preview_key": "nom_prenom",
            })),
        ),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(
        body["preview_key"], "nom_prenom",
        "preview_key choisi renvoyé : {body}"
    );
    let type_id = body["id"].as_str().unwrap().to_string();

    // 2. POST hors schéma → 422.
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/document-types",
            Some(&admin),
            Some(json!({
                "code": "type_preview_bad",
                "libelle": "Bad",
                "applies_to": "both",
                "meta_schema": schema,
                "preview_key": "hors_schema",
            })),
        ),
    )
    .await;
    assert_eq!(status, 422, "preview_key hors schéma refusé : {body}");

    // 3. PUT null → effacé (dual_option : null = None).
    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            &format!("/api/document-types/{type_id}"),
            Some(&admin),
            Some(json!({
                "code": "type_preview_test",
                "libelle": "Test preview",
                "applies_to": "both",
                "meta_schema": schema,
                "preview_key": Value::Null,
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["preview_key"].is_null(), "null → effacé : {body}");

    // 4. reset-meta : la base par défaut de `facture` ne contient pas la clé
    //    perso → preview_key NULL (conservé si elle y restait).
    let (status, list) = serve(
        router.clone(),
        request("GET", "/api/document-types", Some(&admin), None),
    )
    .await;
    assert_eq!(status, 200, "{list}");
    let facture_id = list
        .as_array()
        .and_then(|types| {
            types
                .iter()
                .find(|t| t["code"] == "facture")
                .and_then(|t| t["id"].as_str())
        })
        .expect("type facture seedé")
        .to_string();

    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            &format!("/api/document-types/{facture_id}"),
            Some(&admin),
            Some(json!({
                "code": "facture",
                "libelle": "Facture",
                "applies_to": "both",
                "meta_schema": json!([{"key": "x_test", "label": "X", "kind": "text"}]),
                "preview_key": "x_test",
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["preview_key"], "x_test", "{body}");

    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            &format!("/api/document-types/{facture_id}/reset-meta"),
            Some(&admin),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body["preview_key"].is_null(),
        "reset : clé perso hors base par défaut → NULL : {body}"
    );

    // 5. PUT SANS preview_key → inchangé (dual_option : absent = inchangé).
    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            &format!("/api/document-types/{facture_id}"),
            Some(&admin),
            Some(json!({
                "code": "facture",
                "libelle": "Facture",
                "applies_to": "both",
                "meta_schema": json!([{"key": "x_test", "label": "X", "kind": "text"}]),
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body["preview_key"].is_null(),
        "absent = inchangé (null conservé) : {body}"
    );

    // 6. reset-meta : clé CHOISIE présente dans la base par défaut →
    //    conservée (branche filter du reset).
    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            &format!("/api/document-types/{facture_id}"),
            Some(&admin),
            Some(json!({
                "code": "facture",
                "libelle": "Facture",
                "applies_to": "both",
                "meta_schema": json!([{"key": "numero_facture", "label": "N°", "kind": "text"}]),
                "preview_key": "numero_facture",
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["preview_key"], "numero_facture", "{body}");

    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            &format!("/api/document-types/{facture_id}/reset-meta"),
            Some(&admin),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["preview_key"], "numero_facture",
        "reset : clé présente dans la base par défaut → conservée : {body}"
    );

    // 7. PUT SANS preview_key sur clé NON-null → conservée (absent =
    //    inchangé, filtrage défense : numero_facture ∈ base facture).
    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            &format!("/api/document-types/{facture_id}"),
            Some(&admin),
            Some(json!({
                "code": "facture",
                "libelle": "Facture",
                "applies_to": "both",
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["preview_key"], "numero_facture",
        "absent = inchangé (clé non-null conservée) : {body}"
    );

    state.pool.close().await;
    teardown_db(&db.name).await;
}
