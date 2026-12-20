// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests « type de document optionnel » (design 2026-11-29-ged-generalisation,
//! Tasks 2 et 3) — upload sans type / `type_ids` par fichier, lecture,
//! filtres et édition avec `documents.type_id` NULL.
//!
//! Pinés :
//! - Task 2 (upload) : aucun champ type → 201 (`type_id`/`type_code`/
//!   `type_libelle` null) ; champ `type_ids` (JSON `[string|null,…]` aligné
//!   sur l'ordre d'arrivée des parties `files`) prioritaire sur `type_id`
//!   (rétro-compat) ; lot mixte ; longueur incohérente → 422 « autant
//!   d'entrées » ; JSON invalide → 422 « type_ids invalide » ;
//!   document général sans type → 201 (avant : 422 « Type requis ») ;
//! - Task 3 (lecture/édition) : filtre `sans_type=true` (liste), visibilité
//!   « doc sans type = visible par tous » (clause domaine), PUT
//!   `{"type_id": null}` efface / absent = inchangé, doc Meili avec
//!   `type_*` null mais clés PRÉSENTES (attributs filterables) ;
//! - Review finale (2026-11-29) : PUT changement OU vidage de type →
//!   réindexation planifiée (`search_status` repasse à `pending` + job
//!   extract enqueue), type inchangé → rien.
//!
//! PostgreSQL réel jetable via `HUB_TEST_DATABASE_URL` (skip gracieux sans).

mod common;

use common::{
    app_router, apply_app_migrations, file_part, fresh_pool, grant_domains, multipart_request,
    request, serve, setup_test_db, state_with_jwks, teardown_db, test_config, text_part,
};
use ged_am::routes::documents::{meili_doc_json, DocumentRow};
use serde_json::{json, Value};
use wiremock::MockServer;

/// id du type seedé `contrat` (both, migration 001).
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";
/// id du type seedé `facture` (both, rétention 10 ans — migration 006).
const SEED_FACTURE: &str = "85b08343-8246-4b7a-a371-a4559e5b5e82";

/// Contexte de test — miroir de `test_document_types.rs` (setup inline) :
/// DB jetable + JWKS simulés + router ; habilitations complètes pour les
/// subs métier (chef manager / alice user — le cloisonnement v2 rend les
/// types « both » invisibles d'un user SANS habilitation).
struct Ctx {
    router: axum::Router,
    pool: sqlx::PgPool,
    manager: String,
    user: String,
    db_name: String,
}

async fn mount() -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    Some(Ctx {
        router: app_router(state.clone()),
        pool: state.pool.clone(),
        manager,
        user,
        db_name: db.name,
    })
}

