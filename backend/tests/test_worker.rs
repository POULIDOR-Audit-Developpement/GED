// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests worker GED (Task 6, plan 2026-11-22-ged-am-v2) — file de jobs,
//! sweep purge RGPD et extraction embarquée.
//!
//! Pinés :
//! - claim : 2 jobs pending, 2 claims → ids DIFFÉRENTS (un job 'running'
//!   n'est plus claimable), ordre created_at (le plus ancien d'abord) ;
//!   `attempts` est incrémenté par le TRAITEMENT des échecs (re-queue) et
//!   le backoff `attempts * 10 s` empêche le re-claim immédiat ;
//! - extract sur fichier inexistant : après 3 tentatives → job
//!   state='error' + last_error + document `search_status='failed'`
//!   (Review Focus 1 : le worker ne crash jamais, la boucle continue) ;
//! - sweep purge : `retention_until` hier → purge_log (traçabilité RGPD
//!   AVANT suppression, détails reason=retention_expired), fichier
//!   supprimé du volume, ligne supprimée (jobs CASCADE) ;
//! - sweep garde : `retention_until` = today (strictement `<
//!   today` requis) ou today+1 → ligne, fichier et purge_log intacts ;
//! - extraction réelle : pdftotext sur un PDF minimal VALIDE → texte
//!   extrait ; mime non PDF/image → `Skipped`. Skip gracieux si
//!   `pdftotext` absent de l'hôte (rejeu in-container via verify-feature,
//!   poppler/tesseract installés par le Dockerfile).
//! - lease de jobs (vague 2) : claim instance-scopé pose `claimed_by` +
//!   `lease_until` futur ; bail expiré ou NULL → re-claimable, bail valide
//!   → protégé ; boot sans reset global (les running d'autres instances
//!   restent en vol) ;
//! - sweep RGPD (vague 2) : advisory lock `ged-am:sweep` — lock tenu par
//!   une autre instance → skip (0 purgé, purge_log vide), lock libéré →
//!   purge normale.
//!
//! PostgreSQL réel jetable, skip gracieux sans `HUB_TEST_DATABASE_URL`.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{
    apply_app_migrations, fresh_pool, has_bin, minimal_pdf, mount_meili, setup_test_db,
    state_with_jwks, teardown_db, test_config,
};
use ged_am::extraction::{extract_text, ExtractOutcome};
use ged_am::settings::GedSettings;
use ged_am::worker::{
    autoscale_enabled, boot_worker, claim_job, claim_jobs, concurrency_for_backlog,
    enqueue_pending_backfill, parse_usize_env, run_batch, run_once, sweep_retention,
};
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// id du type seedé `contrat` (both) — migration 001.
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";
/// id du type seedé `facture` (both, retention 10 ans) — migration 006.
const SEED_FACTURE: &str = "85b08343-8246-4b7a-a371-a4559e5b5e82";

/// Contexte de test : state (pool + config UPLOADS_DIR en tempdir) +
/// settings (`ged` — MÊMES valeurs que cfg, dont MEILI_URL du mock) + DB.
struct Ctx {
    state: Arc<AppState>,
    ged: Arc<GedSettings>,
    server: MockServer,
    uploads: tempfile::TempDir,
    db_name: String,
}

async fn mount() -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    mount_meili(&server).await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let uploads = tempfile::tempdir().expect("tempdir uploads");
    let mut cfg = test_config(&server);
    cfg.insert(
        "UPLOADS_DIR".to_string(),
        uploads.path().to_string_lossy().to_string(),
    );
    // Meili simulé : consommé par les jobs sync (pin « sync sans toucher
    // search_status »).
    cfg.insert("MEILI_URL".to_string(), server.uri());
    // Settings AVANT le move de cfg (Task 7b) : run_once/run_batch/
    // sweep_retention lisent ged (jobs sync/purge → Meili du mock).
    let ged = Arc::new(GedSettings::from_map(&cfg));
    let state = state_with_jwks(&server, pool, &key, cfg).await;
    Some(Ctx {
        state,
        ged,
        server,
        uploads,
        db_name: db.name,
    })
}

impl Ctx {
    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// INSERT direct d'un document actif (stored_path RELATIF sous
/// UPLOADS_DIR) — retourne son id.
async fn insert_document(ctx: &Ctx, stored_path: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by) \
         VALUES ($1, $2, 'Document test', 'test.pdf', $3, 'application/pdf', 10, $4, 'tester')",
    )
    .bind(&id)
    .bind(SEED_CONTRAT)
    .bind(stored_path)
    .bind("0".repeat(64))
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct document");
    id
}

/// INSERT direct d'un job (state='pending', attempts=0) — `backdate_hours`
/// fixe l'ordre du claim (ORDER BY created_at doit être déterministe).
async fn insert_job(ctx: &Ctx, document_id: &str, job_type: &str, backdate_hours: i64) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO jobs (id, document_id, job_type, created_at, updated_at) \
         VALUES ($1, $2, $3, NOW() - make_interval(hours => $4::int), \
         NOW() - make_interval(hours => $4::int))",
    )
    .bind(&id)
    .bind(document_id)
    .bind(job_type)
    .bind(backdate_hours)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct job");
    id
}

/// INSERT direct d'un job 'running' avec lease explicite — simulation d'un
/// job pris par une instance (éventuellement étrangère) : `claimed_by` +
/// `lease_until` posés à l'INSERT (`lease_until=None` = orphelin 0.5.x,
/// lignes existantes sans lease après migration 005).
async fn insert_running_job(
    ctx: &Ctx,
    document_id: &str,
    claimed_by: &str,
    lease_until: Option<chrono::DateTime<chrono::Utc>>,
) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO jobs (id, document_id, job_type, state, claimed_by, lease_until) \
         VALUES ($1, $2, 'extract', 'running', $3, $4)",
    )
    .bind(&id)
    .bind(document_id)
    .bind(claimed_by)
    .bind(lease_until)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct job running");
    id
}

/// Remet un job en 'pending' avec updated_at backdaté (simulation de replay
/// — contourne le backoff attempts*10 s pour la tentative suivante).
async fn reset_pending(ctx: &Ctx, job_id: &str) {
    sqlx::query(
        "UPDATE jobs SET state='pending', updated_at = NOW() - interval '1 hour' WHERE id = $1",
    )
    .bind(job_id)
    .execute(&ctx.state.pool)
    .await
    .expect("reset job pending");
}

