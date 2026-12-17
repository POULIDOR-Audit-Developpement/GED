// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests API des échéances (Task 8, plan 2026-11-20-ged-am) — spec GED §5
//! (`GET /api/deadlines?days=30`).
//!
//! Pinés :
//! - Review Focus 5 du plan : une échéance DÉPASSÉE (`date_fin` < today)
//!   reste présente — jamais exclue silencieusement ;
//! - `days` défaut 30, hors 1..365 (0, négatif, non numérique, > 365) →
//!   défaut 30 ; borne INCLUSE (`date_fin <= today + days`) ;
//! - document soft-deleted exclu, `date_fin` NULL exclu ;
//! - shape `DocumentItem` (réutilisation Task 7), tri `date_fin` ASC,
//!   UNE seule requête JOIN (person_*/type_* peuplés).
//!
//! Documents insérés DIRECTEMENT en base (la vue ne dépend que des lignes,
//! pas des fichiers) — PostgreSQL réel jetable, skip gracieux sans DB.

mod common;

use std::sync::Arc;

use common::{
    app_router, apply_app_migrations, fresh_pool, grant_domains, request, serve, setup_test_db,
    state_with_jwks, teardown_db, test_config,
};
use hub_client::state::AppState;
use serde_json::Value;
use wiremock::MockServer;

/// id du type seedé `contrat` (both) — migration 001.
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

/// Contexte de test : router + state + tokens + DB jetable.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    manager: String,
    user: String,
    db_name: String,
}

/// Montage complet : DB jetable + JWKS wiremock + router de l'app.
/// `None` → DB absente (skip gracieux).
async fn mount() -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let cfg = test_config(&server);
    let state = state_with_jwks(&server, pool, &key, cfg).await;
    // Cloisonnement v2 (Task 3) : fixtures v1 en visibilité complète
    // (habilitations en BASE) pour manager « chef » et user « alice ».
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    Some(Ctx {
        router: app_router(state.clone()),
        state,
        manager,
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

/// INSERT direct d'un document (sans fichier : la vue échéances ne lit que
/// la base) — retourne son id.
async fn insert_document(
    ctx: &Ctx,
    titre: &str,
    date_fin: Option<chrono::NaiveDate>,
    deleted: bool,
) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let stored_path = format!("test/{id}/contrat.pdf");
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, \
         mime_type, size_bytes, sha256, date_fin, uploaded_by) \
         VALUES ($1, $2, $3, $3, $4, 'application/pdf', 100, $5, $6, 'tester')",
    )
    .bind(&id)
    .bind(SEED_CONTRAT)
    .bind(titre)
    .bind(&stored_path)
    .bind("0".repeat(64))
    .bind(date_fin)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct document");
    if deleted {
        sqlx::query("UPDATE documents SET deleted_at = NOW() WHERE id = $1")
            .bind(&id)
            .execute(&ctx.state.pool)
            .await
            .expect("soft delete direct");
    }
    id
}

async fn get_deadlines(
    ctx: &Ctx,
    days: Option<&str>,
    token: Option<&str>,
) -> (axum::http::StatusCode, Value) {
    let uri = match days {
        Some(days) => format!("/api/deadlines?days={days}"),
        None => "/api/deadlines".to_string(),
    };
    serve(ctx.router.clone(), request("GET", &uri, token, None)).await
}

// ---------------------------------------------------------------------------
// Rouge/vert — overdue inclus (Review Focus 5), ordre croissant, shape
// ---------------------------------------------------------------------------

