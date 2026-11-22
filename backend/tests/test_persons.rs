// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests API des fiches personnes (Task 5, plan 2026-11-20-ged-am) —
//! spec §4 (persons, garde homonymes : 201 + `possible_duplicate`, JAMAIS
//! 409) et §5 (API).
//!
//! Pinés (Review Focus 3 du plan) :
//! - homonyme actif → 201 + `possible_duplicate: true`, 2 lignes en base ;
//! - GET user / POST-PUT-DELETE manager, messages 401/403 byte-exact
//!   hub-client (« Token d'authentification requis » / « Rôle insuffisant.
//!   Requis: manager, Actuel: user ») ;
//! - 422 pydantic-shape sur nom/prenom vide et kind invalide ;
//! - DELETE : soft (`Fiche archivée`) si des documents référencent la fiche
//!   (contrainte FK documents.person_id → hard delete impossible), hard
//!   (`Fiche supprimée`) sinon ; 404 « Fiche introuvable ».
//!
//! PostgreSQL réel jetable via `HUB_TEST_DATABASE_URL` (skip gracieux sans).

mod common;

use common::{
    app_router, apply_app_migrations, fresh_pool, request, serve, setup_test_db, state_with_jwks,
    teardown_db, test_config,
};
use serde_json::json;
use wiremock::MockServer;

/// id du type seedé `contrat` (migration 001, ON CONFLICT idempotent) —
/// pour les INSERT directs de documents (test soft delete).
const SEED_TYPE_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