/// (state, attempts, last_error) d'un job — lecture EN BASE.
async fn job_row(ctx: &Ctx, job_id: &str) -> (String, i32, Option<String>) {
    sqlx::query_as::<_, (String, i32, Option<String>)>(
        "SELECT state, attempts, last_error FROM jobs WHERE id = $1",
    )
    .bind(job_id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("lecture job")
}

async fn search_status_of(ctx: &Ctx, document_id: &str) -> String {
    sqlx::query_as::<_, (String,)>("SELECT search_status FROM documents WHERE id = $1")
        .bind(document_id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("lecture search_status")
        .0
}

async fn scalar_count(ctx: &Ctx, sql: &str) -> i64 {
    sqlx::query_as::<_, (i64,)>(sql)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("count")
        .0
}

/// Nombre de jobs `extract` d'un document (tous states) — lecture EN BASE.
async fn extract_job_count(ctx: &Ctx, document_id: &str) -> i64 {
    let (count,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM jobs WHERE document_id = $1 AND job_type = 'extract'")
            .bind(document_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("count jobs extract");
    count
}

// ---------------------------------------------------------------------------
// Claim — exclusivité, ordre created_at, attempts par traitement d'échec
// ---------------------------------------------------------------------------

#[tokio::test]
async fn claim_is_exclusive_and_ordered() {
    let Some(ctx) = mount().await else { return };
    let doc1 = insert_document(&ctx, "missing/one.pdf").await;
    let doc2 = insert_document(&ctx, "missing/two.pdf").await;
    // job_a le PLUS ANCIEN (2 h), job_b « maintenant ».
    let job_a = insert_job(&ctx, &doc1, "extract", 2).await;
    let job_b = insert_job(&ctx, &doc2, "extract", 0).await;

    // 1. Ordre : le plus ancien sort en premier, shape complète retournée.
    let (id_a, doc_a, kind_a, attempts_a) = claim_job(&ctx.state.pool).await.expect("1er claim");
    assert_eq!(id_a, job_a, "ORDER BY created_at : le plus ancien d'abord");
    assert_eq!(doc_a, doc1);
    assert_eq!(kind_a, "extract");
    assert_eq!(
        attempts_a, 0,
        "attempts initial (porté par le re-queue, pas le claim)"
    );

    // 2. Exclusivité : job_a est passé 'running' → le 2e claim renvoie
    //    job_b, jamais job_a.
    let (id_b, doc_b, _, _) = claim_job(&ctx.state.pool).await.expect("2e claim");
    assert_eq!(id_b, job_b, "job_a 'running' non re-claimable");
    assert_eq!(doc_b, doc2);
    assert_ne!(id_a, id_b);

    // 3. Puis plus rien : les deux sont 'running'.
    assert!(
        claim_job(&ctx.state.pool).await.is_none(),
        "exclusivité : aucun pending restant"
    );

    // 4. attempts incrémentés par le TRAITEMENT des échecs : remise en
    //    pending backdatée (simulation de replay), deux passages boucle →
    //    chaque job échoue UNE fois (fichier inexistant) → attempts 0 → 1.
    reset_pending(&ctx, &job_a).await;
    reset_pending(&ctx, &job_b).await;
    assert!(
        run_once(&ctx.state, &ctx.ged).await,
        "1re itération : un job traité"
    );
    assert!(
        run_once(&ctx.state, &ctx.ged).await,
        "2e itération : l'AUTRE job traité"
    );
    // Design 2026-12-17-ged-ia-depot-phase1 : le premier échec d'extraction
    // est TERMINAL (zéro retry) — les 2 jobs sont en 'error', les pivots
    // ont enfilé leurs `sync` (la 3e itération les avale, d'où l'absence
    // d'assertion « plus rien à traiter » ici). Attempts incrémentés.
    let (state_a, attempts_a, _) = job_row(&ctx, &job_a).await;
    let (state_b, attempts_b, _) = job_row(&ctx, &job_b).await;
    assert_eq!(attempts_a, 1, "attempts incrémenté par l'échec");
    assert_eq!(attempts_b, 1);
    assert_eq!(state_a, "error", "échec d'extraction terminal (zéro retry)");
    assert_eq!(state_b, "error");
    let extracts_pending = scalar_count(
        &ctx,
        &format!(
            "SELECT count(*) FROM jobs WHERE state IN ('pending','running') \
             AND job_type = 'extract' AND document_id IN ('{doc1}', '{doc2}')"
        ),
    )
    .await;
    assert_eq!(extracts_pending, 0, "aucun extract re-queué");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Batch-claimer (vague 1 « ingestion », dépôts initiaux massifs) — claim N
// jobs par cycle (SKIP LOCKED conservé) + traitement concurrent borné
// ---------------------------------------------------------------------------

/// `claim_jobs(pool, instance_id, lease_secs, limit)` : le claim batch
/// reprend le SQL canonique du claim unitaire (`FOR UPDATE SKIP LOCKED`,
/// ordre `created_at`, backoff `attempts * 10 s`) en une SEULE requête
/// `UPDATE … WHERE id IN (SELECT … LIMIT $1 …)` — deux claimants concurrents
/// ne prennent jamais le même job, un job 'running' à bail valide n'est plus
/// claimable, les plus anciens sortent d'abord.
#[tokio::test]
async fn claim_jobs_batch_exclusive_and_ordered() {
    let Some(ctx) = mount().await else { return };
    // 4 jobs à created_at DISTINCTES (backdate décroissante : index 0 =
    // le plus ancien — ORDER BY created_at doit être déterministe).
    let mut jobs = Vec::new();
    for index in 0..4 {
        let doc = insert_document(&ctx, &format!("batch/doc-{index}.pdf")).await;
        jobs.push(insert_job(&ctx, &doc, "extract", 4 - index).await);
    }

    // 1. Batch de 3 → EXACTEMENT les 3 plus anciens, dans l'ordre.
    let batch = claim_jobs(&ctx.state.pool, "test-instance", 900, 3).await;
    let ids: Vec<&str> = batch.iter().map(|(id, _, _, _)| id.as_str()).collect();
    assert_eq!(
        ids,
        vec![jobs[0].as_str(), jobs[1].as_str(), jobs[2].as_str()],
        "batch = les plus anciens d'abord : {ids:?}"
    );

    // 2. Exclusivité : les 3 'running' (bail 900 s valide) sont sautés →
    //    seul le 4e sort.
    let again = claim_jobs(&ctx.state.pool, "test-instance", 900, 3).await;
    let ids2: Vec<&str> = again.iter().map(|(id, _, _, _)| id.as_str()).collect();
    assert_eq!(ids2, vec![jobs[3].as_str()], "SKIP LOCKED : {ids2:?}");

    // 3. Puis plus rien (les 4 sont running, baux valides).
    assert!(
        claim_jobs(&ctx.state.pool, "test-instance", 900, 3)
            .await
            .is_empty(),
        "aucun pending restant"
    );

    // 4. Garde-fou : limit ≤ 0 → rien (config hostile sans panique).
    for job in &jobs {
        reset_pending(&ctx, job).await;
    }
    assert!(
        claim_jobs(&ctx.state.pool, "test-instance", 900, 0)
            .await
            .is_empty(),
        "limit=0 : rien n'est claimé"
    );

    ctx.teardown().await;
}

/// `run_batch(state, instance_id, lease_secs, batch_size, concurrency)` :
/// UN cycle avale TOUTE la file sous `batch_size` (dépôt massif : plus 1
/// job/poll), les jobs du batch sont traités sous sémaphore (concurrency),
/// le backoff reste effectif et `batch_size` borne le cycle (les plus
/// anciens d'abord).
#[tokio::test]
async fn run_batch_drains_pending_in_one_cycle() {
    let Some(ctx) = mount().await else { return };
    // 5 jobs extract sur fichiers inexistants → chaque traitement échoue
    // (re-queue attempts=1) : un seul cycle doit les avoir TOUS claimés.
    let mut jobs = Vec::new();
    for index in 0..5 {
        let doc = insert_document(&ctx, &format!("drain/doc-{index}.pdf")).await;
        jobs.push(insert_job(&ctx, &doc, "extract", 5 - index).await);
    }

    // Un cycle (batch 8 > 5) traite TOUTE la file.
    let processed = run_batch(&ctx.state, &ctx.ged, "test-instance", 900, 8, 2).await;
    assert_eq!(processed, 5, "un cycle avale les 5 pending");
    for job in &jobs {
        let (state, attempts, _) = job_row(&ctx, job).await;
        assert_eq!(attempts, 1, "chaque job a été traité (échec +1) : {job}");
        // Design 2026-12-17 : échec d'extraction TERMINAL (zéro retry) —
        // 'error' au lieu de l'ancienne re-queue ; le pivot a enfilé un
        // `sync` par document (traités au cycle suivant).
        assert_eq!(state, "error", "échec terminal, pas de re-queue : {job}");
    }

    // Cycle suivant : les 5 `sync` enfilés par les pivots sont traités
    // (Meili mocké) — plus aucun extract à re-claimer (zéro retry).
    assert_eq!(
        run_batch(&ctx.state, &ctx.ged, "test-instance", 900, 8, 2).await,
        5,
        "les sync du pivot sont drainés au cycle suivant"
    );

    // batch_size borne le cycle : 5 jobs ré-armés, batch 2 → SEULEMENT les
    // 2 plus anciens sont traités (attempts passe à 1), les 3 autres ne
    // bougent pas (attempts reste 0).
    for job in &jobs {
        reset_pending(&ctx, job).await;
    }
    let processed = run_batch(&ctx.state, &ctx.ged, "test-instance", 900, 2, 2).await;
    assert_eq!(processed, 2, "batch_size borne le nombre de jobs du cycle");
    // attempts est CUMULATIF : après le drain initial chaque job est à 1 ;
    // le batch borné re-traite SEULEMENT les 2 plus anciens → 2, les 3
    // autres restent à 1 (non re-claimés dans ce cycle).
    for (index, job) in jobs.iter().enumerate() {
        let (_, attempts, _) = job_row(&ctx, job).await;
        let expected = if index < 2 { 2 } else { 1 };
        assert_eq!(
            attempts, expected,
            "borne batch_size, les plus anciens d'abord (job {index})"
        );
    }

    ctx.teardown().await;
}

/// Knobs worker lus côté app (GED_WORKER_BATCH_SIZE /
/// GED_WORKER_CONCURRENCY) : parse défensif — absent/vide/non-numérique →
/// défaut, valeur < min ou > max → bornée (config compose hostile sans
/// panique ni boucle à 0).
#[test]
fn worker_knobs_parse_env() {
    assert_eq!(parse_usize_env(None, 8, 1, 100), 8, "absent → défaut");
    assert_eq!(parse_usize_env(Some(""), 8, 1, 100), 8, "vide → défaut");
    assert_eq!(
        parse_usize_env(Some("abc"), 8, 1, 100),
        8,
        "non numérique → défaut"
    );
    assert_eq!(
        parse_usize_env(Some("0"), 8, 1, 100),
        1,
        "borné au min (jamais 0)"
    );
    assert_eq!(
        parse_usize_env(Some("-3"), 8, 1, 100),
        8,
        "négatif : non-parsable en usize → défaut (miroir 'abc')"
    );
    assert_eq!(
        parse_usize_env(Some("1000"), 8, 1, 100),
        100,
        "borné au max"
    );
    assert_eq!(
        parse_usize_env(Some("3"), 8, 1, 100),
        3,
        "valeur dans les bornes"
    );
}

/// Auto-scaling (vague 2.1) : la concurrence suit la backlog pending —
/// repos = min, montée = ceil(pending/batch) bornée max. Cas exacts avec
/// la config par défaut (batch 8, min 1, max 4) : un dépôt massif
/// déclenche la concurrence max dès ~25+ jobs pending, le calme rend min.
#[test]
fn concurrency_for_backlog_scales() {
    assert_eq!(concurrency_for_backlog(0, 8, 1, 4), 1, "file vide → repos");
    assert_eq!(concurrency_for_backlog(5, 8, 1, 4), 1, "≤ batch → repos");
    assert_eq!(concurrency_for_backlog(8, 8, 1, 4), 1, "= batch → repos");
    assert_eq!(concurrency_for_backlog(9, 8, 1, 4), 2, "> batch → 2");
    assert_eq!(concurrency_for_backlog(16, 8, 1, 4), 2, "2× batch → 2");
    assert_eq!(concurrency_for_backlog(17, 8, 1, 4), 3, "> 2× batch → 3");
    assert_eq!(concurrency_for_backlog(25, 8, 1, 4), 4, "> 3× batch → max");
    assert_eq!(
        concurrency_for_backlog(400, 8, 1, 4),
        4,
        "dépôt massif → max"
    );
    // Bornes hostiles : min ≤ résultat ≤ max, max ≥ min, jamais 0.
    assert_eq!(concurrency_for_backlog(100, 8, 3, 3), 3, "min = max");
    assert_eq!(concurrency_for_backlog(0, 8, 2, 4), 2, "repos = min (2)");
}

/// Flag `GED_WORKER_AUTOSCALE` : actif par défaut, désactivé par `"0"`
/// (trimé) — miroir `GED_WORKER_ENABLED`.
#[test]
fn autoscale_flag_parsing() {
    assert!(autoscale_enabled(None), "absent → actif (défaut)");
    assert!(autoscale_enabled(Some("1")), "1 → actif");
    assert!(autoscale_enabled(Some("")), "vide → actif (défaut)");
    assert!(!autoscale_enabled(Some("0")), "0 → désactivé");
    assert!(!autoscale_enabled(Some(" 0 ")), "0 trimé → désactivé");
}

// ---------------------------------------------------------------------------
// Lease de jobs (vague 2 « montée en charge », migration 005) — claim
// instance-scopé, reprise par bail expiré, boot SANS reset global
// ---------------------------------------------------------------------------

/// `claim_jobs(pool, "inst-a", 900, 1)` : le claim pose `claimed_by` +
/// `lease_until` DANS LE FUTUR (bail ≈ lease_secs) — deux instances ne
/// travaillent jamais le même job tant que le bail tient (ownership
/// visible en base, jamais purgée : diagnostic).
#[tokio::test]
async fn claim_sets_owner_and_lease() {
    let Some(ctx) = mount().await else { return };
    let doc = insert_document(&ctx, "lease/owner.pdf").await;
    let job = insert_job(&ctx, &doc, "extract", 0).await;

    let claimed = claim_jobs(&ctx.state.pool, "inst-a", 900, 1).await;
    let ids: Vec<&str> = claimed.iter().map(|(id, _, _, _)| id.as_str()).collect();
    assert_eq!(
        ids,
        vec![job.as_str()],
        "le job pending est claimé : {ids:?}"
    );

    let (claimed_by, lease_until): (Option<String>, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as("SELECT claimed_by, lease_until FROM jobs WHERE id = $1")
            .bind(&job)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture job");
    assert_eq!(claimed_by.as_deref(), Some("inst-a"), "claimed_by posé");
    let lease = lease_until.expect("lease_until posé au claim");
    let now = chrono::Utc::now();
    assert!(lease > now, "lease_until dans le futur : {lease}");
    assert!(
        lease <= now + chrono::Duration::seconds(905),
        "bail ≈ lease_secs (900 s + marge scheduling) : {lease}"
    );

    ctx.teardown().await;
}

/// Job 'running' d'une instance à bail EXPIRÉ (instance crashée ou hangée)
/// → re-claimable par une AUTRE instance (id distinct), qui devient la
/// nouvelle propriétaire en base.
#[tokio::test]
async fn expired_lease_reclaimable() {
    let Some(ctx) = mount().await else { return };
    let doc = insert_document(&ctx, "lease/expired.pdf").await;
    let job = insert_running_job(
        &ctx,
        &doc,
        "old",
        Some(chrono::Utc::now() - chrono::Duration::hours(1)),
    )
    .await;

    let claimed = claim_jobs(&ctx.state.pool, "inst-b", 900, 1).await;
    let ids: Vec<&str> = claimed.iter().map(|(id, _, _, _)| id.as_str()).collect();
    assert_eq!(
        ids,
        vec![job.as_str()],
        "bail expiré → re-claimable : {ids:?}"
    );

    let (claimed_by,): (Option<String>,) =
        sqlx::query_as("SELECT claimed_by FROM jobs WHERE id = $1")
            .bind(&job)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture job");
    assert_eq!(
        claimed_by.as_deref(),
        Some("inst-b"),
        "propriété transférée"
    );

    ctx.teardown().await;
}

/// Job 'running' d'une AUTRE instance à bail VALIDE → NON claimable : le
/// bail protège le job en vol (zéro collision entre instances saines).
#[tokio::test]
async fn valid_lease_protects() {
    let Some(ctx) = mount().await else { return };
    let doc = insert_document(&ctx, "lease/valid.pdf").await;
    let _job = insert_running_job(
        &ctx,
        &doc,
        "other",
        Some(chrono::Utc::now() + chrono::Duration::hours(1)),
    )
    .await;

    let claimed = claim_jobs(&ctx.state.pool, "me", 900, 1).await;
    assert!(
        claimed.is_empty(),
        "bail valide d'une autre instance : NON claimable"
    );

    ctx.teardown().await;
}

/// Orphelin d'un déploiement 0.5.x (upgrade) : job 'running' SANS lease
/// (les lignes existantes ont `lease_until` NULL après migration 005) →
/// claimable immédiatement (ruling contrôleur : reprise sans attendre un
/// bail qui n'existe pas — le reset global au boot n'existe plus).
#[tokio::test]
async fn null_lease_running_reclaimable() {
    let Some(ctx) = mount().await else { return };
    let doc = insert_document(&ctx, "lease/null.pdf").await;
    let job = insert_running_job(&ctx, &doc, "old", None).await;

    let claimed = claim_jobs(&ctx.state.pool, "inst-b", 900, 1).await;
    let ids: Vec<&str> = claimed.iter().map(|(id, _, _, _)| id.as_str()).collect();
    assert_eq!(
        ids,
        vec![job.as_str()],
        "running sans lease → claimable : {ids:?}"
    );

    let (claimed_by,): (Option<String>,) =
        sqlx::query_as("SELECT claimed_by FROM jobs WHERE id = $1")
            .bind(&job)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture job");
    assert_eq!(
        claimed_by.as_deref(),
        Some("inst-b"),
        "propriété transférée"
    );

    ctx.teardown().await;
}

/// Le boot ([`boot_worker`]) ne reset PLUS les jobs 'running' (reset
/// global supprimé — vague 2) : le job running d'une autre instance à bail
/// valide reste 'running'. Le backfill extraction reste effectif : doc
/// pending sans job → 1 job créé, et le doc du job étranger (déjà en vol)
/// n'est PAS dupliqué.
#[tokio::test]
async fn boot_does_not_reset_foreign_running() {
    let Some(ctx) = mount().await else { return };
    let doc_foreign = insert_document(&ctx, "boot/foreign.pdf").await;
    let foreign = insert_running_job(
        &ctx,
        &doc_foreign,
        "other-instance",
        Some(chrono::Utc::now() + chrono::Duration::hours(1)),
    )
    .await;
    // Doc pending SANS job extract : le backfill du boot doit l'enqueuer.
    let doc_backfill = insert_document(&ctx, "boot/backfill.pdf").await;

    let created = boot_worker(&ctx.state.pool).await;
    assert_eq!(
        created, 1,
        "backfill : le doc sans job est en file : {created}"
    );

    let (state,): (String,) = sqlx::query_as("SELECT state FROM jobs WHERE id = $1")
        .bind(&foreign)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("lecture job étranger");
    assert_eq!(
        state, "running",
        "boot SANS reset global : le running d'une autre instance reste en vol"
    );
    assert_eq!(
        extract_job_count(&ctx, &doc_foreign).await,
        1,
        "job extract déjà en vol : pas de doublon de backfill"
    );
    assert_eq!(
        extract_job_count(&ctx, &doc_backfill).await,
        1,
        "backfill enqueue toujours les docs pending sans job"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Extract en échec — 3 tentatives puis error + search_status='failed'
// ---------------------------------------------------------------------------

#[tokio::test]
async fn extract_failure_is_terminal_and_enqueues_sync() {
    let Some(ctx) = mount().await else { return };
    // Fichier inexistant sur le volume → l'extraction échoue. Design
    // 2026-12-17-ged-ia-depot-phase1 : ZÉRO retry (« next au premier
    // fail ») — le premier échec est DÉFINITIF (state='error' + document
    // 'failed'), sans re-queue. Ici IA désactivée (mount() de test_worker)
    // : la bascule doc-ia (pinée par test_ai_classify) ne part pas, mais la
    // fin de chaîne (sync) reste enfilée — le document reste retrouvable
    // par titre.
    let doc = insert_document(&ctx, "missing/inexistant.pdf").await;
    let job = insert_job(&ctx, &doc, "extract", 0).await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "job claimé et traité");
    let (state, attempts, last_error) = job_row(&ctx, &job).await;
    assert_eq!(state, "error", "échec direct, aucune re-queue (zéro retry)");
    assert_eq!(attempts, 1, "une seule tentative consommée");
    assert!(last_error.is_some(), "last_error tracé pour diagnostic");
    assert_eq!(
        search_status_of(&ctx, &doc).await,
        "failed",
        "search_status bascule à l'échec (extraction locale impossible)"
    );

    // Review Focus 1 : zéro retry sur l'extraction — aucun job `extract`
    // restant traitable ; le seul job enfilé est le `sync` du pivot.
    let extracts_pending = scalar_count(
        &ctx,
        "SELECT count(*) FROM jobs WHERE state IN ('pending','running') \
         AND job_type = 'extract'",
    )
    .await;
    assert_eq!(extracts_pending, 0, "aucun extract re-queué (zéro retry)");

    // Fin de chaîne : le sync reste enfilé même en échec d'extraction
    // (doc retrouvable par titre/personne dans Meili).
    let syncs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'",
    )
    .bind(&doc)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("jobs sync lus");
    assert_eq!(syncs, 1, "sync enfilé malgré l'échec d'extraction");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Sync en échec — retry 3 comme extract SANS toucher search_status (fix review C)
// ---------------------------------------------------------------------------

/// Route du push documents de l'index par défaut des tests.
const MEILI_DOCS_ROUTE: &str = "/indexes/documents/documents";

#[tokio::test]
async fn sync_failure_keeps_search_status_intact() {
    let Some(ctx) = mount().await else { return };
    // Document DÉJÀ correctement extrait (état posé par le job extract) :
    // `indexed` + texte en base. Une panne Meili prolongée ne doit JAMAIS
    // le faire basculer en `failed` (le brief : « sync → retry 3 comme
    // extract SANS toucher search_status ») — sinon l'UI lirait « échec
    // d'extraction » pour un texte extrait avec succès (Review Focus 1).
    let doc = insert_document(&ctx, "sync/panne.pdf").await;
    sqlx::query(
        "UPDATE documents SET search_status = 'indexed', \
         text_content = 'texte extrait avec succès' WHERE id = $1",
    )
    .bind(&doc)
    .execute(&ctx.state.pool)
    .await
    .expect("état indexed + texte");
    let job = insert_job(&ctx, &doc, "sync", 0).await;

    // Meili en panne PERSISTANTE (500 sur chaque push).
    Mock::given(method("POST"))
        .and(path(MEILI_DOCS_ROUTE))
        .respond_with(ResponseTemplate::new(500))
        .mount(&ctx.server)
        .await;

    // 3 tentatives simulées (replay manuel du backoff, miroir du brief).
    for tour in 1..=3 {
        reset_pending(&ctx, &job).await;
        assert!(
            run_once(&ctx.state, &ctx.ged).await,
            "tour {tour} : job sync claimé"
        );
        let (state, attempts, last_error) = job_row(&ctx, &job).await;
        if tour < 3 {
            assert_eq!(state, "pending", "tour {tour} : re-queue (attempts < 3)");
            assert_eq!(attempts, tour as i32);
        } else {
            assert_eq!(state, "error", "tour 3 : échec définitif du sync");
            assert_eq!(attempts, 3);
            assert!(last_error.is_some(), "last_error tracé (diagnostic)");
        }
    }

    // Le document reste INDEXÉ avec son texte : le sync en échec ne
    // touche JAMAIS search_status/text_content.
    let (search_status, text): (String, Option<String>) =
        sqlx::query_as("SELECT search_status, text_content FROM documents WHERE id = $1")
            .bind(&doc)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture document");
    assert_eq!(
        search_status, "indexed",
        "panne Meili ≠ échec d'extraction : {search_status}"
    );
    assert_eq!(
        text.as_deref(),
        Some("texte extrait avec succès"),
        "text_content intact"
    );

    // Le worker ne crash pas (boucle continue, aucun job eligible).
    assert!(!run_once(&ctx.state, &ctx.ged).await);

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Sweep rétention — purge RGPD (purge_log AVANT, fichier, ligne+CASCADE)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sweep_purges_expired() {
    let Some(ctx) = mount().await else { return };
    let doc = insert_document(&ctx, "expired/doc.pdf").await;
    // Fichier ÉCRIT sur le volume : la purge doit le supprimer.
    let full = ctx.uploads.path().join("expired/doc.pdf");
    tokio::fs::create_dir_all(full.parent().expect("parent"))
        .await
        .expect("mkdir expired/");
    tokio::fs::write(&full, b"%PDF-1.4 expire")
        .await
        .expect("write fichier");
    // Rétention échue hier + un job lié (doit disparaître par CASCADE).
    sqlx::query("UPDATE documents SET retention_until = CURRENT_DATE - 1 WHERE id = $1")
        .bind(&doc)
        .execute(&ctx.state.pool)
        .await
        .expect("backdate retention");
    let _job = insert_job(&ctx, &doc, "extract", 0).await;

    // G5 : le retrait de l'index Meili de la purge est PINÉ (route DELETE
    // montée — sinon wiremock répond 404 et l'échec, best-effort, passe
    // inaperçu sous les logs).
    let index_route = format!("/indexes/documents/documents/{doc}");
    Mock::given(method("DELETE"))
        .and(path(&index_route))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"taskUid": 7})))
        .mount(&ctx.server)
        .await;

    let today = chrono::Utc::now().date_naive();
    let purged = sweep_retention(&ctx.state, &ctx.ged, today).await;
    assert_eq!(purged, 1, "exactement un document purgé");

    assert!(!full.exists(), "fichier supprimé du volume");
    assert_eq!(
        scalar_count(&ctx, "SELECT count(*) FROM documents").await,
        0,
        "ligne document supprimée"
    );
    assert_eq!(
        scalar_count(&ctx, "SELECT count(*) FROM jobs").await,
        0,
        "job lié supprimé par CASCADE"
    );
    assert_eq!(
        common::received_count(&ctx.server, "DELETE", &index_route).await,
        1,
        "retrait de l'index Meili reçu par la purge (G5)"
    );

    // purge_log : traçabilité RGPD avec les colonnes exactes (la ligne
    // documents a disparu, le journal reste). Task 7 : la colonne legacy
    // des fiches internes n'est plus journalisée.
    let (log_document_id, log_titre, log_filename, log_sha, log_retention, log_details): (
        Option<String>,
        String,
        String,
        Option<String>,
        Option<chrono::NaiveDate>,
        Value,
    ) = sqlx::query_as(
        "SELECT document_id, titre, filename, sha256, retention_until, details \
         FROM purge_log",
    )
    .fetch_one(&ctx.state.pool)
    .await
    .expect("purge_log écrit AVANT la suppression");
    assert_eq!(
        log_document_id.as_deref(),
        Some(doc.as_str()),
        "document_id"
    );
    assert_eq!(log_titre, "Document test", "titre");
    assert_eq!(log_filename, "test.pdf", "filename");
    assert_eq!(log_sha.as_deref(), Some("0".repeat(64).as_str()), "sha256");
    assert_eq!(
        log_retention.map(|d| d.to_string()),
        Some((today - chrono::Duration::days(1)).to_string()),
        "retention_until échue"
    );
    assert_eq!(
        log_details["reason"], "retention_expired",
        "details canoniques : {log_details}"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn sweep_keeps_not_expired() {
    let Some(ctx) = mount().await else { return };
    let doc_today = insert_document(&ctx, "kept/today.pdf").await;
    let doc_future = insert_document(&ctx, "kept/future.pdf").await;
    for relative in ["kept/today.pdf", "kept/future.pdf"] {
        let full = ctx.uploads.path().join(relative);
        tokio::fs::create_dir_all(full.parent().expect("parent"))
            .await
            .expect("mkdir kept/");
        tokio::fs::write(&full, b"%PDF-1.4 garde")
            .await
            .expect("write fichier");
    }
    // retention_until = today : strictement `< today` requis → conservé ;
    // today+1 → conservé.
    sqlx::query("UPDATE documents SET retention_until = CURRENT_DATE WHERE id = $1")
        .bind(&doc_today)
        .execute(&ctx.state.pool)
        .await
        .expect("retention today");
    sqlx::query("UPDATE documents SET retention_until = CURRENT_DATE + 1 WHERE id = $1")
        .bind(&doc_future)
        .execute(&ctx.state.pool)
        .await
        .expect("retention tomorrow");

    let today = chrono::Utc::now().date_naive();
    assert_eq!(
        sweep_retention(&ctx.state, &ctx.ged, today).await,
        0,
        "rien à purger"
    );

    assert_eq!(
        scalar_count(&ctx, "SELECT count(*) FROM documents").await,
        2,
        "lignes conservées"
    );
    assert_eq!(
        scalar_count(&ctx, "SELECT count(*) FROM purge_log").await,
        0,
        "aucune trace de purge"
    );
    assert!(
        ctx.uploads.path().join("kept/today.pdf").exists()
            && ctx.uploads.path().join("kept/future.pdf").exists(),
        "fichiers conservés"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// G4 — purge des jobs 'done' > 7 jours dans le sweep (hygiène de la file)
// ---------------------------------------------------------------------------

/// Le sweep rétention purge AUSSI les jobs 'done' de plus de 7 jours
/// (`updated_at < NOW() - interval '7 days'`) — la table jobs grossissait
/// sans borne (un extract+sync par dépôt, jamais retirés). Piné : job done
/// backdaté 8 jours → supprimé ; job done récent → conservé ; les jobs NON
/// done (pending/running/error) ne sont JAMAIS touchés, même vieux.
#[tokio::test]
async fn sweep_purges_done_jobs_older_than_7_days() {
    let Some(ctx) = mount().await else { return };
    let doc = insert_document(&ctx, "jobs-hygiene/doc.pdf").await;
    let old_done = insert_job(&ctx, &doc, "extract", 0).await;
    let recent_done = insert_job(&ctx, &doc, "sync", 0).await;
    let old_pending = insert_job(&ctx, &doc, "extract", 0).await;
    sqlx::query(
        "UPDATE jobs SET state = 'done', updated_at = NOW() - interval '8 days' WHERE id = $1",
    )
    .bind(&old_done)
    .execute(&ctx.state.pool)
    .await
    .expect("job done ancien");
    sqlx::query("UPDATE jobs SET state = 'done', updated_at = NOW() WHERE id = $1")
        .bind(&recent_done)
        .execute(&ctx.state.pool)
        .await
        .expect("job done récent");
    // pending backdaté 8 jours : NE DOIT PAS être purgé (seul 'done' l'est).
    sqlx::query("UPDATE jobs SET updated_at = NOW() - interval '8 days' WHERE id = $1")
        .bind(&old_pending)
        .execute(&ctx.state.pool)
        .await
        .expect("job pending ancien");

    // Aucun document échu : la purge ne porte QUE sur la file jobs.
    let today = chrono::Utc::now().date_naive();
    assert_eq!(
        sweep_retention(&ctx.state, &ctx.ged, today).await,
        0,
        "aucun doc purgé"
    );

    let remaining: Vec<(String, String)> =
        sqlx::query_as("SELECT id, state FROM jobs ORDER BY created_at")
            .fetch_all(&ctx.state.pool)
            .await
            .expect("lecture jobs");
    let ids: Vec<&str> = remaining.iter().map(|(id, _)| id.as_str()).collect();
    assert!(
        !ids.contains(&old_done.as_str()),
        "job done > 7 jours purgé : {ids:?}"
    );
    assert!(
        ids.contains(&recent_done.as_str()),
        "job done récent conservé : {ids:?}"
    );
    assert!(
        ids.contains(&old_pending.as_str()),
        "job pending jamais purgé, même vieux : {ids:?}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Sweep RGPD sous advisory lock (vague 2) — une purge à la fois, N instances
// ---------------------------------------------------------------------------

/// Setup compact d'un document ÉCHU (rétention hier) : fichier écrit sur le
/// volume + route Meili DELETE montée (G5) — miroir compact de
/// `sweep_purges_expired` pour les tests advisory lock (vague 2).
async fn mount_expired_document(ctx: &Ctx, relative: &str) -> PathBuf {
    let doc = insert_document(ctx, relative).await;
    let full = ctx.uploads.path().join(relative);
    tokio::fs::create_dir_all(full.parent().expect("parent"))
        .await
        .expect("mkdir échu");
    tokio::fs::write(&full, b"%PDF-1.4 expire")
        .await
        .expect("write fichier échu");
    sqlx::query("UPDATE documents SET retention_until = CURRENT_DATE - 1 WHERE id = $1")
        .bind(&doc)
        .execute(&ctx.state.pool)
        .await
        .expect("backdate retention");
    let index_route = format!("/indexes/documents/documents/{doc}");
    Mock::given(method("DELETE"))
        .and(path(&index_route))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"taskUid": 7})))
        .mount(&ctx.server)
        .await;
    full
}

/// Advisory lock (vague 2, spec §2.3) : `pg_advisory_lock('ged-am:sweep')`
/// pris en SQL sur une 2ᵉ pool de la MÊME base (simulation d'une autre
/// instance en cours de purge) → `sweep_retention` SKIP : 0 purgé,
/// purge_log vide, fichier et ligne intacts. `pg_advisory_unlock` (même
/// session) → purge normale (1 purgé). Le lock est SESSION-scoped : pris
/// ET libéré sur UNE connexion dédiée (un pool sqlx peut binder des
/// sessions différentes par requête — unlock depuis une autre session ne
/// libère rien).
#[tokio::test]
async fn sweep_skipped_when_lock_held() {
    let Some(ctx) = mount().await else { return };
    let full = mount_expired_document(&ctx, "locked/doc.pdf").await;

    // « Autre instance » : 2ᵉ pool, connexion unique (session du lock).
    let url = common::swap_dbname(&common::base_url(), &ctx.db_name);
    let other = fresh_pool(&url).await;
    let mut lock_conn = other.acquire().await.expect("connexion lock");
    sqlx::query("SELECT pg_advisory_lock(hashtext('ged-am:sweep'))")
        .execute(&mut *lock_conn)
        .await
        .expect("pg_advisory_lock pris");

    let today = chrono::Utc::now().date_naive();
    let purged = sweep_retention(&ctx.state, &ctx.ged, today).await;
    assert_eq!(purged, 0, "lock tenu par une autre instance : sweep SKIPPÉ");
    assert_eq!(
        scalar_count(&ctx, "SELECT count(*) FROM purge_log").await,
        0,
        "aucune purge_log pendant le lock"
    );
    assert_eq!(
        scalar_count(&ctx, "SELECT count(*) FROM documents").await,
        1,
        "ligne document intacte pendant le lock"
    );
    assert!(full.exists(), "fichier intact pendant le lock");

    // Libération sur la MÊME session : `true` prouve que le lock était
    // bien détenu par cette connexion (false = jamais détenu).
    let unlocked: bool =
        sqlx::query_scalar::<_, bool>("SELECT pg_advisory_unlock(hashtext('ged-am:sweep'))")
            .fetch_one(&mut *lock_conn)
            .await
            .expect("pg_advisory_unlock");
    assert!(
        unlocked,
        "unlock = true : le lock était détenu par cette session"
    );
    drop(lock_conn);
    other.close().await;

    let purged = sweep_retention(&ctx.state, &ctx.ged, today).await;
    assert_eq!(purged, 1, "lock libéré : purge normale");
    assert!(!full.exists(), "fichier supprimé après libération");
    assert_eq!(
        scalar_count(&ctx, "SELECT count(*) FROM purge_log").await,
        1,
        "purge_log écrite après libération"
    );

    ctx.teardown().await;
}

/// Sans lock concurrent → purge normale (régression vague 2 : le
/// try-lock/unlock ne perturbe pas le sweep d'une instance seule, miroir
/// compact de `sweep_purges_expired`).
#[tokio::test]
async fn sweep_runs_when_free() {
    let Some(ctx) = mount().await else { return };
    let full = mount_expired_document(&ctx, "free/doc.pdf").await;

    let today = chrono::Utc::now().date_naive();
    assert_eq!(
        sweep_retention(&ctx.state, &ctx.ged, today).await,
        1,
        "purge normale"
    );

    assert!(!full.exists(), "fichier supprimé");
    assert_eq!(
        scalar_count(&ctx, "SELECT count(*) FROM documents").await,
        0,
        "ligne supprimée"
    );
    assert_eq!(
        scalar_count(&ctx, "SELECT count(*) FROM purge_log").await,
        1,
        "purge_log écrite"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Extraction réelle — pdftotext (skip gracieux si binaire absent)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn extraction_reads_pdf_text() {
    if !has_bin("pdftotext") {
        eprintln!("⏭️ SKIP extraction réelle : pdftotext absent de l'hôte");
        return;
    }
    let Some(ctx) = mount().await else { return };
    let path = ctx.uploads.path().join("sample.pdf");
    std::fs::write(
        &path,
        minimal_pdf("Contrat de maintenance Dupont ref GEDTEST2026"),
    )
    .expect("écriture PDF");
    let outcome = extract_text(Path::new(&path), "application/pdf", &ctx.ged)
        .await
        .expect("extraction PDF sans erreur");
    match outcome {
        ExtractOutcome::Text(text) => {
            assert!(
                text.contains("GEDTEST2026"),
                "texte du PDF extrait : {text:?}"
            );
        }
        ExtractOutcome::Skipped => {
            panic!("un PDF textuel (> 20 caractères) ne doit pas être Skipped")
        }
        ExtractOutcome::Scan => {
            panic!("un PDF textuel (> 20 caractères) ne doit pas être Scan")
        }
    }
    ctx.teardown().await;
}

#[tokio::test]
async fn extraction_skips_unsupported_mime() {
    // Aucune DB requise : la logique mime est pure (défauts de config).
    let ged = GedSettings::defaults();
    let dir = tempfile::tempdir().expect("tmpdir");
    let path = dir.path().join("rapport.docx");
    std::fs::write(&path, b"quelques octets").expect("écriture fichier");
    let outcome = extract_text(Path::new(&path), "application/msword", &ged)
        .await
        .expect("extraction sans erreur");
    assert!(
        matches!(outcome, ExtractOutcome::Skipped),
        "mime non PDF/image → Skipped"
    );
}

// ---------------------------------------------------------------------------
// Backfill extraction au boot (review finale I3) — documents hérités v1→v2
// ---------------------------------------------------------------------------

/// La migration 002 pose `search_status='pending'` sur TOUS les documents
/// existants et le worker ne traite que les jobs : sans backfill au boot,
/// un déploiement sur données v1 reste « pending » à jamais (remède
/// manuel : POST /reindex par document par un manager). Piné : 2 docs
/// pending — l'un avec un job extract pending EXISTANT, l'autre sans job —
/// l'appel de la fonction d'enqueue extraite crée EXACTEMENT 1 job (le doc
/// sans job), n'en duplique pas le doc déjà en file, ignore un doc
/// soft-deleté, et un second appel est idempotent (redémarrage sans
/// doublon).
#[tokio::test]
async fn boot_backfill_enqueues_pending_without_job() {
    let Some(ctx) = mount().await else { return };
    let with_job = insert_document(&ctx, "legacy/with-job.pdf").await;
    let without = insert_document(&ctx, "legacy/without.pdf").await;
    let deleted = insert_document(&ctx, "legacy/deleted.pdf").await;
    insert_job(&ctx, &with_job, "extract", 0).await;
    sqlx::query("UPDATE documents SET deleted_at = NOW() WHERE id = $1")
        .bind(&deleted)
        .execute(&ctx.state.pool)
        .await
        .expect("soft delete direct");

    let created = enqueue_pending_backfill(&ctx.state.pool).await;
    assert_eq!(created, 1, "exactement le doc sans job : {created}");

    assert_eq!(
        extract_job_count(&ctx, &with_job).await,
        1,
        "doc déjà en file : pas de doublon"
    );
    assert_eq!(
        extract_job_count(&ctx, &without).await,
        1,
        "doc sans job : enqueue"
    );
    assert_eq!(
        extract_job_count(&ctx, &deleted).await,
        0,
        "doc soft-deleté : ignoré"
    );

    // Idempotence (boot/redémarrage suivant) : plus rien à enqueue.
    let again = enqueue_pending_backfill(&ctx.state.pool).await;
    assert_eq!(again, 0, "second appel : aucun doublon : {again}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Bench ingestion (vague 1) — traitement séquentiel vs batch concurrent
// ---------------------------------------------------------------------------

/// Comparaison jobs/s de TRAITEMENT (hors sleep poll : le gain de latence
/// du poll court s'ajoute au gain mesuré ici) :
/// - « avant » : run_once en boucle (claim 1 / traitement séquentiel,
///   miroir du worker pré-batch) ;
/// - « après » : run_batch(BATCH, CONCURRENCY) en boucle jusqu'à file vide.
///
/// PDFs réels (pdftotext — skip si le binaire est absent de l'hôte) ;
/// chaque extract réussi enqueue un job `sync` qui s'intercale dans la
/// file : les deux modes subissent le même mélange extract+sync, la
/// comparaison reste équitable. Lancer :
/// `cargo test --test test_worker bench_ingestion -- --ignored --nocapture`
#[tokio::test]
#[ignore = "bench — lancer explicitement (--ignored --nocapture)"]
async fn bench_ingestion_throughput() {
    if !has_bin("pdftotext") {
        eprintln!("⏭️ SKIP bench : pdftotext absent de l'hôte");
        return;
    }
    let Some(ctx) = mount().await else { return };

    // 2× N documents avec PDF réel sur le volume + job extract chacun.
    const N: usize = 150;
    for index in 0..(2 * N) {
        let relative = format!("bench/doc-{index}.pdf");
        let full = ctx.uploads.path().join(&relative);
        std::fs::create_dir_all(full.parent().expect("parent")).expect("mkdir bench/");
        std::fs::write(
            &full,
            minimal_pdf(&format!(
                "Contrat de maintenance numero {index} ref BENCH2026"
            )),
        )
        .expect("écriture PDF bench");
        let doc = insert_document(&ctx, &relative).await;
        insert_job(&ctx, &doc, "extract", 0).await;
    }

    // AVANT — séquentiel, un job par cycle : les N plus anciens (extract
    // phase 1) puis les sync/extract restants, jusqu'à file vide.
    let started = std::time::Instant::now();
    let mut sequential_jobs = 0usize;
    while run_once(&ctx.state, &ctx.ged).await {
        sequential_jobs += 1;
        if sequential_jobs >= N {
            break; // mesure bornée aux N premiers jobs (miroir ancien worker)
        }
    }
    let sequential_elapsed = started.elapsed();

    // APRÈS — batch-claimer (batch 8, concurrence 2) : toute la file.
    let started = std::time::Instant::now();
    let mut batched_jobs = 0usize;
    loop {
        let processed = run_batch(&ctx.state, &ctx.ged, "test-instance", 900, 8, 2).await;
        if processed == 0 {
            break;
        }
        batched_jobs += processed;
    }
    let batched_elapsed = started.elapsed();

    let seq_rate = sequential_jobs as f64 / sequential_elapsed.as_secs_f64();
    let batch_rate = batched_jobs as f64 / batched_elapsed.as_secs_f64();
    println!("─────────────────────────────────────────────────────────");
    println!(
        "AVANT (run_once séquentiel) : {sequential_jobs} jobs en {:.2?} → {:.1} jobs/s",
        sequential_elapsed, seq_rate
    );
    println!(
        "APRÈS (run_batch 8 / conc. 2) : {batched_jobs} jobs en {:.2?} → {:.1} jobs/s",
        batched_elapsed, batch_rate
    );
    println!("Facteur traitement : {:.1}×", batch_rate / seq_rate);
    println!("─────────────────────────────────────────────────────────");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 5 (design 2026-11-29-ged-corrections-ia-liste) — job `meta` :
// titre/dates/métadonnées suggérés par l'IA. Enfile UNIQUEMENT à la
// PREMIÈRE extraction (jamais sur les réindex PUT/admin) quand la
// classification réussit OU que le document était déjà typé ; échec de
// classification → pas de meta. Écritures GARDÉES : titre humain jamais
// écrasé (garde titre = filename), dates seulement si vides, clés du
// schéma seulement si absentes, flag ai_meta_suggested + recompute
// rétention + sync Meili.
// ---------------------------------------------------------------------------

/// Comme [`mount`] avec l'IA activée + serveur IA dédié (miroir
/// test_ai_classify) — retourne aussi le serveur IA pour les mocks.
async fn mount_ai() -> Option<(Ctx, MockServer)> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    mount_meili(&server).await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let uploads = tempfile::tempdir().expect("tempdir uploads");
    let ai_server = MockServer::start().await;
    let mut cfg = test_config(&server);
    cfg.insert(
        "UPLOADS_DIR".to_string(),
        uploads.path().to_string_lossy().to_string(),
    );
    cfg.insert("MEILI_URL".to_string(), server.uri());
    cfg.insert("GED_AI_ENABLED".to_string(), "1".to_string());
    let ged = Arc::new(GedSettings::from_map(&cfg));
    // Découverte doc-ia (v0.4) : le service partagé doc-ia pointe sur le
    // serveur IA DÉDIÉ (miroir `mount(true)` de test_ai_classify). Sans ce
    // montage, `resolve_docia` ne trouve PAS le service → zéro appel IA →
    // les tests méta passaient « pour de mauvaises raisons » (aucun appel,
    // les mocks chat-completions étant morts depuis la bascule 742c6be).
    common::mount_hub_m2m_service(&server, "doc-ia", "Doc IA", &ai_server.uri()).await;
    // Sonde de santé /models (design 2026-12-17 : `wait_for_docia` vérifie
    // la disponibilité AVANT chaque envoi) — doc-ia toujours sain ici.
    Mock::given(method("GET"))
        .and(path("/api/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"active": true})))
        .mount(&ai_server)
        .await;
    let state = state_with_jwks(&server, pool, &key, cfg).await;
    Some((
        Ctx {
            state,
            ged,
            server,
            uploads,
            db_name: db.name,
        },
        ai_server,
    ))
}

// -- Stubs doc-ia (v0.4 : POST /api/v1/analyses + GET analyses/{id}) -----
// Miroir des helpers de test_ai_classify — le moteur IA local (POST
// /v1/chat/completions) a été RETIRÉ (742c6be) : les mocks méta mockent
// désormais le service partagé doc-ia.

/// POST /api/v1/analyses → 202 {id} — lancement d'une analyse (illimité).
async fn mount_docia_post(server: &MockServer, id: &str) {
    Mock::given(method("POST"))
        .and(path("/api/v1/analyses"))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({
            "id": id, "status": "pending"
        })))
        .mount(server)
        .await;
}

/// Idem, UNE SEULE FOIS (`up_to_n_times(1)` → le mock sort du scope après
/// son 1er match) : sémantique FIFO — la 1re analyse lancée est la
/// classification, les suivantes (méta) tombent sur le mock monté après.
async fn mount_docia_post_once(server: &MockServer, id: &str) {
    Mock::given(method("POST"))
        .and(path("/api/v1/analyses"))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({
            "id": id, "status": "pending"
        })))
        .up_to_n_times(1)
        .mount(server)
        .await;
}

/// GET /api/v1/analyses/{id} → état terminal `done` : classification
/// (codes) + champs extraits, shape doc-ia nichée sous `result`.
async fn mount_docia_result(server: &MockServer, id: &str, classification: &[&str], fields: Value) {
    let codes: Vec<Value> = classification
        .iter()
        .map(|code| json!({"code": code, "confidence": 0.9, "alternates": []}))
        .collect();
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/analyses/{id}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": id, "status": "done", "processor": "text-v1",
            "result": {
                "text": "FICTIF",
                "classification": codes,
                "fields": fields,
                "warnings": []
            },
            "error": null,
            "created_at": "2026-01-01T00:00:00Z", "finished_at": "2026-01-01T00:00:01Z"
        })))
        .mount(server)
        .await;
}

/// Compteur d'ANALYSES doc-ia lancées (POST /api/v1/analyses) — les GET de
/// polling d'une même analyse ne comptent pas (1 analyse = 1 POST + N GET).
async fn docia_posts(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|req| req.url.path() == "/api/v1/analyses" && req.method.as_str() == "POST")
        .count()
}

/// Variante RESTREINTE au pipeline classify+meta (Task 3, design
/// 2026-12-02 : le job `identity` lance SA propre analyse doc-ia — profil
/// « identité », descriptions « … figurant dans le document » — quand le
/// document ne matche aucune fiche locale). Un POST sans ce marqueur est
/// une analyse classify/meta : les pins « 1 classification + 1 meta »
/// restent ceux du pipeline IA historique.
async fn docia_classify_meta_posts(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|req| {
            req.url.path() == "/api/v1/analyses"
                && req.method.as_str() == "POST"
                && !String::from_utf8_lossy(&req.body).contains("figurant dans le document")
        })
        .count()
}

/// INSERT d'un document PDF (fichier ÉCRIT dans UPLOADS_DIR) — premier
/// passage de l'extraction (text_content NULL). `type_id` : Some = déjà
/// typé à l'ingestion ; `titre` = défaut filename si None.
async fn insert_ai_document(
    ctx: &Ctx,
    type_id: Option<&str>,
    titre: Option<&str>,
    metadata: Option<Value>,
) -> String {
    insert_ai_document_pdf(
        ctx,
        type_id,
        titre,
        metadata,
        minimal_pdf("Facture EDF de mars"),
    )
    .await
}

/// Variante avec bytes PDF explicites (v2.1 : PDF « scan » SANS couche
/// texte pour le flux vision sans OCR).
async fn insert_ai_document_pdf(
    ctx: &Ctx,
    type_id: Option<&str>,
    titre: Option<&str>,
    metadata: Option<Value>,
    pdf: Vec<u8>,
) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let stored = format!("ai/{id}.pdf");
    let full = ctx.uploads.path().join(&stored);
    std::fs::create_dir_all(full.parent().expect("parent")).expect("mkdir ai/");
    std::fs::write(&full, pdf).expect("écriture PDF fixture");
    let filename = format!("{id}.pdf");
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, metadata) \
         VALUES ($1, $2, $3, $4, $5, 'application/pdf', 10, $6, 'tester', $7)",
    )
    .bind(&id)
    .bind(type_id)
    .bind(titre.unwrap_or(&filename))
    .bind(&filename)
    .bind(&stored)
    .bind("0".repeat(64))
    .bind(metadata)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT doc AI");
    id
}

