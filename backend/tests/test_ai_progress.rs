// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests `GET /api/documents/ai-progress` (design 2026-12-01-ai-ticker) —
//! ticker temps réel global : 3 scalaires minuscules (jobs en vol +
//! MAX(updated_at) de `jobs` et `documents`) que le front compare pour
//! invalider ses queries. Pinés :
//! - sans token → 401 (aucun compteur exposé publiquement) ;
//! - base vide → 200 `in_flight: 0` + les deux timestamps null ;
//! - INSERT document → `last_doc_change` non null, `in_flight` inchangé ;
//! - job `running` → `in_flight: 1` + `last_job_change` non null ;
//! - job passé à `done` → `in_flight: 0`.
//! - filtre `?ids=a,b,c` (IA en direct, design 2026-12-01-ia-live-badge) →
//!   `active` = ids surveillés ayant un job IA (`extract`/`classify`/`meta`)
//!   en vol ; `sync` exclu ; champ toujours présent (`[]` sans ids).
//!
//! PostgreSQL réel jetable via `HUB_TEST_DATABASE_URL` (skip gracieux sans).

mod common;

use common::{
    app_router, apply_app_migrations, fresh_pool, request, serve, setup_test_db, state_with_jwks,
    teardown_db, test_config,
};
use serde_json::{json, Value};
use wiremock::MockServer;

/// Contexte de test — miroir de `test_type_optional.rs` : DB jetable + JWKS
/// simulés + router (lecture documents = USER, sans habilitation domaine
/// requise pour le ticker : 3 scalaires, aucune donnée document).
struct Ctx {
    router: axum::Router,
    pool: sqlx::PgPool,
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
    Some(Ctx {
        router: app_router(state.clone()),
        pool: state.pool.clone(),
        user: common::token_for(&key, "alice", "user"),
        db_name: db.name,
    })
}

impl Ctx {
    async fn teardown(self) {
        self.pool.close().await;
        teardown_db(&self.db_name).await;
    }

