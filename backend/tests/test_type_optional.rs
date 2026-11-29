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
//!   `type_*` null mais clés PRÉSENTES (attributs filterables).
//!
//! PostgreSQL réel jetable via `HUB_TEST_DATABASE_URL` (skip gracieux sans).

mod common;

use common::{
    app_router, apply_app_migrations, file_part, fresh_pool, grant_domains, multipart_request,
    request, serve, setup_test_db, state_with_jwks, teardown_db, test_config, text_part,
};
use serde_json::json;
use wiremock::MockServer;

/// id du type seedé `contrat` (both, migration 001).
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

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
    let parts = [file_part("files", "sans-type.pdf", "application/pdf", b"st".to_vec())];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let items = body.as_array().expect("tableau nu d'items : {body}");
    assert_eq!(items.len(), 1, "{body}");
    let item = &items[0];
    assert!(item["type_id"].is_null(), "type_id null : {item}");
    assert!(item["type_code"].is_null(), "type_code null : {item}");
    assert!(item["type_libelle"].is_null(), "type_libelle null : {item}");
    assert_eq!(item["id"].as_str().unwrap().len(), 36, "item complet : {item}");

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
    let items = body.as_array().expect("tableau nu : {body}");
    assert_eq!(items.len(), 2, "{body}");
    assert!(items[0]["type_id"].is_null(), "fichier 1 sans type : {body}");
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
    let parts = [file_part("files", "general.pdf", "application/pdf", b"g".to_vec())];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let items = body.as_array().expect("tableau nu : {body}");
    assert!(items[0]["type_id"].is_null(), "{body}");
    assert!(items[0]["personName"].is_null(), "général : {body}");

    ctx.teardown().await;
}