// ---------------------------------------------------------------------------
// POST /api/persons — 201, shape exacte, validation 422
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_person_201() {
    let Some(db) = setup_test_db().await else { return };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());

    let manager = common::token_for(&key, "chef", "manager");
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&manager),
            Some(json!({
                "kind": "client",
                "nom": "Dupont",
                "prenom": "Alain",
                "dossier_ref": "D-2026-001",
                "notes": "Premier client"
            })),
        ),
    )
    .await;
    assert_eq!(status, 201, "POST manager → 201 : {body}");

    // Shape Person exacte du plan + champ possible_duplicate (clés triées).
    let obj = body.as_object().expect("objet JSON");
    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "actif",
            "created_at",
            "dossier_ref",
            "id",
            "kind",
            "nom",
            "notes",
            "possible_duplicate",
            "prenom",
            "updated_at",
        ],
        "shape Person + possible_duplicate : {body}"
    );

    assert_eq!(body["kind"], "client");
    assert_eq!(body["nom"], "Dupont");
    assert_eq!(body["prenom"], "Alain");
    assert_eq!(body["dossier_ref"], "D-2026-001");
    assert_eq!(body["notes"], "Premier client");
    assert_eq!(body["actif"], true, "créée active");
    assert_eq!(body["possible_duplicate"], false, "aucun homonyme : false");
    assert_eq!(
        body["id"].as_str().unwrap().len(),
        36,
        "id VARCHAR(36) uuid4"
    );
    // created_at/updated_at rfc3339 (shape du plan).
    chrono::DateTime::parse_from_rfc3339(body["created_at"].as_str().unwrap())
        .expect("created_at rfc3339");
    chrono::DateTime::parse_from_rfc3339(body["updated_at"].as_str().unwrap())
        .expect("updated_at rfc3339");

    // Options omises → null dans la shape (dossier_ref/notes TEXT NULL).
    let (status, body) = serve(
        router,
        request(
            "POST",
            "/api/persons",
            Some(&manager),
            Some(json!({"kind": "salarie", "nom": "Martin", "prenom": "Claire"})),
        ),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert!(body["dossier_ref"].is_null(), "dossier_ref omis → null : {body}");
    assert!(body["notes"].is_null(), "notes omises → null : {body}");

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// Validation 422 — shape pydantic (nom/prenom vides, kind invalide)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_person_validation_422_pydantic_shape() {
    let Some(db) = setup_test_db().await else { return };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());

    let manager = common::token_for(&key, "chef", "manager");

    // nom vide → 422 pydantic shape, loc ["body","nom"].
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&manager),
            Some(json!({"kind": "client", "nom": "", "prenom": "Alain"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": [{
            "type": "string_too_short",
            "loc": ["body", "nom"],
            "msg": "String should have at least 1 character",
            "input": "",
            "ctx": {"min_length": 1},
        }]}),
        "shape pydantic v2 byte-exact : {body}"
    );

    // prenom vide → loc ["body","prenom"].
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&manager),
            Some(json!({"kind": "client", "nom": "Dupont", "prenom": ""})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["detail"][0]["loc"], json!(["body", "prenom"]), "{body}");

    // kind hors {client, salarie} → 422 shape enum, rien écrit.
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&manager),
            Some(json!({"kind": "inconnu", "nom": "Dupont", "prenom": "Alain"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"][0]["type"], "enum",
        "miroir pydantic enum : {body}"
    );
    assert_eq!(body["detail"][0]["loc"], json!(["body", "kind"]), "{body}");

    // Rien n'a été écrit (4 validations rejetées).
    let (_, total) = count_persons(&router, &manager).await;
    assert_eq!(total, 0, "aucune fiche écrite : total={total}");

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// Garde homonymes — 201 + possible_duplicate:true, JAMAIS 409 (Review Focus 3)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn duplicate_person_returns_201_with_warning() {
    let Some(db) = setup_test_db().await else { return };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());
    let manager = common::token_for(&key, "chef", "manager");

    let payload = json!({"kind": "client", "nom": "Dupont", "prenom": "Alain"});
    let (status, first) = serve(
        router.clone(),
        request("POST", "/api/persons", Some(&manager), Some(payload.clone())),
    )
    .await;
    assert_eq!(status, 201, "{first}");
    assert_eq!(first["possible_duplicate"], false, "première : pas d'homonyme");

    // Homonyme EXACT actif → 201 (jamais bloquant) + avertissement.
    let (status, second) = serve(
        router.clone(),
        request("POST", "/api/persons", Some(&manager), Some(payload)),
    )
    .await;
    assert_eq!(status, 201, "homonyme : JAMAIS 409 : {second}");
    assert_eq!(
        second["possible_duplicate"], true,
        "garde homonymes active : {second}"
    );

    // Casse-insensible (lower(nom), lower(prenom)).
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&manager),
            Some(json!({"kind": "client", "nom": "DUPONT", "prenom": "alain"})),
        ),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["possible_duplicate"], true, "comparaison lower() : {body}");

    // kind différent → PAS un homonyme.
    let (status, body) = serve(
        router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&manager),
            Some(json!({"kind": "salarie", "nom": "Dupont", "prenom": "Alain"})),
        ),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["possible_duplicate"], false, "kind distinct : {body}");

    // 4 lignes réellement écrites (aucun refus, homonymes légitimes).
    let (_, total) = count_persons(&router, &manager).await;
    assert_eq!(total, 4, "toutes les fiches créées : total={total}");

    // Fiche homonyme ARCHIVÉE (actif=false) → ne déclenche PAS la garde
    // (seule une fiche ACTIVE compte, spec §4). On archive TOUTES les
    // Dupont/Alain clients actives pour isoler ce cas.
    let pool_check = fresh_pool(&db.url).await;
    sqlx::query(
        "UPDATE persons SET actif = false \
         WHERE kind = 'client' AND lower(nom) = 'dupont' AND lower(prenom) = 'alain' AND actif",
    )
    .execute(&pool_check)
    .await
    .expect("archivage direct des homonymes actives");
    pool_check.close().await;
    let (status, body) = serve(
        router,
        request(
            "POST",
            "/api/persons",
            Some(&manager),
            Some(json!({"kind": "client", "nom": "Dupont", "prenom": "Alain"})),
        ),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(
        body["possible_duplicate"], false,
        "fiches archivées ≠ homonyme actif : {body}"
    );

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// GET liste — filtres kind/q, tri nom,prenom, shape paginée
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_persons_filters_kind_and_q() {
    let Some(db) = setup_test_db().await else { return };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());

    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");

    let seed = [
        ("client", "Dupont", "Bernard", "D-1"),
        ("client", "Dupont", "Alain", "D-2"),
        ("salarie", "Martin", "Claire", "SAL-42"),
    ];
    for (kind, nom, prenom, dossier) in seed {
        let (status, body) = serve(
            router.clone(),
            request(
                "POST",
                "/api/persons",
                Some(&manager),
                Some(json!({"kind": kind, "nom": nom, "prenom": prenom, "dossier_ref": dossier})),
            ),
        )
        .await;
        assert_eq!(status, 201, "{body}");
    }

    // Liste nue paginée : shape {items,total,page,page_size}, défauts 1/20.
    let (status, list) = serve(
        router.clone(),
        request("GET", "/api/persons", Some(&user), None),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(list["total"], 3, "{list}");
    assert_eq!(list["page"], 1);
    assert_eq!(list["page_size"], 20);
    assert_eq!(list["items"].as_array().unwrap().len(), 3);

    // Tri nom, prenom : Dupont/Alain avant Dupont/Bernard.
    let names: Vec<String> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| format!("{} {}", p["nom"].as_str().unwrap(), p["prenom"].as_str().unwrap()))
        .collect();
    assert_eq!(
        names,
        vec!["Dupont Alain", "Dupont Bernard", "Martin Claire"],
        "ORDER BY nom, prenom : {names:?}"
    );

    // Filtre kind.
    let (status, list) = serve(
        router.clone(),
        request("GET", "/api/persons?kind=client", Some(&user), None),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(list["total"], 2, "kind=client : {list}");
    assert!(list["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["kind"] == "client"));

    // q : ILIKE nom.
    let (_, list) = serve(
        router.clone(),
        request("GET", "/api/persons?q=dupont", Some(&user), None),
    )
    .await;
    assert_eq!(list["total"], 2, "q ILIKE insensible à la casse : {list}");

    // q : ILIKE prenom, fragment.
    let (_, list) = serve(
        router.clone(),
        request("GET", "/api/persons?q=ala", Some(&user), None),
    )
    .await;
    assert_eq!(list["total"], 1, "q sur prenom : {list}");
    assert_eq!(list["items"][0]["prenom"], "Alain");

    // q : ILIKE dossier_ref.
    let (_, list) = serve(
        router.clone(),
        request("GET", "/api/persons?q=SAL-4", Some(&user), None),
    )
    .await;
    assert_eq!(list["total"], 1, "q sur dossier_ref : {list}");
    assert_eq!(list["items"][0]["dossier_ref"], "SAL-42");

    // Filtres combinables.
    let (_, list) = serve(
        router,
        request("GET", "/api/persons?kind=client&q=bern", Some(&user), None),
    )
    .await;
    assert_eq!(list["total"], 1, "kind + q combinés : {list}");
    assert_eq!(list["items"][0]["prenom"], "Bernard");

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// Pagination — page/page_size, cap silencieux 100
// ---------------------------------------------------------------------------

#[tokio::test]
async fn pagination_caps_page_size() {
    let Some(db) = setup_test_db().await else { return };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());

    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    for i in 1..=3 {
        let (status, body) = serve(
            router.clone(),
            request(
                "POST",
                "/api/persons",
                Some(&manager),
                Some(json!({"kind": "client", "nom": format!("Nom{i:03}"), "prenom": "P"})),
            ),
        )
        .await;
        assert_eq!(status, 201, "{body}");
    }

    // page_size=2 : 2 items en page 1, total complet.
    let (_, list) = serve(
        router.clone(),
        request("GET", "/api/persons?page=1&page_size=2", Some(&user), None),
    )
    .await;
    assert_eq!(list["total"], 3, "total = comptage filtré : {list}");
    assert_eq!(list["page"], 1);
    assert_eq!(list["page_size"], 2);
    assert_eq!(list["items"].as_array().unwrap().len(), 2);

    // Page 2 : le reste.
    let (_, list) = serve(
        router.clone(),
        request("GET", "/api/persons?page=2&page_size=2", Some(&user), None),
    )
    .await;
    assert_eq!(list["page"], 2);
    assert_eq!(list["items"].as_array().unwrap().len(), 1);

    // page_size=500 → cap silencieux 100 (contrat du plan).
    let (_, list) = serve(
        router.clone(),
        request("GET", "/api/persons?page_size=500", Some(&user), None),
    )
    .await;
    assert_eq!(list["page_size"], 100, "cap silencieux à 100 : {list}");

    // page_size=0 / page=0 → défauts sains (jamais d'offset négatif).
    let (status, list) = serve(
        router,
        request("GET", "/api/persons?page=0&page_size=0", Some(&user), None),
    )
    .await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(list["page"], 1, "page=0 → 1 : {list}");
    assert_eq!(list["page_size"], 20, "page_size=0 → défaut 20 : {list}");

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// GET /{id} — fiche + documents vides (branché Task 7), 404
// ---------------------------------------------------------------------------

#[tokio::test]
async fn get_person_detail_and_404() {
    let Some(db) = setup_test_db().await else { return };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());

    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");

    // Absente → 404 « Fiche introuvable » (byte-exact).
    let (status, body) = serve(
        router.clone(),
        request(
            "GET",
            "/api/persons/00000000-0000-0000-0000-000000000000",
            Some(&user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404);
    assert_eq!(body, json!({"detail": "Fiche introuvable"}), "{body}");

    // Existante → Person + documents: [] (Task 7 branchera les vraies).
    let (_, created) = serve(
        router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&manager),
            Some(json!({"kind": "client", "nom": "Durand", "prenom": "Zoé"})),
        ),
    )
    .await;
    assert_eq!(created["possible_duplicate"], false, "{created}");
    let id = created["id"].as_str().unwrap();
    let (status, body) = serve(
        router,
        request("GET", &format!("/api/persons/{id}"), Some(&user), None),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body["nom"], "Durand");
    assert_eq!(body["prenom"], "Zoé");
    assert_eq!(
        body["documents"],
        json!([]),
        "GET /{id} porte documents (vide jusqu'à Task 7) : {body}"
    );

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// PUT /{id} — édition manager, 404
// ---------------------------------------------------------------------------

#[tokio::test]
async fn put_person_updates_and_404() {
    let Some(db) = setup_test_db().await else { return };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());

    let manager = common::token_for(&key, "chef", "manager");

    let (_, created) = serve(
        router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&manager),
            Some(json!({"kind": "client", "nom": "Lefevre", "prenom": "Marc"})),
        ),
    )
    .await;
    let id = created["id"].as_str().unwrap();

    // Absente → 404 « Fiche introuvable ».
    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            "/api/persons/00000000-0000-0000-0000-000000000000",
            Some(&manager),
            Some(json!({"kind": "client", "nom": "X", "prenom": "Y"})),
        ),
    )
    .await;
    assert_eq!(status, 404);
    assert_eq!(body, json!({"detail": "Fiche introuvable"}), "{body}");

    // Édition → 200, champs mis à jour.
    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            &format!("/api/persons/{id}"),
            Some(&manager),
            Some(json!({
                "kind": "client",
                "nom": "Lefevre",
                "prenom": "Marc-Antoine",
                "dossier_ref": "D-MAJ",
                "notes": "corrigé"
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["prenom"], "Marc-Antoine");
    assert_eq!(body["dossier_ref"], "D-MAJ");
    assert_eq!(body["notes"], "corrigé");

    // Validation au PUT : nom vide → 422.
    let (status, body) = serve(
        router.clone(),
        request(
            "PUT",
            &format!("/api/persons/{id}"),
            Some(&manager),
            Some(json!({"kind": "client", "nom": "", "prenom": "X"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// DELETE — soft si documents liés (FK), hard sinon, 404
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delete_person_soft_keeps_documents_table_link() {
    let Some(db) = setup_test_db().await else { return };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());

    let manager = common::token_for(&key, "chef", "manager");

    let (_, created) = serve(
        router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&manager),
            Some(json!({"kind": "client", "nom": "Rossi", "prenom": "Ana"})),
        ),
    )
    .await;
    let id = created["id"].as_str().unwrap();

    // Document lié inséré DIRECTEMENT en base (simule Task 7, FK respectée).
    let pool_doc = fresh_pool(&db.url).await;
    sqlx::query(
        "INSERT INTO documents (id, person_id, type_id, titre, filename, stored_path, \
         size_bytes, sha256, uploaded_by) \
         VALUES ($1, $2, $3, 'Contrat', 'contrat.pdf', 'client/x/contrat/d1_contrat.pdf', \
         10, $4, 'chef')",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(id)
    .bind(SEED_TYPE_CONTRAT)
    .bind(&"a".repeat(64))
    .execute(&pool_doc)
    .await
    .expect("insert document direct");
    pool_doc.close().await;

    // DELETE → soft : actif=false, message « Fiche archivée ».
    let (status, body) = serve(
        router.clone(),
        request("DELETE", &format!("/api/persons/{id}"), Some(&manager), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({"message": "Fiche archivée"}), "soft delete : {body}");

    // En base : actif=false, la fiche ET le document existent toujours (FK).
    let pool_check = fresh_pool(&db.url).await;
    let actif: (bool,) = sqlx::query_as("SELECT actif FROM persons WHERE id = $1")
        .bind(id)
        .fetch_one(&pool_check)
        .await
        .expect("fiche toujours présente après soft delete");
    assert!(!actif.0, "soft delete : actif=false");
    let docs: (i64,) = sqlx::query_as("SELECT count(*) FROM documents WHERE person_id = $1")
        .bind(id)
        .fetch_one(&pool_check)
        .await
        .expect("documents intacts");
    assert_eq!(docs.0, 1, "le lien documents n'est jamais cassé");
    pool_check.close().await;

    state.pool.close().await;
    teardown_db(&db.name).await;
}

#[tokio::test]
async fn delete_person_hard_without_documents_then_404() {
    let Some(db) = setup_test_db().await else { return };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());

    let manager = common::token_for(&key, "chef", "manager");

    let (_, created) = serve(
        router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&manager),
            Some(json!({"kind": "salarie", "nom": "Petit", "prenom": "Léa"})),
        ),
    )
    .await;
    let id = created["id"].as_str().unwrap();

    // DELETE sans documents → hard : « Fiche supprimée ».
    let (status, body) = serve(
        router.clone(),
        request("DELETE", &format!("/api/persons/{id}"), Some(&manager), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({"message": "Fiche supprimée"}), "hard delete : {body}");

    // La ligne a disparu ; un second DELETE → 404.
    let pool_check = fresh_pool(&db.url).await;
    let rows: (i64,) = sqlx::query_as("SELECT count(*) FROM persons WHERE id = $1")
        .bind(id)
        .fetch_one(&pool_check)
        .await
        .expect("count persons");
    assert_eq!(rows.0, 0, "hard delete : ligne supprimée");
    pool_check.close().await;

    let (status, body) = serve(
        router.clone(),
        request("DELETE", &format!("/api/persons/{id}"), Some(&manager), None),
    )
    .await;
    assert_eq!(status, 404);
    assert_eq!(body, json!({"detail": "Fiche introuvable"}), "{body}");

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// Gates rôles — 401 sans token (byte-exact), 403 user sur écriture, viewer
// ---------------------------------------------------------------------------

#[tokio::test]
async fn person_requires_manager() {
    let Some(db) = setup_test_db().await else { return };
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    let router = app_router(state.clone());

    let user = common::token_for(&key, "alice", "user");
    let viewer = common::token_for(&key, "viewer1", "viewer");
    let manager = common::token_for(&key, "chef", "manager");

    // 401 sans token sur GET et POST (message hub-client byte-exact, G7).
    for (method, uri) in [
        ("GET", "/api/persons"),
        ("POST", "/api/persons"),
        ("GET", "/api/persons/00000000-0000-0000-0000-000000000000"),
        ("DELETE", "/api/persons/00000000-0000-0000-0000-000000000000"),
    ] {
        let body = if method == "POST" {
            Some(json!({"kind": "client", "nom": "N", "prenom": "P"}))
        } else {
            None
        };
        let (status, body) = serve(router.clone(), request(method, uri, None, body)).await;
        assert_eq!(status, 401, "{method} {uri}");
        assert_eq!(
            body["detail"], "Token d'authentification requis",
            "{method} {uri} — message hub-client byte-exact : {body}"
        );
    }

    // GET : user suffit (lecture), viewer → 403 « Requis: user ».
    let (status, body) = serve(
        router.clone(),
        request("GET", "/api/persons", Some(&user), None),
    )
    .await;
    assert_eq!(status, 200, "lecture ouverte au rôle user : {body}");

    let (status, body) = serve(
        router.clone(),
        request("GET", "/api/persons", Some(&viewer), None),
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: user, Actuel: viewer"}),
        "{body}"
    );

    // Écriture : user → 403 « Rôle insuffisant. Requis: manager, Actuel: user »
    // (message byte-exact du plan).
    let cases = [
        (
            "POST",
            "/api/persons".to_string(),
            Some(json!({"kind": "client", "nom": "N", "prenom": "P"})),
        ),
        (
            "PUT",
            "/api/persons/00000000-0000-0000-0000-000000000000".to_string(),
            Some(json!({"kind": "client", "nom": "N", "prenom": "P"})),
        ),
        (
            "DELETE",
            "/api/persons/00000000-0000-0000-0000-000000000000".to_string(),
            None,
        ),
    ];
    for (method, uri, body) in cases {
        let (status, body) = serve(router.clone(), request(method, &uri, Some(&user), body)).await;
        assert_eq!(status, 403, "{method} {uri}");
        assert_eq!(
            body,
            json!({"detail": "Rôle insuffisant. Requis: manager, Actuel: user"}),
            "{method} {uri} — message byte-exact : {body}"
        );
    }

    // manager passe partout (write OK, GET OK).
    let (status, _) = serve(
        router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&manager),
            Some(json!({"kind": "client", "nom": "Ok", "prenom": "Mgr"})),
        ),
    )
    .await;
    assert_eq!(status, 201);

    state.pool.close().await;
    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Comptage direct via l'API (rôle manager) — total de la liste nue paginée.
async fn count_persons(router: &axum::Router, manager: &str) -> (axum::http::StatusCode, i64) {
    let (status, list) = serve(router.clone(), request("GET", "/api/persons", Some(manager), None)).await;
    let total = list["total"].as_i64().unwrap_or(-1);
    (status, total)
}