#[tokio::test]
async fn deadlines_include_overdue_and_upcoming() {
    let Some(ctx) = mount().await else { return };
    let today = chrono::Utc::now().date_naive();

    // 401 sans token (byte-exact hub-client) : lecture gated USER.
    let (status, body) = get_deadlines(&ctx, Some("30"), None).await;
    assert_eq!(status, 401, "{body}");
    assert_eq!(body["detail"], "Token d'authentification requis", "{body}");

    // 3 documents : dépassé (hier), imminent (+10 j), lointain (+400 j).
    let overdue = insert_document(
        &ctx,
        "Contrat dépassé",
        Some(today - chrono::Duration::days(1)),
        false,
    )
    .await;
    let soon = insert_document(
        &ctx,
        "Contrat imminent",
        Some(today + chrono::Duration::days(10)),
        false,
    )
    .await;
    let far = insert_document(
        &ctx,
        "Contrat lointain",
        Some(today + chrono::Duration::days(400)),
        false,
    )
    .await;

    let (status, body) = get_deadlines(&ctx, Some("30"), Some(&ctx.user)).await;
    assert_eq!(status, 200, "{body}");
    let items = body.as_array().expect("tableau nu DocumentItem : {body}");

    // Dépassé + imminent inclus (Review Focus 5), lointain exclu.
    let ids: Vec<&str> = items.iter().filter_map(|i| i["id"].as_str()).collect();
    assert_eq!(
        ids,
        vec![overdue.as_str(), soon.as_str()],
        "les 2 premiers, PAS le +400 j (far={far}) : {body}"
    );
    assert!(!ids.contains(&far.as_str()));

    // Tri date_fin ASC (dépassé d'abord).
    assert_eq!(items[0]["titre"], "Contrat dépassé");
    assert_eq!(items[1]["titre"], "Contrat imminent");

    // Shape DocumentItem (réutilisation Task 7) : identité externe absente
    // (document général), stored_path jamais exposé.
    let first = &items[0];
    assert_eq!(first["type_code"], "contrat");
    assert_eq!(first["type_libelle"], "Contrat");
    assert!(first["personName"].is_null());
    assert!(first["extKind"].is_null());
    assert!(
        first.get("stored_path").is_none(),
        "stored_path exposé : {first}"
    );
    assert_eq!(
        first["date_fin"],
        (today - chrono::Duration::days(1)).to_string()
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// days : défaut 30, hors 1..365 → défaut, borne incluse
// ---------------------------------------------------------------------------

#[tokio::test]
async fn days_clamped_or_defaulted() {
    let Some(ctx) = mount().await else { return };
    let today = chrono::Utc::now().date_naive();

    // +30 j : borne INCLUSE (date_fin <= today + days) ; +31 j : exclu ;
    // +200 j : distingue « défaut 30 » d'un éventuel clamp à 365 ;
    // +400 j : au-delà de la borne haute valide.
    let d30 = insert_document(
        &ctx,
        "Limite incluse",
        Some(today + chrono::Duration::days(30)),
        false,
    )
    .await;
    let d31 = insert_document(
        &ctx,
        "Hors fenêtre",
        Some(today + chrono::Duration::days(31)),
        false,
    )
    .await;
    let d200 = insert_document(
        &ctx,
        "Fenêtre étendue",
        Some(today + chrono::Duration::days(200)),
        false,
    )
    .await;
    let d400 = insert_document(
        &ctx,
        "Très lointain",
        Some(today + chrono::Duration::days(400)),
        false,
    )
    .await;

    // days=0 → invalide → défaut 30 effectif : +30 inclus, +31 et +200 exclus.
    let (status, body) = get_deadlines(&ctx, Some("0"), Some(&ctx.user)).await;
    assert_eq!(status, 200, "{body}");
    let ids: Vec<&str> = body
        .as_array()
        .expect("tableau nu")
        .iter()
        .filter_map(|i| i["id"].as_str())
        .collect();
    assert_eq!(ids, vec![d30.as_str()], "days=0 → défaut 30 : {body}");

    // Défaut SANS paramètre = 30 : même fenêtre.
    let (status, body) = get_deadlines(&ctx, None, Some(&ctx.user)).await;
    assert_eq!(status, 200, "{body}");
    let ids: Vec<&str> = body
        .as_array()
        .expect("tableau nu")
        .iter()
        .filter_map(|i| i["id"].as_str())
        .collect();
    assert_eq!(ids, vec![d30.as_str()], "défaut 30 sans paramètre : {body}");

    // Valeurs invalides → défaut 30 (non numérique, négatif, > 365).
    for days in ["abc", "-5", "400", "99999999999999999999"] {
        let (status, body) = get_deadlines(&ctx, Some(days), Some(&ctx.user)).await;
        assert_eq!(status, 200, "days={days} : {body}");
        let ids: Vec<&str> = body
            .as_array()
            .expect("tableau nu")
            .iter()
            .filter_map(|i| i["id"].as_str())
            .collect();
        assert_eq!(ids, vec![d30.as_str()], "days={days} → défaut 30 : {body}");
    }

    // days=365 (borne haute VALIDE) : +30/+31/+200 inclus, +400 exclu.
    let (status, body) = get_deadlines(&ctx, Some("365"), Some(&ctx.user)).await;
    assert_eq!(status, 200, "{body}");
    let ids: Vec<&str> = body
        .as_array()
        .expect("tableau nu")
        .iter()
        .filter_map(|i| i["id"].as_str())
        .collect();
    assert!(
        ids.contains(&d30.as_str())
            && ids.contains(&d31.as_str())
            && ids.contains(&d200.as_str())
            && !ids.contains(&d400.as_str()),
        "days=365 : tout <= +365 j inclus : {body}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Exclusions — soft delete, date_fin NULL
// ---------------------------------------------------------------------------

#[tokio::test]
async fn deleted_and_undated_documents_excluded() {
    let Some(ctx) = mount().await else { return };
    let today = chrono::Utc::now().date_naive();

    let alive = insert_document(
        &ctx,
        "Échéance vivante",
        Some(today + chrono::Duration::days(5)),
        false,
    )
    .await;
    // Soft-deleted avec la MÊME échéance → exclu.
    insert_document(
        &ctx,
        "Échéance supprimée",
        Some(today + chrono::Duration::days(5)),
        true,
    )
    .await;
    // Sans date_fin → exclu (vue = date_fin IS NOT NULL).
    insert_document(&ctx, "Sans échéance", None, false).await;

    let (status, body) = get_deadlines(&ctx, Some("30"), Some(&ctx.manager)).await;
    assert_eq!(status, 200, "{body}");
    let items = body.as_array().expect("tableau nu : {body}");
    let ids: Vec<&str> = items.iter().filter_map(|i| i["id"].as_str()).collect();
    assert_eq!(
        ids,
        vec![alive.as_str()],
        "soft-deleted et NULL exclus : {body}"
    );

    ctx.teardown().await;
}
