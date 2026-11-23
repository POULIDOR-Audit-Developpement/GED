// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests rétention (Task 5, plan 2026-11-22-ged-am-v2) — calcul
//! `retention_until` et recalculateurs hookés.
//!
//! Formule canonique (spec v2) : `retention_until =
//! (COALESCE(date_fin, date_du_document, created_at::date) +
//! make_interval(years => t.retention_years))::date` ; `retention_years
//! NULL` → `retention_until` NULL. La « date du document » du plan est
//! portée par la colonne `date_debut` du schéma v1 (aucune colonne
//! `document_date` dans la migration 002 appliquée).
//!
//! Pinés :
//! - upload : `date_fin` + 3 ans → base `date_fin` (2025-06-01 →
//!   2028-06-01) ; sans dates (type 5 ans, créé aujourd'hui) → +5 ans ;
//!   `retention_years` NULL → `retention_until` NULL ;
//! - clôture fiche (soft delete, doc sans dates) → base = date de clôture
//!   (created_at antérieur ignoré) ;
//! - PUT type `retention_years` 3 → 7 : les documents du type sont
//!   recalculés ;
//! - prolongation manuelle (PUT `retention_until`) PRÉSERVÉE quand aucune
//!   date ne change ; recalculée dès qu'une date change (règle « QUE si »).
//!
//! Cloisonnement (Task 3) : fixtures en visibilité complète. PostgreSQL
//! réel jetable, skip gracieux sans `HUB_TEST_DATABASE_URL`.

mod common;

use std::sync::Arc;

use chrono::{Months, NaiveDate};
use common::{
    app_router, apply_app_migrations, file_part, fresh_pool, grant_domains, multipart_request,
    request, serve, setup_test_db, state_with_jwks, teardown_db, test_config, text_part,
};
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::MockServer;

/// id du type seedé `contrat` (both, rétention 5) — migration 001/002.
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";
/// id du type seedé `justificatif` (both, rétention 3) — migration 001/002.
const SEED_JUSTIFICATIF: &str = "86b2eb77-ae0e-49c8-a7c0-072f9dfce58c";

/// Contexte de test : router + state + tokens + tempdir uploads + DB.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    manager: String,
    admin: String,
    user: String,
    db_name: String,
}

async fn mount() -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let uploads = tempfile::tempdir().expect("tempdir uploads");
    let mut cfg = test_config(&server);
    cfg.insert(
        "UPLOADS_DIR".to_string(),
        uploads.path().to_string_lossy().to_string(),
    );
    let state = state_with_jwks(&server, pool, &key, cfg).await;
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let manager = common::token_for(&key, "chef", "manager");
    let admin = common::token_for(&key, "root", "admin");
    let user = common::token_for(&key, "alice", "user");
    Some(Ctx {
        router: app_router(state.clone()),
        state,
        manager,
        admin,
        user,
        db_name: db.name,
    })
}

impl Ctx {
    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// INSERT direct d'un type (applies_to both, domain both) avec durée de
/// conservation — retourne son id.
async fn insert_type(ctx: &Ctx, code: &str, retention_years: Option<i32>) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO document_types (id, code, libelle, applies_to, sort_order, domain, \
         retention_years) VALUES ($1, $2, $2, 'both', 60, 'both', $3)",
    )
    .bind(&id)
    .bind(code)
    .bind(retention_years)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct type");
    id
}

/// Upload d'un document (sans fiche : type both) avec date_fin optionnelle.
async fn upload_doc(
    ctx: &Ctx,
    type_id: &str,
    date_fin: Option<&str>,
) -> (axum::http::StatusCode, Value) {
    let mut parts = vec![
        file_part("files", "doc.pdf", "application/pdf", b"d".to_vec()),
        text_part("type_id", type_id),
    ];
    if let Some(date) = date_fin {
        parts.push(text_part("date_fin", date));
    }
    serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await
}