    /// Insert minimal d'un document (colonnes NOT NULL du schéma 002+).
    async fn insert_document(&self) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO documents (id, titre, filename, stored_path, mime_type, \
             size_bytes, sha256, uploaded_by) \
             VALUES ($1, $2, $2, $3, 'application/pdf', 10, $4, 'tester')",
        )
        .bind(&id)
        .bind(format!("Doc {id}"))
        .bind(format!("bulk/{id}.pdf"))
        .bind("0".repeat(64))
        .execute(&self.pool)
        .await
        .expect("INSERT direct document");
        id
    }

    /// Insert minimal d'un job (job_type 'extract', état paramétrable).
    async fn insert_job(&self, document_id: &str, state: &str) {
        sqlx::query(
            "INSERT INTO jobs (id, document_id, job_type, state) VALUES ($1, $2, 'extract', $3)",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(document_id)
        .bind(state)
        .execute(&self.pool)
        .await
        .expect("INSERT direct job");
    }

    async fn tick(&self) -> Value {
        let (status, body) = serve(
            self.router.clone(),
            request("GET", "/api/documents/ai-progress", Some(&self.user), None),
        )
        .await;
        assert_eq!(
            status,
            axum::http::StatusCode::OK,
            "ticker doit répondre 200"
        );
        body
    }

    /// Insert d'un job typé (job_type + état paramétrables).
    async fn insert_job_as(&self, document_id: &str, job_type: &str, state: &str) {
        sqlx::query("INSERT INTO jobs (id, document_id, job_type, state) VALUES ($1, $2, $3, $4)")
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(document_id)
            .bind(job_type)
            .bind(state)
            .execute(&self.pool)
            .await
            .expect("INSERT direct job typé");
    }

    /// Tick avec filtre `ids` (surveillance « IA en direct » du front).
    async fn tick_ids(&self, ids: &[&str]) -> Value {
        let (status, body) = serve(
            self.router.clone(),
            request(
                "GET",
                &format!("/api/documents/ai-progress?ids={}", ids.join(",")),
                Some(&self.user),
                None,
            ),
        )
        .await;
        assert_eq!(
            status,
            axum::http::StatusCode::OK,
            "ticker avec ids doit répondre 200"
        );
        body
    }

    /// Insert d'un event IA avec timestamp explicite (ordre DISTINCT ON
    /// déterministe — pas de dépendance à l'horloge du test).
    async fn insert_event(&self, document_id: &str, event: &str, offset_secs: i64) {
        sqlx::query(
            "INSERT INTO ai_events (id, document_id, event, created_at) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(document_id)
        .bind(event)
        .bind(chrono::Utc::now() - chrono::Duration::seconds(60 - offset_secs))
        .execute(&self.pool)
        .await
        .expect("INSERT event ai");
    }
}

/// `active` du ticker → ids triés (comparaison insensible à l'ordre SQL).
fn active_ids(body: &Value) -> Vec<String> {
    let mut ids: Vec<String> = body["active"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids
}

/// Sans token → 401 : le compteur n'est pas exposé publiquement (Review
/// Focus 2).
#[tokio::test]
async fn ai_progress_sans_token_401() {
    let Some(ctx) = mount().await else { return };
    let (status, _) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents/ai-progress", None, None),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
    ctx.teardown().await;
}

/// Les index posés par les migrations 014/015 existent (Review Focus 3 du
/// plan : le tick sonde MAX(updated_at) sur DEUX tables — sans index, seq
/// scan à chaque sondage, coût croissant avec les jobs error/pending
/// jamais purgés).
#[tokio::test]
async fn ai_progress_indexes_presents() {
    let Some(ctx) = mount().await else { return };
    let (_, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents/ai-progress", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(body["in_flight"], json!(0));
    for index in ["idx_documents_updated_at", "idx_jobs_updated_at"] {
        let (found,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM pg_indexes WHERE indexname = $1")
                .bind(index)
                .fetch_one(&ctx.pool)
                .await
                .expect("SELECT pg_indexes");
        assert_eq!(found, 1, "index manquant : {index}");
    }
    ctx.teardown().await;
}

/// Base vide → 200 avec `in_flight: 0` et les deux timestamps null.
#[tokio::test]
async fn ai_progress_base_vide() {
    let Some(ctx) = mount().await else { return };
    let body = ctx.tick().await;
    assert_eq!(body["in_flight"], json!(0));
    assert!(body["last_job_change"].is_null(), "jobs vide → null");
    assert!(body["last_doc_change"].is_null(), "documents vide → null");
    assert_eq!(body["jobs_at_max"], json!(0), "jobs vide → 0 au max");
    assert_eq!(body["docs_at_max"], json!(0), "documents vide → 0 au max");
    ctx.teardown().await;
}

/// Un document → `last_doc_change` non null, `in_flight` inchangé ; un job
/// `running` → `in_flight: 1` + `last_job_change` non null ; passé à `done`
/// → `in_flight: 0`.
#[tokio::test]
async fn ai_progress_document_et_jobs() {
    let Some(ctx) = mount().await else { return };
    let doc = ctx.insert_document().await;

    let body = ctx.tick().await;
    assert_eq!(body["in_flight"], json!(0));
    assert!(
        !body["last_doc_change"].is_null(),
        "INSERT document → last_doc_change non null"
    );
    assert_eq!(body["docs_at_max"], json!(1), "1 document au timestamp max");

    ctx.insert_job(&doc, "running").await;
    let body = ctx.tick().await;
    assert_eq!(body["in_flight"], json!(1), "job running = en vol");
    assert!(!body["last_job_change"].is_null());
    assert_eq!(body["jobs_at_max"], json!(1), "1 job au timestamp max");

    sqlx::query("UPDATE jobs SET state = 'done' WHERE document_id = $1")
        .bind(&doc)
        .execute(&ctx.pool)
        .await
        .expect("UPDATE job done");
    let body = ctx.tick().await;
    assert_eq!(body["in_flight"], json!(0), "job done = plus en vol");

    ctx.teardown().await;
}

/// Filtre `ids` (design 2026-12-01-ia-live-badge) : parmi les ids surveillés,
/// `active` = ceux qui ont un job IA (`extract` / `classify` / `meta`) en vol
/// — signal positif de FIN pour le front (badge d'étape tombé dès la fin du
/// job, même quand l'IA n'a rien écrit). Un job `sync` (push Meili, retry
/// possible sur panne) ne compte JAMAIS ; un document hors filtre n'apparaît
/// jamais ; job passé à `done` → plus actif. `in_flight` reste le compteur
/// GLOBAL (hors filtre inclus).
#[tokio::test]
async fn ai_progress_ids_renvoie_les_actifs() {
    let Some(ctx) = mount().await else { return };
    let a = ctx.insert_document().await;
    let b = ctx.insert_document().await;
    let c = ctx.insert_document().await;
    let hors_filtre = ctx.insert_document().await;
    ctx.insert_job_as(&a, "meta", "pending").await;
    ctx.insert_job_as(&c, "sync", "pending").await;
    ctx.insert_job_as(&hors_filtre, "meta", "running").await;

    let body = ctx.tick_ids(&[a.as_str(), b.as_str(), c.as_str()]).await;
    assert_eq!(
        active_ids(&body),
        vec![a.clone()],
        "seul a a un job IA en vol (sync exclu, hors filtre exclu)"
    );
    assert_eq!(body["in_flight"], json!(3), "in_flight reste global");

    sqlx::query("UPDATE jobs SET state = 'done' WHERE document_id = $1")
        .bind(&a)
        .execute(&ctx.pool)
        .await
        .expect("UPDATE job done");
    let body = ctx.tick_ids(&[a.as_str(), b.as_str(), c.as_str()]).await;
    assert!(
        active_ids(&body).is_empty(),
        "job done → plus actif (signal de fin, même sans écriture IA)"
    );

    ctx.teardown().await;
}

/// Sans `ids` → `active: []` (champ TOUJOURS présent : le front lit la clé
/// sans test d'existence) ; ids inconnus ou malformés → ignorés, 200.
#[tokio::test]
async fn ai_progress_ids_absent_ou_inconnus() {
    let Some(ctx) = mount().await else { return };

    let body = ctx.tick().await;
    assert!(
        body["active"].is_array(),
        "active présent même sans ids : {body}"
    );
    assert!(active_ids(&body).is_empty());

    let body = ctx
        .tick_ids(&["00000000-0000-0000-0000-000000000000", "pas-un-id"])
        .await;
    assert!(active_ids(&body).is_empty(), "ids inconnus → aucun actif");

    ctx.teardown().await;
}

/// TEMPORAIRE diagnostic : migrations appliquées + définition du CHECK.
#[tokio::test]
async fn debug_migration_019() {
    let Some(ctx) = mount().await else { return };
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT version, filename FROM schema_migrations ORDER BY version")
            .fetch_all(&ctx.pool)
            .await
            .expect("schema_migrations");
    eprintln!("MIGRATIONS: {rows:?}");
    let checks: Vec<(String, String)> = sqlx::query_as(
        "SELECT conname, pg_get_constraintdef(oid) FROM pg_constraint \
         WHERE conrelid = 'ai_events'::regclass",
    )
    .fetch_all(&ctx.pool)
    .await
    .expect("constraints");
    eprintln!("CHECKS: {checks:?}");
    ctx.teardown().await;
}

/// Design 2026-12-14-meta-fail-visibility + 2026-12-17-ged-ia-depot-phase1 :
/// `ai_failed` = ids dont le DERNIER event IA est `meta_failed`
/// (enrichissement échoué) OU `classify_failed` (classification échouée :
/// doc-ia indisponible / status error / timeout — miroir Task 5). Pinés :
/// - relance réussie (event `meta_done` plus récent) → id ABSENT — le
///   bandeau « Détection IA indisponible » disparaît après le remède qu'il
///   recommande (review Critical 2) ;
/// - édition humaine des métadonnées (`manual_edit` plus récent) → id ABSENT
///   (review Important : le PUT humain efface l'état d'échec) ;
/// - classification échouée en DERNIER event (`classify_failed`) → PRÉSENT ;
/// - timestamps explicites → l'ordre DISTINCT ON est déterministe.
#[tokio::test]
async fn meta_failed_ids_filtre_dernier_event() {
    let Some(ctx) = mount().await else { return };

    let doc_fail = ctx.insert_document().await;
    let doc_done = ctx.insert_document().await;
    let doc_manual = ctx.insert_document().await;
    let doc_classify = ctx.insert_document().await;

    ctx.insert_event(&doc_fail, "meta_failed", 0).await;
    ctx.insert_event(&doc_done, "meta_failed", 0).await;
    ctx.insert_event(&doc_done, "meta_done", 5).await;
    ctx.insert_event(&doc_manual, "meta_failed", 0).await;
    ctx.insert_event(&doc_manual, "manual_edit", 5).await;
    ctx.insert_event(&doc_classify, "classify_failed", 0).await;

    let body = ctx
        .tick_ids(&[&doc_fail, &doc_done, &doc_manual, &doc_classify])
        .await;
    let failed: Vec<String> = body["ai_failed"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let mut sorted = failed.clone();
    sorted.sort();

    let mut expected = vec![doc_fail.clone(), doc_classify.clone()];
    expected.sort();
    assert_eq!(
        sorted, expected,
        "ai_failed = ids dont le DERNIER event est meta_failed OU classify_failed : \
         doc_done effacé par meta_done (relance réussie), doc_manual par manual_edit \
         (édition humaine), doc_classify présent (classification échouée)"
    );

    ctx.teardown().await;
}