impl Ctx {
    async fn teardown(self) {
        self.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

// ---------------------------------------------------------------------------
// Task 2 — upload sans type / type_ids par fichier
// ---------------------------------------------------------------------------

/// 1 fichier, AUCUN champ type → 201, item avec type_id/type_code/
/// type_libelle null (avant : 422 shape « Field required »).
#[tokio::test]
async fn upload_without_type_201_null() {
    let Some(ctx) = mount().await else { return };
    let parts = [file_part(
        "files",
        "sans-type.pdf",
        "application/pdf",
        b"st".to_vec(),
    )];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let items = body["items"]
        .as_array()
        .expect("tableau nu d'items : {body}");
    assert_eq!(items.len(), 1, "{body}");
    let item = &items[0];
    assert!(item["type_id"].is_null(), "type_id null : {item}");
    assert!(item["type_code"].is_null(), "type_code null : {item}");
    assert!(item["type_libelle"].is_null(), "type_libelle null : {item}");
    assert_eq!(
        item["id"].as_str().unwrap().len(),
        36,
        "item complet : {item}"
    );

    ctx.teardown().await;
}

/// Lot mixte : `type_ids` `[null, contrat]` — l'ordre suit l'ARRIVÉE des
/// parties `files` ; le champ est prioritaire sur `type_id` (rétro-compat).
#[tokio::test]
async fn upload_type_ids_mixed_lot() {
    let Some(ctx) = mount().await else { return };
    let parts = [
        file_part("files", "libre.pdf", "application/pdf", b"a".to_vec()),
        file_part("files", "contrat.pdf", "application/pdf", b"b".to_vec()),
        text_part("type_ids", &format!(r#"[null, "{SEED_CONTRAT}"]"#)),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let items = body["items"].as_array().expect("tableau nu : {body}");
    assert_eq!(items.len(), 2, "{body}");
    assert!(
        items[0]["type_id"].is_null(),
        "fichier 1 sans type : {body}"
    );
    assert!(
        items[1]["type_id"] == json!(SEED_CONTRAT),
        "fichier 2 typé contrat : {body}"
    );
    assert_eq!(items[1]["type_code"], "contrat", "{body}");
    assert_eq!(items[1]["type_libelle"], "Contrat", "{body}");

    ctx.teardown().await;
}

/// `type_ids` trop court → 422 « autant d'entrées », AUCUN INSERT (le lot
/// entier est refusé avant toute écriture).
#[tokio::test]
async fn upload_type_ids_wrong_length_422() {
    let Some(ctx) = mount().await else { return };
    let parts = [
        file_part("files", "x.pdf", "application/pdf", b"x".to_vec()),
        text_part("type_ids", "[]"),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert!(
        body["detail"]
            .as_str()
            .expect("détail string")
            .contains("autant d'entrées"),
        "message longueur : {body}"
    );

    // Aucun INSERT : la liste est vide ET la table documents aussi.
    let (status, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(list["items"].as_array().unwrap().len(), 0, "{list}");
    let count: (i64,) = sqlx::query_as("SELECT count(*) FROM documents")
        .fetch_one(&ctx.pool)
        .await
        .expect("count documents");
    assert_eq!(count.0, 0, "aucun INSERT : {}", count.0);

    ctx.teardown().await;
}

/// `type_ids` non-JSON → 422 « type_ids invalide ».
#[tokio::test]
async fn upload_type_ids_bad_json_422() {
    let Some(ctx) = mount().await else { return };
    let parts = [
        file_part("files", "x.pdf", "application/pdf", b"x".to_vec()),
        text_part("type_ids", "{oops"),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert!(
        body["detail"]
            .as_str()
            .expect("détail string")
            .contains("type_ids invalide"),
        "message JSON invalide : {body}"
    );

    ctx.teardown().await;
}

/// Document général (aucune identité) SANS type → 201 (avant : 422
/// « Type requis » — le type n'est plus exigé pour les documents généraux).
#[tokio::test]
async fn upload_general_without_type_201() {
    let Some(ctx) = mount().await else { return };
    let parts = [file_part(
        "files",
        "general.pdf",
        "application/pdf",
        b"g".to_vec(),
    )];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let items = body["items"].as_array().expect("tableau nu : {body}");
    assert!(items[0]["type_id"].is_null(), "{body}");
    assert!(items[0]["personName"].is_null(), "général : {body}");

    ctx.teardown().await;
}
// ---------------------------------------------------------------------------
// Task 3 — lecture, filtres, édition avec type nullable
// ---------------------------------------------------------------------------

/// 1 doc typé (contrat) + 1 doc sans type : `sans_type=true` ne renvoie QUE
/// le doc sans type ; sans filtre les DEUX sont visibles (clause domaine
/// `OR d.type_id IS NULL` — un doc sans type est visible par tout habilité).
#[tokio::test]
async fn list_sans_type_filter() {
    let Some(ctx) = mount().await else { return };
    // Doc typé contrat.
    let parts = [
        file_part("files", "type.pdf", "application/pdf", b"t".to_vec()),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    // Doc sans type.
    let parts = [file_part(
        "files",
        "libre.pdf",
        "application/pdf",
        b"l".to_vec(),
    )];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");

    // Filtre sans_type=true → uniquement le doc sans type.
    let (status, list) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents?sans_type=true",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{list}");
    let items = list["items"].as_array().expect("items : {list}");
    assert_eq!(items.len(), 1, "un seul doc sans type : {list}");
    assert!(items[0]["type_id"].is_null(), "{list}");

    // Ruling C1 : absent ou ≠ 'true' = AUCUN filtre — sans_type=false →
    // les 2 documents, même résultat que sans le paramètre.
    let (status, list) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents?sans_type=false",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(
        list["items"].as_array().unwrap().len(),
        2,
        "sans_type=false : aucun filtre : {list}"
    );

    // Sans filtre → les 2 documents.
    let (status, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(list["items"].as_array().unwrap().len(), 2, "{list}");

    ctx.teardown().await;
}

/// PUT `{"type_id": null}` efface le type ; PUT `{"type_id": facture}` le
/// change ; PUT sans champ type_id = inchangé (Review Focus 4).
#[tokio::test]
async fn put_type_id_semantics() {
    let Some(ctx) = mount().await else { return };
    // Doc typé contrat, sans identité (général).
    let parts = [
        file_part("files", "c.pdf", "application/pdf", b"c".to_vec()),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let doc_id = body["items"].as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // PUT type_id null → 200, type effacé.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"type_id": null})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["type_id"].is_null(), "type effacé : {body}");
    // Re-lecture (détail) : type_id null persisté.
    let (_, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert!(body["type_id"].is_null(), "persisté null : {body}");

    // PUT type_id = facture → type_code « facture ».
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"type_id": SEED_FACTURE})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["type_id"], json!(SEED_FACTURE), "{body}");
    assert_eq!(body["type_code"], "facture", "{body}");

    // PUT SANS champ type_id → type inchangé (facture).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"titre": "Titre modifié"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["type_id"], json!(SEED_FACTURE), "inchangé : {body}");
    assert_eq!(body["type_code"], "facture", "{body}");

    ctx.teardown().await;
}

/// Helpers locaux — miroir `test_worker.rs` (`search_status_of`,
/// `extract_job_count`) : pins directs en base.
async fn search_status_of(pool: &sqlx::PgPool, doc_id: &str) -> String {
    sqlx::query_as::<_, (String,)>("SELECT search_status FROM documents WHERE id = $1")
        .bind(doc_id)
        .fetch_one(pool)
        .await
        .expect("lecture search_status")
        .0
}

async fn extract_job_count(pool: &sqlx::PgPool, doc_id: &str) -> i64 {
    sqlx::query_as::<_, (i64,)>(
        "SELECT count(*) FROM jobs WHERE document_id = $1 AND job_type = 'extract'",
    )
    .bind(doc_id)
    .fetch_one(pool)
    .await
    .expect("count jobs extract")
    .0
}

/// Simule le worker : extraction + sync Meili consommés (search_status='indexed').
async fn set_indexed(pool: &sqlx::PgPool, doc_id: &str) {
    sqlx::query("UPDATE documents SET search_status = 'indexed' WHERE id = $1")
        .bind(doc_id)
        .execute(pool)
        .await
        .expect("search_status indexed");
}

/// PUT changement de type OU vidage (`type_id: null`) → réindexation Meili
/// planifiée : `search_status` repasse à `pending` + UN job extract enqueue
/// (miroir exact de `reindex_document`) ; PUT SANS le champ type_id →
/// AUCUNE réindexation (status inchangé, pas de job en plus).
#[tokio::test]
async fn put_type_change_replans_search_reindex() {
    let Some(ctx) = mount().await else { return };
    // Doc typé contrat, sans identité (général).
    let parts = [
        file_part("files", "c.pdf", "application/pdf", b"c".to_vec()),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let doc_id = body["items"].as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Le worker a consommé le job d'upload (simulation) : 1 job extract,
    // search_status='indexed'.
    assert_eq!(extract_job_count(&ctx.pool, &doc_id).await, 1, "{doc_id}");
    set_indexed(&ctx.pool, &doc_id).await;
    assert_eq!(search_status_of(&ctx.pool, &doc_id).await, "indexed");

    // PUT changement de type → search_status repasse à 'pending' + 2e job.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"type_id": SEED_FACTURE})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["type_code"], "facture", "{body}");
    assert_eq!(
        body["search_status"], "pending",
        "réindexation planifiée : {body}"
    );
    assert_eq!(search_status_of(&ctx.pool, &doc_id).await, "pending");
    assert_eq!(
        extract_job_count(&ctx.pool, &doc_id).await,
        2,
        "job enqueue"
    );

    // PUT vidage (`type_id: null`) → idem : 'pending' + 3e job.
    set_indexed(&ctx.pool, &doc_id).await;
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"type_id": null})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["type_id"].is_null(), "{body}");
    assert_eq!(search_status_of(&ctx.pool, &doc_id).await, "pending");
    assert_eq!(
        extract_job_count(&ctx.pool, &doc_id).await,
        3,
        "job enqueue"
    );

    // PUT SANS le champ type_id → AUCUNE réindexation : 'indexed' conservé,
    // pas de job en plus.
    set_indexed(&ctx.pool, &doc_id).await;
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"titre": "Sans changement de type"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["search_status"], "indexed", "inchangé : {body}");
    assert_eq!(search_status_of(&ctx.pool, &doc_id).await, "indexed");
    assert_eq!(
        extract_job_count(&ctx.pool, &doc_id).await,
        3,
        "aucun job en plus"
    );

    ctx.teardown().await;
}

/// Doc Meili avec type_* None : les clés `type_code`/`type_libelle`/`domain`
/// restent PRÉSENTES (attributs filterables Meili — une clé absente ne
/// matcherait JAMAIS un filtre/facette) avec valeur null.
#[test]
fn meili_doc_json_null_type() {
    let row = DocumentRow {
        id: "d1".to_string(),
        type_id: None,
        titre: "Titre".to_string(),
        filename: "f.pdf".to_string(),
        stored_path: "general/none/non-classe/2026/11/d1.pdf".to_string(),
        mime_type: None,
        size_bytes: 1,
        sha256: "0".repeat(64),
        status: "actif".to_string(),
        date_debut: None,
        date_fin: None,
        notes: None,
        uploaded_by: "tester".to_string(),
        deleted_at: None,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        search_status: "pending".to_string(),
        retention_until: None,
        metadata: None,
        ext_source: None,
        ext_kind: None,
        ext_id: None,
        ext_nom: None,
        ext_prenom: None,
        type_code: None,
        type_libelle: None,
        type_domain: None,
        ai_suggested: false,
        ai_meta_suggested: false,
        ai_meta_keys: serde_json::json!([]),
        ai_opt_out: false,
        source_app: None,
    };
    let doc = meili_doc_json(&row, None);
    assert!(
        doc.get("type_code").is_some(),
        "clé type_code présente : {doc}"
    );
    assert_eq!(doc["type_code"], Value::Null, "{doc}");
    assert!(
        doc.get("type_libelle").is_some(),
        "clé type_libelle présente : {doc}"
    );
    assert_eq!(doc["type_libelle"], Value::Null, "{doc}");
    assert!(doc.get("domain").is_some(), "clé domain présente : {doc}");
    assert_eq!(doc["domain"], Value::Null, "{doc}");
}