#[tokio::test]
async fn meta_job_first_extraction_applies_suggestions() {
    let Some((ctx, ai)) = mount_ai().await else {
        return;
    };
    // Schéma du type facture : une clé suggérée.
    sqlx::query("UPDATE document_types SET meta_schema = $2 WHERE id = $1")
        .bind(SEED_FACTURE)
        .bind(json!([{"key": "numero", "label": "Numéro", "kind": "text"}]))
        .execute(&ctx.state.pool)
        .await
        .expect("schema facture");

    // Ordre des analyses (FIFO) : 1 = classification, 2 = meta (job posé
    // en cascade par l'extract).
    mount_docia_post_once(&ai, "c1").await;
    mount_docia_post(&ai, "m1").await;
    mount_docia_result(&ai, "c1", &["facture"], json!({})).await;
    mount_docia_result(
        &ai,
        "m1",
        &[],
        json!({
            "titre": {"value": "Facture EDF mars 2026", "confidence": 0.9},
            "date_debut": {"value": "2026-03-15", "confidence": 0.9},
            "date_fin": {"value": "2026-04-15", "confidence": 0.9},
            "numero": {"value": "F-2026-031", "confidence": 0.9}
        }),
    )
    .await;

    let id = insert_ai_document(&ctx, None, None, None).await;
    insert_job(&ctx, &id, "extract", 2).await;
    assert!(run_once(&ctx.state, &ctx.ged).await, "extract traité");
    assert!(
        run_once(&ctx.state, &ctx.ged).await,
        "meta traité (claimé avant les sync)"
    );
    // Drain des jobs sync (extract + meta enfilent chacun le leur).
    let mut drained = 0;
    while run_once(&ctx.state, &ctx.ged).await {
        drained += 1;
        assert!(drained <= 4, "drain : boucle infinie de jobs");
    }

    let (titre, metadata, date_debut, date_fin, ai_meta, _type) = sqlx::query_as::<
        _,
        (
            String,
            Option<Value>,
            Option<chrono::NaiveDate>,
            Option<chrono::NaiveDate>,
            bool,
            Option<String>,
        ),
    >(
        "SELECT titre, metadata, date_debut, date_fin, ai_meta_suggested, type_id \
             FROM documents WHERE id = $1",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("état méta");
    assert_eq!(_type.as_deref(), Some(SEED_FACTURE), "type posé par l'IA");
    assert_eq!(titre, "Facture EDF mars 2026", "titre suggéré appliqué");
    assert_eq!(
        date_debut,
        Some(chrono::NaiveDate::from_ymd_opt(2026, 3, 15).unwrap())
    );
    assert_eq!(
        date_fin,
        Some(chrono::NaiveDate::from_ymd_opt(2026, 4, 15).unwrap())
    );
    assert_eq!(
        metadata,
        Some(json!({"numero": "F-2026-031"})),
        "clé du schéma appliquée"
    );
    assert!(ai_meta, "flag ai_meta_suggested posé");

    // Rétention recalculée AVANT sync (miroir v1 : le doc IA-daté doit être
    // purgé comme un doc humain-daté).
    // v0.4 doc-ia : le budget modèle vit chez doc-ia — ged-am ne pinne
    // plus de `max_tokens` (l'ancien pinning chat-completions 50/300 a
    // disparu avec le moteur local). Épinglé : le CONTRAT d'appels du
    // pipeline historique — 2 analyses (1 classification + 1 meta) ; les
    // GET de polling ne comptent pas, et l'analyse du job `identity`
    // (profil « identité » distinct, Task 3) est comptée à part.
    assert_eq!(
        docia_classify_meta_posts(&ai).await,
        2,
        "1 classification + 1 meta"
    );

    let (retention, syncs, metas): (Option<chrono::NaiveDate>, i64, i64) = sqlx::query_as(
        "SELECT retention_until, \
         (SELECT count(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'), \
         (SELECT count(*) FROM jobs WHERE document_id = $1 AND job_type = 'meta') \
         FROM documents WHERE id = $1",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("post-états");
    assert_eq!(
        retention,
        Some(chrono::NaiveDate::from_ymd_opt(2036, 4, 15).unwrap())
    );
    assert_eq!(metas, 1, "exactement UN job meta");
    assert!(syncs >= 1, "sync Meili enfilé après meta");

    ctx.teardown().await;
}

#[tokio::test]
async fn meta_job_already_typed_first_extraction_no_classify() {
    let Some((ctx, ai)) = mount_ai().await else {
        return;
    };
    // Doc DÉJÀ TYPOSé à l'ingestion + première extraction → SEULE la méta
    // doit appeler doc-ia (pas de classification).
    mount_docia_post(&ai, "m1").await;
    mount_docia_result(
        &ai,
        "m1",
        &[],
        json!({"titre": {"value": "Titre IA", "confidence": 0.9}}),
    )
    .await;

    let id = insert_ai_document(&ctx, Some(SEED_FACTURE), None, None).await;
    insert_job(&ctx, &id, "extract", 2).await;
    assert!(run_once(&ctx.state, &ctx.ged).await, "extract traité");
    assert!(
        run_once(&ctx.state, &ctx.ged).await,
        "meta traité (claimé avant les sync)"
    );
    // Drain des syncs.
    while run_once(&ctx.state, &ctx.ged).await {}

    let calls = docia_classify_meta_posts(&ai).await;
    assert_eq!(
        calls, 1,
        "typed → PAS de classification, meta seul (l'analyse du job `identity`, \
         profil « identité » distinct, est hors périmètre de ce pin)"
    );
    let (titre, ai_meta): (String, bool) =
        sqlx::query_as("SELECT titre, ai_meta_suggested FROM documents WHERE id = $1")
            .bind(&id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("état");
    assert_eq!(titre, "Titre IA");
    assert!(ai_meta);
    ctx.teardown().await;
}

#[tokio::test]
async fn meta_job_not_enqueued_when_classification_fails() {
    let Some((ctx, ai)) = mount_ai().await else {
        return;
    };
    // AUCUN mock → classification échoue (404) → PAS de job meta.
    let id = insert_ai_document(&ctx, None, None, None).await;
    insert_job(&ctx, &id, "extract", 2).await;
    assert!(run_once(&ctx.state, &ctx.ged).await, "extract traité");
    // Drain du sync (enfilé par l'extract) — AUCUN job meta ne doit exister.
    while run_once(&ctx.state, &ctx.ged).await {}

    let metas: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE document_id = $1 AND job_type = 'meta'",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("compte meta");
    assert_eq!(metas, 0, "classification échouée → pas de meta");
    let ai_meta: bool = sqlx::query_scalar("SELECT ai_meta_suggested FROM documents WHERE id = $1")
        .bind(&id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("flag");
    assert!(!ai_meta);
    ctx.teardown().await;
}

#[tokio::test]
async fn meta_job_never_enqueued_on_reindex() {
    let Some((ctx, ai)) = mount_ai().await else {
        return;
    };
    // Doc déjà EXTRAIT (text_content présent, déjà typé) + job extract =
    // réindex PUT/admin → AUCUN appel IA, AUCUN job meta (Review Focus 2 :
    // pas d'enrichissement rétroactif du corpus).
    let id = insert_ai_document(&ctx, Some(SEED_FACTURE), None, None).await;
    sqlx::query("UPDATE documents SET text_content = 'déjà extrait' WHERE id = $1")
        .bind(&id)
        .execute(&ctx.state.pool)
        .await
        .expect("text_content pré-existant");
    insert_job(&ctx, &id, "extract", 2).await;

    assert!(run_once(&ctx.state, &ctx.ged).await, "réindex traité");
    // Drain du sync — aucun meta ne doit être enfilé ni traité.
    while run_once(&ctx.state, &ctx.ged).await {}

    let calls = docia_posts(&ai).await;
    eprintln!("DEBUG docia_posts={calls}");
    let jobs_dump: Vec<(String, String)> =
        sqlx::query_as("SELECT job_type, state FROM jobs WHERE document_id = $1 ORDER BY job_type")
            .bind(&id)
            .fetch_all(&ctx.state.pool)
            .await
            .expect("jobs dump");
    eprintln!("DEBUG jobs={jobs_dump:?} text={:?}", {
        let (t,): (Option<String>,) =
            sqlx::query_as("SELECT text_content FROM documents WHERE id = $1")
                .bind(&id)
                .fetch_one(&ctx.state.pool)
                .await
                .expect("doc");
        t
    });
    assert_eq!(calls, 0, "réindex : zéro appel IA");
    let metas: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE document_id = $1 AND job_type = 'meta'",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("compte meta");
    assert_eq!(metas, 0);
    ctx.teardown().await;
}

#[tokio::test]
async fn meta_job_never_touches_human_title_or_existing_keys() {
    let Some((ctx, ai)) = mount_ai().await else {
        return;
    };
    sqlx::query("UPDATE document_types SET meta_schema = $2 WHERE id = $1")
        .bind(SEED_FACTURE)
        .bind(json!([{"key": "numero", "label": "Numéro", "kind": "text"}]))
        .execute(&ctx.state.pool)
        .await
        .expect("schema facture");
    // doc-ia suggère titre + date_fin + une clé DU SCHÉMA (numero) : les
    // gardes ne doivent laisser passer QUE la date (titre humain, clé
    // déjà posée).
    mount_docia_post(&ai, "m1").await;
    mount_docia_result(
        &ai,
        "m1",
        &[],
        json!({
            "titre": {"value": "Titre IA écrasant", "confidence": 0.9},
            "date_fin": {"value": "2026-05-20", "confidence": 0.9},
            "numero": {"value": "IA-123", "confidence": 0.9}
        }),
    )
    .await;

    // Titre HUMAIN (≠ filename) + metadata existante sur la même clé.
    let id = insert_ai_document(
        &ctx,
        Some(SEED_FACTURE),
        Some("Mon titre manuel"),
        Some(json!({"numero": "MANUEL"})),
    )
    .await;
    insert_job(&ctx, &id, "extract", 2).await;
    assert!(run_once(&ctx.state, &ctx.ged).await, "extract traité");
    assert!(
        run_once(&ctx.state, &ctx.ged).await,
        "meta traité (claimé avant les sync)"
    );
    // Drain des syncs.
    while run_once(&ctx.state, &ctx.ged).await {}

    let (titre, metadata, date_fin, ai_meta): (
        String,
        Option<Value>,
        Option<chrono::NaiveDate>,
        bool,
    ) = sqlx::query_as(
        "SELECT titre, metadata, date_fin, ai_meta_suggested FROM documents WHERE id = $1",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("état méta");
    assert_eq!(titre, "Mon titre manuel", "titre humain JAMAIS écrasé");
    assert_eq!(
        metadata,
        Some(json!({"numero": "MANUEL"})),
        "clé existante JAMAIS écrasée"
    );
    assert_eq!(
        date_fin,
        Some(chrono::NaiveDate::from_ymd_opt(2026, 5, 20).unwrap())
    );
    assert!(ai_meta, "dates posées = flag");
    ctx.teardown().await;
}

#[tokio::test]
async fn meta_job_invalid_json_no_writes() {
    let Some((ctx, ai)) = mount_ai().await else {
        return;
    };
    // Shape doc-ia MALFORMÉE (champs en chaînes nues au lieu de {value}) :
    // `field_value` ignore tout — aucune écriture, le job meta se termine
    // NORMALEMENT (jamais d'échec).
    mount_docia_post(&ai, "ij1").await;
    mount_docia_result(
        &ai,
        "ij1",
        &[],
        json!({
            "titre": "Titre IA écrasant",
            "date_fin": "2026-05-20"
        }),
    )
    .await;

    let id = insert_ai_document(&ctx, Some(SEED_FACTURE), None, None).await;
    insert_job(&ctx, &id, "extract", 2).await;
    assert!(run_once(&ctx.state, &ctx.ged).await, "extract traité");
    assert!(
        run_once(&ctx.state, &ctx.ged).await,
        "meta traité sans échec"
    );

    let (titre, ai_meta, metas): (String, bool, i64) = sqlx::query_as(
        "SELECT titre, ai_meta_suggested, \
         (SELECT count(*) FROM jobs WHERE document_id = $1 AND job_type = 'meta' AND state = 'done') \
         FROM documents WHERE id = $1",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("état méta");
    assert_ne!(
        titre, "Titre IA écrasant",
        "aucune écriture depuis une shape malformée"
    );
    assert!(!ai_meta, "pas de flag sans écriture");
    assert_eq!(metas, 1, "job meta terminé NORMALEMENT (jamais d'échec)");
    ctx.teardown().await;
}

#[tokio::test]
async fn meta_job_vision_without_ocr_end_to_end() {
    // v2.1 — scan SANS couche texte (pdftotext vide → OCR vide → Text("")) :
    // classification VISION puis job meta travaillent sur l'image seule.
    let Some((ctx, ai)) = mount_ai().await else {
        return;
    };
    if !has_bin("pdftotext") || !has_bin("pdftoppm") || !has_bin("tesseract") {
        eprintln!("⏭️ SKIP : poppler/tesseract absents de l'hôte");
        return;
    }
    // Ordre des analyses (FIFO) : 1 = classification VISION (le fichier est
    // envoyé à doc-ia qui voit l'image — aucun texte extrait), 2 = meta.
    mount_docia_post_once(&ai, "v1").await;
    mount_docia_post(&ai, "m2").await;
    mount_docia_result(&ai, "v1", &["facture"], json!({})).await;
    mount_docia_result(
        &ai,
        "m2",
        &[],
        json!({
            "titre": {"value": "Scan facture EDF", "confidence": 0.9},
            "date_fin": {"value": "2026-07-31", "confidence": 0.9}
        }),
    )
    .await;

    let id = insert_ai_document_pdf(&ctx, None, None, None, minimal_pdf("")).await;
    insert_job(&ctx, &id, "extract", 2).await;
    assert!(run_once(&ctx.state, &ctx.ged).await, "extract traité");
    assert!(run_once(&ctx.state, &ctx.ged).await, "meta traité");
    while run_once(&ctx.state, &ctx.ged).await {}

    let (type_id, titre, date_fin, ai_meta): (
        Option<String>,
        String,
        Option<chrono::NaiveDate>,
        bool,
    ) = sqlx::query_as(
        "SELECT type_id, titre, date_fin, ai_meta_suggested FROM documents WHERE id = $1",
    )
    .bind(&id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("état méta");
    assert_eq!(
        type_id.as_deref(),
        Some(SEED_FACTURE),
        "classé par vision sans texte"
    );
    assert_eq!(titre, "Scan facture EDF", "titre suggéré sur scan");
    assert_eq!(
        date_fin,
        Some(chrono::NaiveDate::from_ymd_opt(2026, 7, 31).unwrap())
    );
    assert!(ai_meta);
    ctx.teardown().await;
}