/// retention_until lu EN BASE (source de vérité, hors shape item).
async fn retention_of(ctx: &Ctx, doc_id: &str) -> Option<NaiveDate> {
    sqlx::query_as::<_, (Option<NaiveDate>,)>(
        "SELECT retention_until FROM documents WHERE id = $1",
    )
    .bind(doc_id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("lecture retention_until")
    .0
}

/// Date + N années calendaires (miroir make_interval(years => N)).
fn plus_years(base: NaiveDate, years: u32) -> NaiveDate {
    base.checked_add_months(Months::new(12 * years))
        .expect("addition années")
}

/// Fiche créée via l'API (manager) — retourne son id.
async fn create_person(ctx: &Ctx, nom: &str) -> String {
    create_person_kind(ctx, "client", nom).await
}

async fn create_person_kind(ctx: &Ctx, kind: &str, nom: &str) -> String {
    let (_, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&ctx.manager),
            Some(json!({"kind": kind, "nom": nom, "prenom": "Test"})),
        ),
    )
    .await;
    body["id"].as_str().unwrap().to_string()
}

// ---------------------------------------------------------------------------
// Upload — base date_fin, base created_at, retention_years NULL
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_base_date_fin_plus_type_years() {
    let Some(ctx) = mount().await else { return };
    let type_id = insert_type(&ctx, "bail-3ans", Some(3)).await;

    // date_fin = 2025-06-01 + 3 ans → 2028-06-01 (hook upload, chaque doc).
    let (status, body) = upload_doc(&ctx, &type_id, Some("2025-06-01")).await;
    assert_eq!(status, 201, "{body}");
    let item = &body.as_array().unwrap()[0];
    assert_eq!(
        item["retention_until"], "2028-06-01",
        "base date_fin + retention_years : {item}"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn upload_no_dates_base_created_at() {
    let Some(ctx) = mount().await else { return };
    let type_id = insert_type(&ctx, "justif-5ans", Some(5)).await;

    // Sans dates → base = created_at (aujourd'hui) + 5 ans.
    let (status, body) = upload_doc(&ctx, &type_id, None).await;
    assert_eq!(status, 201, "{body}");
    let item = &body.as_array().unwrap()[0];
    let attendu = plus_years(chrono::Utc::now().date_naive(), 5);
    assert_eq!(
        item["retention_until"],
        json!(attendu.to_string()),
        "base created_at + 5 ans : {item}"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn upload_retention_years_null_means_never() {
    let Some(ctx) = mount().await else { return };
    // `diplome` est seedé retention_years NULL (migration 002) — un doc de
    // ce type n'a PAS de date de purge automatique.
    let diplome_id = sqlx::query_as::<_, (String,)>(
        "SELECT id FROM document_types WHERE code = 'diplome'",
    )
    .fetch_one(&ctx.state.pool)
    .await
    .expect("type diplome seedé")
    .0;

    // NB : diplome applies_to salarie — l'upload typé exige une résolution
    // proxy-metier (hors périmètre de ce test rétention) : document inséré
    // en DIRECT avec une identité salarié (CHECK ext_complete respecté).
    let doc_id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, ext_source, ext_kind, ext_id, ext_nom) \
         VALUES ($1, $2, 'diplome', 'diplome.pdf', 'bulk/diplome.pdf', 'application/pdf', \
         10, $3, 'tester', 'philia', 'salarie', '77', 'Salarié')",
    )
    .bind(&doc_id)
    .bind(&diplome_id)
    .bind("0".repeat(64))
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct document diplome");

    assert!(
        retention_of(&ctx, &doc_id).await.is_none(),
        "retention_years NULL → retention_until NULL (jamais purgée)"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Clôture fiche — base = date de clôture (docs sans dates)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn person_closure_rebases_open_documents() {
    let Some(ctx) = mount().await else { return };
    let type_id = insert_type(&ctx, "dossier-5ans", Some(5)).await;
    let person_id = create_person(&ctx, "Fermé").await;

    // Doc sans dates, créé il y a 10 jours (INSERT direct — backdate du
    // created_at pour DISTINGUER la base created_at de la base clôture).
    let doc_id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, person_id, type_id, titre, filename, stored_path, \
         mime_type, size_bytes, sha256, uploaded_by, created_at, updated_at) \
         VALUES ($1, $2, $3, 'ancien', 'ancien.pdf', 'test/ancien.pdf', \
         'application/pdf', 10, $4, 'tester', NOW() - interval '10 days', \
         NOW() - interval '10 days')",
    )
    .bind(&doc_id)
    .bind(&person_id)
    .bind(&type_id)
    .bind("0".repeat(64))
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct document backdaté");

    // DELETE fiche → soft (documents liés) → clôture = aujourd'hui.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/persons/{person_id}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({"message": "Fiche archivée"}), "{body}");

    // Base = date de CLÔTURE (+5 ans), PAS created_at (+5 ans) : les deux
    // diffèrent de 10 jours — la vérification les distingue.
    let attendu = plus_years(chrono::Utc::now().date_naive(), 5);
    assert_eq!(
        retention_of(&ctx, &doc_id).await,
        Some(attendu),
        "clôture fiche → base = date de clôture"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// PUT type retention_years 3 → 7 — documents du type recalculés
// ---------------------------------------------------------------------------

#[tokio::test]
async fn put_type_years_recomputes_documents() {
    let Some(ctx) = mount().await else { return };
    let code = "bail-recalc";
    let type_id = insert_type(&ctx, code, Some(3)).await;

    // Doc du type : 2025-06-01 + 3 ans.
    let (status, body) = upload_doc(&ctx, &type_id, Some("2025-06-01")).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(
        body.as_array().unwrap()[0]["retention_until"],
        "2028-06-01",
        "prérequis : 3 ans"
    );

    // PUT type : retention_years 3 → 7 (écritures types = ADMIN, miroir v1 ;
    // code/libellé/applies_to requis) → le document du type est recalculé.
    let admin = &ctx.admin;
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/document-types/{type_id}"),
            Some(&admin),
            Some(json!({
                "code": code,
                "libelle": "Bail recalc",
                "applies_to": "both",
                "sort_order": 60,
                "retention_years": 7,
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    let (_, list) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents?type_id={type_id}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(
        list["items"][0]["retention_until"],
        "2032-06-01",
        "3 → 7 ans recalculés : {list}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Prolongation manuelle — préservée sans changement de date, recalculée sinon
// ---------------------------------------------------------------------------

#[tokio::test]
async fn manual_prolongation_preserved_when_dates_unchanged() {
    let Some(ctx) = mount().await else { return };
    let type_id = insert_type(&ctx, "dossier-5ans", Some(5)).await;

    let (status, body) = upload_doc(&ctx, &type_id, None).await;
    assert_eq!(status, 201, "{body}");
    let doc_id = body.as_array().unwrap()[0]["id"].as_str().unwrap().to_string();

    // Prolongation manuelle (Task 4) : 2030-12-31.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"retention_until": "2030-12-31"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["retention_until"], "2030-12-31", "{body}");

    // PUT SANS changement de date (titre seul) → prolongation PRÉSERVÉE
    // (le hook ne recalcule QUE si date_debut/date_fin changent).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"titre": "Renommé"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["retention_until"], "2030-12-31",
        "prolongation préservée (aucune date changée) : {body}"
    );

    // PUT AVEC changement de date_fin → recalcul (la prolongation est
    // écrasée : la règle « QUE si une date change » joue dans les deux sens).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"date_fin": "2026-06-30"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["retention_until"], "2031-06-30",
        "date_fin changée → recalcul type : {body}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// PUT type_id changé — la source retention_years du document change → recalcul
// (ruling contrôleur : dates changées OU type_id changé)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn put_type_change_recomputes_retention() {
    let Some(ctx) = mount().await else { return };

    // Doc justificatif (3 ans, both) avec date_fin fixe → 2025-06-01 + 3 ans.
    let (status, body) = upload_doc(&ctx, SEED_JUSTIFICATIF, Some("2025-06-01")).await;
    assert_eq!(status, 201, "{body}");
    let doc_id = body.as_array().unwrap()[0]["id"].as_str().unwrap().to_string();
    assert_eq!(
        body.as_array().unwrap()[0]["retention_until"], "2028-06-01",
        "prérequis : 3 ans (justificatif) : {body}"
    );

    // PUT type_id → contrat (5 ans), AUCUNE date changée : la source
    // retention_years du document change → recalcul sur la MÊME base.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"type_id": SEED_CONTRAT})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["type_code"], "contrat", "{body}");
    assert_eq!(
        body["retention_until"], "2030-06-01",
        "changement de type → recalcul 3→5 ans à base date_fin inchangée : {body}"
    );

    ctx.teardown().await;
}
