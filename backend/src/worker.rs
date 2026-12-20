// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Worker GED (Task 6, plan 2026-11-22-ged-am-v2, spec v2 §6) — ingestion
//! asynchrone + purge RGPD, entièrement en fond (le serveur ne dépend
//! JAMAIS de la vitesse des subprocess poppler/tesseract).
//!
//! Boucle ([`spawn`], no-op si `GED_WORKER_ENABLED=0`) :
//! 1. boot : backfill extraction (documents hérités sans job, [`boot_worker`])
//!    puis PREMIER passage du sweep rétention — stateless, rejoué toutes les
//!    24 h (aucune table d'état, ruling 2) ;
//! 2. claim d'UN BATCH de jobs ([`claim_jobs`] : `FOR UPDATE SKIP LOCKED`
//!    — exclusif entre workers concurrents, ordre `created_at`, backoff
//!    `attempts * 10 s`, LEASE instance-scopé : bail `claimed_by` +
//!    `lease_until` posé à chaque claim, un job 'running' à bail expiré —
//!    ou sans bail, orphelin 0.5.x — est re-claimable par n'importe quelle
//!    instance, PLUS de reset global au boot), traitement CONCURRENT borné
//!    ([`run_batch`] : sémaphore tokio — tesseract est CPU-bound), sleep
//!    `ged_worker_poll_ms`. Batch-claimer (vague 1 « ingestion ») : un
//!    dépôt initial massif n'attend plus 1 job par poll — knobs
//!    `GED_WORKER_BATCH_SIZE` (défaut 8, borné 1..=100),
//!    `GED_WORKER_CONCURRENCY` (défaut 2, borné 1..=8),
//!    `GED_WORKER_LEASE_SECONDS` (défaut 900, borné 60..=3600) et
//!    `GED_WORKER_INSTANCE_ID` (défaut hostname), lus côté app.
//!    Auto-scaling (vague 2.1, ACTIF PAR DÉFAUT) : la concurrence suit la
//!    backlog pending — [`concurrency_for_backlog`] (repos = MIN, pic =
//!    ceil(pending/batch) borné MAX) avec `GED_WORKER_CONCURRENCY_MIN`
//!    (défaut 1) et `GED_WORKER_CONCURRENCY_MAX` (défaut 4) ;
//!    `GED_WORKER_AUTOSCALE=0` rend la concurrence fixe (0.6.0).
//!
//! Job `extract` : résout le fichier (`UPLOADS_DIR` + `stored_path`),
//! extraction embarquée ([`crate::extraction`]) puis `text_content` +
//! `search_status='indexed'` (ou `'skipped'` pour un mime non extractible)
//! et ENQUEUE un job `sync` en fin d'extraction réussie. Erreur → re-queue
//! avec `attempts+1` ; à 3 tentatives → job `state='error'` +
//! `last_error` + document `search_status='failed'` (Review Focus 1 : le
//! worker ne crash jamais, la boucle continue). Job `sync` (Task 7) :
//! push du document vers Meilisearch (retry 3 identiques, `search_status`
//! intact).
//!
//! `claim_job` / `run_once` (UN job, run « manuel de la boucle ») et
//! `claim_jobs` / `run_batch` (batch production, lease instance-scopé)
//! sont `pub` pour le harness d'intégration — en production seul [`spawn`]
//! est appelé (main.rs).

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::path::Path as StdPath;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{NaiveDate, Utc};
use futures_util::FutureExt;
use serde_json::json;
use tokio::sync::Semaphore;
use tracing::{error, info, warn};

use hub_client::state::AppState;

// Trait `Connection` : fermeture explicite de la connexion du lock si
// l'unlock n'est pas confirmé (jamais rendue au pool avec un lock
// résiduel — voir [`sweep_retention`]).
use sqlx::Connection;

use crate::ai;
use crate::docia;
use crate::extraction::{
    extract_text, ocr_fallback, truncate_text, ExtractOutcome, SCAN_TEXT_THRESHOLD,
};
use crate::identity;
use crate::meili::MeiliClient;
use crate::routes::documents::{meili_doc_json, DocumentRow, SELECT_DOCUMENT};
use crate::settings::GedSettings;
use crate::storage;

/// Tentatives maximum d'un job avant `state='error'` (spec v2 §6).
const MAX_ATTEMPTS: i32 = 3;
/// Intervalle du sweep rétention (ruling 2 : boot puis toutes les 24 h).
const SWEEP_INTERVAL: Duration = Duration::from_secs(24 * 3600);

/// Démarre la boucle du worker en tâche de fond — no-op si
/// `GED_WORKER_ENABLED=0` (main.rs double le garde, ceinture + bretelles).
/// Settings explicites (`GedSettings`, Task 7b : AppState du socle non
/// étendable, pas de global — isolation des tests Meili).
pub fn spawn(state: Arc<AppState>, ged: Arc<GedSettings>) {
    if !ged.ged_worker_enabled {
        info!("worker GED désactivé (GED_WORKER_ENABLED=0)");
        return;
    }
    tokio::spawn(async move { worker_loop(state, ged).await });
}

/// Exécute un tick du worker en ISOLANT une éventuelle panic (plan :
/// « panique worker isolée par itération ») — la boucle est panic-free
/// par construction (tout est `Err(String)`), mais l'isolation est
/// structurelle : une panic future (régression, dépendance) ne tuerait
/// ni l'ingestion ni le sweep RGPD. Sur panic : log + `None` (le job
/// `running` courant sera repris à l'expiration de son bail par n'importe
/// quelle instance ; le sweep repartira au prochain tick 24 h) et la
/// boucle CONTINUE.
async fn isolated<T>(future: AssertUnwindSafe<impl Future<Output = T>>) -> Option<T> {
    match future.catch_unwind().await {
        Ok(value) => Some(value),
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|message| (*message).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "panic sans message".to_string());
            error!("💥 Panic isolée dans le worker — boucle poursuivie : {message}");
            None
        }
    }
}

/// Backfill d'extraction au boot (review finale I3) : la migration 002 pose
/// `search_status='pending'` sur TOUS les documents hérités v1→v2 ; sans
/// job, aucun worker ne les extrait jamais (badge « Indexation… »
/// perpétuel, remède manuel = POST /reindex document par document).
/// Enqueue UN job `extract` pour chaque document pending SANS job extract
/// pending/running (NOT EXISTS dans le SELECT — idempotent : un
/// redémarrage ne duplique pas ; l'index partiel
/// `idx_documents_search_status` sert) ; soft-deletés exclus.
/// UNE requête `INSERT … SELECT` (G6) : atomique au niveau statement —
/// plus de fenêtre read-then-INSERT où deux instances démarrant ensemble
/// lisaient les mêmes pending avant que l'autre n'insère (doublon possible
/// à l'ancienne forme). `gen_random_uuid()::text` (pgcrypto natif PG13+,
/// compose postgres:15 ✓) produit le même format VARCHAR(36) que
/// `uuid::Uuid::new_v4` côté app. Retourne le nombre de jobs créés
/// (tests/logs).
pub async fn enqueue_pending_backfill(pool: &sqlx::PgPool) -> usize {
    let result = sqlx::query(
        "INSERT INTO jobs (id, document_id, job_type) \
         SELECT gen_random_uuid()::text, d.id, 'extract' FROM documents d \
         WHERE d.search_status = 'pending' AND d.deleted_at IS NULL \
         AND NOT EXISTS (SELECT 1 FROM jobs j WHERE j.document_id = d.id \
             AND j.job_type = 'extract' AND j.state IN ('pending', 'running'))",
    )
    .execute(pool)
    .await;
    match result {
        Ok(result) => {
            let created = result.rows_affected() as usize;
            if created > 0 {
                info!("📥 Backfill extraction : {created} document(s) hérité(s) en file");
            }
            created
        }
        Err(err) => {
            error!("❌ Backfill extraction (INSERT … SELECT) : {err}");
            0
        }
    }
}

/// Boot du worker (vague 2) : backfill extraction UNIQUEMENT — le reset
/// orphelin global d'antan (`UPDATE jobs SET state='pending' WHERE
/// state='running'`) est SUPPRIMÉ, remplacé par la reprise par bail expiré
/// dans [`claim_jobs`] : un job d'une instance crashée est repris
/// automatiquement par n'importe quelle instance dès l'expiration du bail,
/// SANS repartir en vol les jobs 'running' des instances saines (que le
/// reset global écrasait, justement). Idempotent (NOT EXISTS). Retourne le
/// nombre de jobs backfillés (tests/logs). `pub` : harness test_worker
/// (production : appelé par [`worker_loop`]).
pub async fn boot_worker(pool: &sqlx::PgPool) -> usize {
    enqueue_pending_backfill(pool).await
}

/// Id d'instance du worker (vague 2) : `GED_WORKER_INSTANCE_ID`, défaut le
/// hostname du container (env HOSTNAME posée par docker, repli
/// /etc/hostname pour un run hors container) — porté par `claimed_by` à
/// chaque claim, jamais purgé (diagnostic), ignoré par le reste du code.
/// Contrainte de binding : DEUX instances ne partagent JAMAIS le même id —
/// le repli ultime est un uuid v4 frais (jamais un id statique partagé).
fn instance_id() -> String {
    instance_id_from(
        std::env::var("GED_WORKER_INSTANCE_ID").ok(),
        std::env::var("HOSTNAME").ok(),
        std::fs::read_to_string("/etc/hostname").ok(),
    )
}

/// Chaîne de repli pure (testable sans re-lire l'env) : env dédié →
/// HOSTNAME → /etc/hostname → uuid v4. Les valeurs vides/whitespace sont
/// ignorées à chaque niveau (un HOSTNAME vide ne doit pas masquer le
/// repli), et le dernier repli est TOUJOURS unique par process.
fn instance_id_from(
    env_id: Option<String>,
    hostname: Option<String>,
    hostname_file: Option<String>,
) -> String {
    let clean = |value: Option<String>| {
        value
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    clean(env_id)
        .or_else(|| clean(hostname))
        .or_else(|| clean(hostname_file))
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
}

/// Boucle infinie du worker : boot (backfill extraction + sweep), puis
/// claim / traitement / sleep `ged_worker_poll_ms`, sweep re-déclenché
/// toutes les 24 h. Chaque tick (claim/process ET sweep) est isolé par
/// [`isolated`] : aucun incident — erreur loggée OU panic — ne sort de
/// la boucle (le worker ne crash jamais).
async fn worker_loop(state: Arc<AppState>, ged: Arc<GedSettings>) {
    info!("worker GED démarré");

    // Backfill extraction (review finale I3) : les documents hérités v1→v2
    // (pending sans job extract) rejoignent la file — idempotent (NOT
    // EXISTS), un redémarrage ne duplique pas. AUCUN reset des jobs
    // 'running' (vague 2 : reprise par bail expiré dans [`claim_jobs`]).
    boot_worker(&state.pool).await;

    // Premier passage immédiat (ruling 2), puis toutes les 24 h.
    let mut last_sweep = Instant::now();
    run_sweep(&state, &ged).await;

    // Meilisearch (Task 7) : settings appliqués au boot si joignable —
    // best-effort : panne → recherche en repli SQL dégradé (Review Focus 2,
    // jamais bloquant ; un rebuild admin réconciliera au besoin).
    let client = MeiliClient::from_settings(&ged);
    if client.healthy().await {
        match client.ensure_settings().await {
            Ok(()) => info!("🔎 Meilisearch prêt (index + settings appliqués)"),
            Err(err) => warn!("⚠️ Meilisearch settings au boot : {err}"),
        }
    } else {
        warn!("⚠️ Meilisearch injoignable au boot — recherche en repli SQL dégradé");
    }

    // Knobs batch (vague 1 « ingestion », dépôts initiaux massifs) :
    // GED_WORKER_BATCH_SIZE (défaut 8, borné 1..=100) et
    // GED_WORKER_CONCURRENCY (défaut 2, borné 1..=8) — lus au démarrage de
    // la boucle (l'env est stable en runtime), via le parse défensif
    // [`parse_usize_env`] (config hostile → défauts, jamais batch 0).
    let batch_size = parse_usize_env(
        std::env::var("GED_WORKER_BATCH_SIZE").ok().as_deref(),
        8,
        1,
        100,
    );
    let concurrency = parse_usize_env(
        std::env::var("GED_WORKER_CONCURRENCY").ok().as_deref(),
        2,
        1,
        8,
    );
    // Auto-scaling (vague 2.1) : la concurrence suit la backlog pending
    // (repos = MIN, pic = ceil(pending/batch) borné MAX — un dépôt massif
    // déclenche la concurrence maximale sans intervention). Actif PAR
    // DÉFAUT ; `GED_WORKER_AUTOSCALE=0` rend la concurrence fixe
    // (`GED_WORKER_CONCURRENCY`, comportement 0.6.0). MIN/MAX bornés
    // 1..=8 (RAM du container : tesseract est le poste dominant) et
    // normalisés (max ≥ min).
    let autoscale = autoscale_enabled(std::env::var("GED_WORKER_AUTOSCALE").ok().as_deref());
    let conc_min = parse_usize_env(
        std::env::var("GED_WORKER_CONCURRENCY_MIN").ok().as_deref(),
        1,
        1,
        8,
    );
    // max ≥ min : l'enveloppe normalisée (le parse borne déjà les deux).
    let conc_max = parse_usize_env(
        std::env::var("GED_WORKER_CONCURRENCY_MAX").ok().as_deref(),
        4,
        1,
        8,
    )
    .max(conc_min);
    // Lease (vague 2) : GED_WORKER_LEASE_SECONDS (défaut 900, borné
    // 60..=3600 — le traitement le plus long observé ≈ 25 min pour un PDF
    // de 50 pages : calibrer le bail ou accepter une seule reprise) et
    // GED_WORKER_INSTANCE_ID (défaut hostname) — lus au démarrage de la
    // boucle (l'env est stable en runtime), parse défensif
    // [`parse_usize_env`] (config hostile → défauts, jamais bail absurde).
    let lease_secs = parse_usize_env(
        std::env::var("GED_WORKER_LEASE_SECONDS").ok().as_deref(),
        900,
        60,
        3600,
    ) as u64;
    let instance = instance_id();
    if autoscale {
        info!(
            "worker GED : batch={batch_size}, autoscale on (concurrence \
             {conc_min}..={conc_max} selon la backlog), poll={} ms, \
             instance={instance}, lease={lease_secs} s",
            ged.ged_worker_poll_ms
        );
    } else {
        info!(
            "worker GED : batch={batch_size}, concurrence={concurrency} (fixe), \
             poll={} ms, instance={instance}, lease={lease_secs} s",
            ged.ged_worker_poll_ms
        );
    }

    loop {
        // Concurrence effective du cycle : fixe (autoscale off) ou pilotée
        // par la backlog pending (`concurrency_for_backlog` — count léger
        // sur l'index partiel `idx_jobs_state`, une requête par cycle).
        let concurrency_cycle = if autoscale {
            concurrency_for_backlog(
                pending_jobs(&state.pool).await,
                batch_size,
                conc_min,
                conc_max,
            )
        } else {
            concurrency
        };
        // Tick claim/process — panic isolée par itération (plan) : log +
        // reprise, les jobs 'running' en vol seront repris à l'expiration
        // de leur bail par n'importe quelle instance.
        let _ = isolated(AssertUnwindSafe(run_batch(
            &state,
            &ged,
            &instance,
            lease_secs,
            batch_size,
            concurrency_cycle,
        )))
        .await;
        tokio::time::sleep(Duration::from_millis(ged.ged_worker_poll_ms)).await;
        if last_sweep.elapsed() >= SWEEP_INTERVAL {
            // Tick sweep RGPD — même isolation (une panic ici ne doit pas
            // tuer l'ingestion ; reprise au prochain passage 24 h).
            let _ = isolated(AssertUnwindSafe(run_sweep(&state, &ged))).await;
            last_sweep = Instant::now();
        }
    }
}

/// Sweep horodaté « maintenant » (wrapper de boucle — les tests appellent
/// [`sweep_retention`] directement avec une date contrôlée).
async fn run_sweep(state: &Arc<AppState>, ged: &Arc<GedSettings>) {
    let purged = sweep_retention(state, ged, Utc::now().date_naive()).await;
    if purged > 0 {
        info!("🧹 Sweep rétention : {purged} document(s) purgé(s)");
    }
}

/// Taille de la backlog pending — pilote l'auto-scaling de la concurrence
/// ([`concurrency_for_backlog`]). UNE requête par cycle sur l'index
/// partiel `idx_jobs_state` (léger) ; erreur DB → 0 (repos, jamais de
/// pic fantôme).
async fn pending_jobs(pool: &sqlx::PgPool) -> usize {
    sqlx::query_as::<_, (i64,)>("SELECT count(*) FROM jobs WHERE state = 'pending'")
        .fetch_one(pool)
        .await
        .map(|(count,)| count.max(0) as usize)
        .unwrap_or_else(|err| {
            warn!("⚠️ Backlog pending illisible — concurrence au repos ce cycle : {err}");
            0
        })
}

/// UN cycle de la boucle : claim d'UN job + traitement complet (succès,
/// skip, retry ou erreur). `pub` : run « manuel de la boucle » des tests
/// (test_worker, test_search) — la boucle production passe par
/// [`run_batch`] (batch-claimer). Retourne true si un job a été traité.
pub async fn run_once(state: &Arc<AppState>, ged: &Arc<GedSettings>) -> bool {
    let Some((id, document_id, job_type, attempts)) = claim_job(&state.pool).await else {
        return false;
    };
    process_job(state, ged, &id, &document_id, &job_type, attempts).await;
    true
}

/// Claim EXCLUSIF d'UN job pending — SQL canonique du plan :
/// `FOR UPDATE SKIP LOCKED` (deux workers concurrents ne prennent JAMAIS le
/// même job), ordre `created_at` (le plus ancien d'abord), backoff
/// `attempts * 10 s` (un job re-queué n'est pas re-claimable immédiatement).
/// `pub` : harness test_worker (production : spawn seul). Retourne
/// `(id, document_id, job_type, attempts)` — `attempts` est la valeur AU
/// MOMENT du claim (incrémenté par le traitement des échecs, pas le claim).
///
/// ⚠️ HARNESS UNIQUEMENT — ne JAMAIS appeler aux côtés de [`claim_jobs`] en
/// production : ce claim unitaire ne pose PAS `claimed_by`/`lease_until`,
/// un job claimé ici reste `running` à bail NULL et serait re-claimé
/// IMMÉDIATEMENT par le claimer batch de production (double traitement).
/// Tests seulement ; la production passe par [`spawn`] → [`run_batch`].
pub async fn claim_job(pool: &sqlx::PgPool) -> Option<(String, String, String, i32)> {
    sqlx::query_as::<_, (String, String, String, i32)>(
        "UPDATE jobs SET state='running', updated_at=NOW() WHERE id = \
         (SELECT id FROM jobs WHERE state='pending' \
          AND (attempts = 0 OR updated_at < NOW() - make_interval(secs => attempts * 10)) \
          ORDER BY created_at LIMIT 1 FOR UPDATE SKIP LOCKED) \
         RETURNING id, document_id, job_type, attempts",
    )
    .fetch_optional(pool)
    .await
    .inspect_err(|err| error!("❌ Claim job : {err}"))
    .ok()
    .flatten()
}

/// Claim EXCLUSIF d'UN BATCH de jobs (vague 2 : LEASE instance-scopé) —
/// même SQL canonique que [`claim_job`] (`FOR UPDATE SKIP LOCKED`, ordre
/// `created_at`, backoff `attempts * 10 s`) en UNE requête `UPDATE … WHERE
/// id IN (SELECT … LIMIT … FOR UPDATE SKIP LOCKED) RETURNING` (pattern
/// admin reindex, atomique au niveau statement). Chaque job claimé reçoit
/// `claimed_by = $instance_id` + un bail `lease_until = NOW() + lease_secs`
/// ; le WHERE élargi re-claim aussi les jobs 'running' à bail EXPIRÉ
/// (instance crashée/hangée) ou SANS bail (`lease_until IS NULL` — orphelins
/// d'un déploiement 0.5.x pendant l'upgrade), un bail VALIDE protège le job
/// en vol. Dépassement de lease = double traitement possible : l'extraction
/// est idempotente (ré-écrit le même `text_content`), le sync re-push la
/// même ligne Meili — risque assumé (spec vague 2 §2.2), calibré par
/// `GED_WORKER_LEASE_SECONDS` (60..=3600), pas de heartbeat (complexité non
/// justifiée). `limit <= 0` → vecteur vide (garde-fou config). `pub` :
/// harness test_worker.
pub async fn claim_jobs(
    pool: &sqlx::PgPool,
    instance_id: &str,
    lease_secs: u64,
    limit: i64,
) -> Vec<(String, String, String, i32)> {
    if limit <= 0 {
        return Vec::new();
    }
    // `RETURNING` ne garantit PAS l'ordre (ordre physique des lignes de
    // l'UPDATE, pas celui de la sous-requête) : `created_at` est rapatrié
    // puis le vecteur re-trié côté Rust — le contrat « les plus anciens
    // d'abord » est vrai pour la SÉLECTION (LIMIT … ORDER BY) ET pour le
    // vecteur retourné (ordre de spawn des traitements quand concurrency
    // < batch_size).
    let mut rows = sqlx::query_as::<_, (String, String, String, i32, chrono::DateTime<Utc>)>(
        "UPDATE jobs SET state='running', updated_at=NOW(), claimed_by=$1, \
              lease_until=NOW()+make_interval(secs=>$2) WHERE id IN ( \
              SELECT id FROM jobs \
              WHERE (state='pending' \
              AND (attempts = 0 OR updated_at < NOW() - make_interval(secs => attempts * 10))) \
              OR (state='running' AND (lease_until IS NULL OR lease_until < NOW())) \
              ORDER BY created_at LIMIT $3 FOR UPDATE SKIP LOCKED) \
             RETURNING id, document_id, job_type, attempts, created_at",
    )
    .bind(instance_id)
    .bind(lease_secs as f64)
    .bind(limit)
    .fetch_all(pool)
    .await
    .inspect_err(|err| error!("❌ Claim batch jobs : {err}"))
    .unwrap_or_default();
    rows.sort_by(|a, b| a.4.cmp(&b.4));
    rows.into_iter()
        .map(|(id, document_id, job_type, attempts, _)| (id, document_id, job_type, attempts))
        .collect()
}

/// Knob worker lu côté app (pas dans hub-client : dossier vendu dans le
/// repo de l'app, éviter la divergence socle) — parse défensif :
/// absent/vide/non-numérique → défaut, sinon borné [min, max] (une config
/// compose hostile ne doit ni paniquer ni donner un batch à 0).
pub fn parse_usize_env(raw: Option<&str>, default: usize, min: usize, max: usize) -> usize {
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .map(|value| value.clamp(min, max))
        .unwrap_or(default)
}

/// Flag auto-scaling (`GED_WORKER_AUTOSCALE`) : actif PAR DÉFAUT — seul
/// `"0"` (trimé) le désactive (miroir `GED_WORKER_ENABLED`).
pub fn autoscale_enabled(raw: Option<&str>) -> bool {
    raw.map(|value| value.trim() != "0").unwrap_or(true)
}

/// Concurrence effective du cycle selon la backlog pending
/// (`GED_WORKER_AUTOSCALE`, vague 2.1) : repos → `min` ; en pic,
/// `ceil(pending / batch_size)` borné à `max` — un dépôt massif déclenche
/// la concurrence maximale sans intervention, le calme la rend à `min`
/// (CPU/RAM rendus : tesseract est le poste dominant du container 2G).
/// Pure et bornée : `min`/`max` hostiles sont normalisés (jamais 0,
/// max ≥ min).
pub fn concurrency_for_backlog(pending: usize, batch_size: usize, min: usize, max: usize) -> usize {
    let min = min.max(1);
    let batch_size = batch_size.max(1); // « pure et bornée » inconditionnel : jamais de div/0
    let max = max.max(min);
    if pending <= batch_size.saturating_mul(min) {
        return min;
    }
    ((pending + batch_size - 1) / batch_size).clamp(min, max)
}

/// UN cycle de la boucle production : claim d'UN BATCH
/// (`GED_WORKER_BATCH_SIZE`) sous lease instance-scopé
/// (`GED_WORKER_INSTANCE_ID` / `GED_WORKER_LEASE_SECONDS`) + traitement
/// CONCURRENT sous sémaphore tokio (`concurrency` — tesseract/pdftoppm
/// sont CPU-bound ; la boucle lui passe la valeur FIXE
/// `GED_WORKER_CONCURRENCY` ou la valeur AUTOSCALÉE du cycle, selon
/// `GED_WORKER_AUTOSCALE`). Un dépôt initial massif n'attend plus 1 job
/// par poll : la file est avalée par tranches de `batch_size`. Retourne
/// le nombre de jobs pris en charge (claimés) — 0 = file vide ou backoff.
/// Une panic dans un job est déjà isolée par tokio (JoinHandle Err), la
/// boucle ne crash jamais ; le job
/// en vol serait repris par n'importe quelle instance à l'expiration de
/// son bail (l'extraction est idempotente).
pub async fn run_batch(
    state: &Arc<AppState>,
    ged: &Arc<GedSettings>,
    instance_id: &str,
    lease_secs: u64,
    batch_size: usize,
    concurrency: usize,
) -> usize {
    let jobs = claim_jobs(&state.pool, instance_id, lease_secs, batch_size as i64).await;
    if jobs.is_empty() {
        return 0;
    }
    let claimed = jobs.len();
    let semaphore = Arc::new(Semaphore::new(concurrency.max(1)));
    let mut handles = Vec::with_capacity(claimed);
    for (id, document_id, job_type, attempts) in jobs {
        // acquire_owned ne peut échouer que si le sémaphore est fermé —
        // jamais ici (aucun close()).
        let Ok(permit) = semaphore.clone().acquire_owned().await else {
            break;
        };
        let state = state.clone();
        let ged = ged.clone();
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            process_job(&state, &ged, &id, &document_id, &job_type, attempts).await;
        }));
    }
    for handle in handles {
        let _ = handle.await;
    }
    claimed
}

/// Dispatch par type — T6 ne connaît qu'`extract` (contrainte CHECK en
/// base, branche défensive pour tout type futur).
async fn process_job(
    state: &Arc<AppState>,
    ged: &Arc<GedSettings>,
    job_id: &str,
    document_id: &str,
    job_type: &str,
    attempts: i32,
) {
    match job_type {
        "extract" => process_extract(state, ged, job_id, document_id, attempts).await,
        "sync" => process_sync(state, ged, job_id, document_id, attempts).await,
        "classify" => process_classify(state, ged, job_id, document_id).await,
        "notify" => process_notify(state, ged, job_id, document_id).await,
        "identity" => {
            // Job `identity` (Task 2, design 2026-12-02-ged-identites-locales)
            // : best-effort — le résultat est ignoré, la détection ne fait
            // JAMAIS échouer le worker (miroir meta/classify). Knob
            // revérifié ICI (ceinture + bretelles : un job stale enfilé
            // avant un passage du knob à 0 ne s'exécute pas — le job se
            // re-protège aussi via ext_id IS NULL côté run_identity_job).
            if ged.ged_identity_match {
                identity::run_identity_job(&state.pool, state, ged, document_id).await;
            } else {
                info!("🪪 identity {document_id} : GED_IDENTITY_MATCH=0 — job sauté");
            }
            let _ = complete_job(&state.pool, job_id).await;
        }
        "meta" => {
            // Job `meta` (Task 5, design 2026-11-29-ged-corrections-ia-liste)
            // : best-effort — le résultat booléen est ignoré, l'IA ne fait
            // JAMAIS échouer le worker (miroir classification v1).
            ai::extract_meta(
                &state.pool,
                ged,
                &state,
                &state.cfg.uploads_dir,
                document_id,
            )
            .await;
            let _ = complete_job(&state.pool, job_id).await;
            // Phase 2 (design 2026-12-20) : le méta est le DERNIER maillon
            // IA (succès OU échec) — c'est lui qui enfile le callback de
            // l'app déposante (gardes internes : provenance, auto-dépôt,
            // un seul notify).
            enqueue_notify_if_due(state, document_id).await;
        }
        other => {
            warn!("⚠️ Job {job_id} : type inconnu « {other} » — abandonné");
            let _ = complete_job(&state.pool, job_id).await;
        }
    }
}

/// Chaîne IA classification→meta — PARTAGÉE entre le chemin succès et le
/// chemin échec d'extraction (design 2026-12-17-ged-ia-depot-phase1 : le
/// pivot au premier échec fait EXACTEMENT ce que faisait le chemin succès).
/// - `had_type` : le document était déjà typé → jamais re-classé (les types
///   posés par un humain restent inviolables, garde v1) mais `meta` part.
/// - `had_text` : text_content était NON NULL avant extraction → première
///   extraction seulement (un réindex PUT/admin n'est JAMAIS re-classé ni
///   enrichi — aucun enrichissement rétroactif du corpus).
/// - `ai_opt_out` : opt-out au dépôt (migration 021) → AUCUNE écriture
///   automatique (classify/meta sautés). La relance manuelle manager (job
///   `classify`) n'a PAS cette garde. Échec de classification → pas de
///   meta (une seule tentative par ingestion). Best-effort total : le
///   résultat est ignoré — l'IA ne fait jamais échouer le worker.
async fn run_classify_and_meta(
    state: &Arc<AppState>,
    ged: &Arc<GedSettings>,
    document_id: &str,
    had_type: bool,
    had_text: bool,
    ai_opt_out: bool,
) -> bool {
    let mut classified = false;
    if ged.ged_ai_enabled && !ai_opt_out && !had_text && !had_type {
        // v0.4 bascule doc-ia : le FICHIER est envoyé au service partagé
        // M2M (extraction/OCR/vision chez doc-ia — plus aucune
        // rasterisation locale). Best-effort inchangé.
        classified =
            ai::classify_document(&state.pool, ged, state, &state.cfg.uploads_dir, document_id)
                .await;
    }
    let mut meta_enqueued = false;
    if ged.ged_ai_enabled && !ai_opt_out && !had_text && (classified || had_type) {
        let meta_job_id = uuid::Uuid::new_v4().to_string();
        match sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'meta')")
            .bind(&meta_job_id)
            .bind(document_id)
            .execute(&state.pool)
            .await
        {
            Ok(_) => meta_enqueued = true,
            Err(err) => error!("❌ Enqueue job meta ({document_id}) : {err}"),
        }
    }
    meta_enqueued
}

/// Enfile le job `notify` — callback des résultats IA vers l'app déposante
/// (design 2026-12-20-ged-phase2). Gardes : provenance connue (header
/// `X-App-Slug`, `source_app` NON NULL), pas d'auto-dépôt (slug ==
/// `app_slug` — ged-am n'a pas de récepteur chez elle), un SEUL `notify`
/// par ingestion (l'enfilage vient de `meta` à sa complétion, ou
/// d'`extract` dans les branches sans méta — jamais les deux). Best-effort
/// total : tout incident est loggé, jamais bloquant.
async fn enqueue_notify_if_due(state: &Arc<AppState>, document_id: &str) {
    let source_app: Option<String> =
        sqlx::query_scalar("SELECT source_app FROM documents WHERE id = $1")
            .bind(document_id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();
    let Some(slug) = source_app else {
        return; // document absent, ou dépôt humain / app sans header
    };
    if slug == state.cfg.app_slug {
        return; // auto-dépôt : ged-am n'a pas de récepteur chez elle
    }
    let (existing,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'notify'")
            .bind(document_id)
            .fetch_one(&state.pool)
            .await
            .unwrap_or((0,));
    if existing > 0 {
        return; // un seul notify par ingestion
    }
    let notify_job_id = uuid::Uuid::new_v4().to_string();
    if let Err(err) =
        sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'notify')")
            .bind(&notify_job_id)
            .bind(document_id)
            .execute(&state.pool)
            .await
    {
        error!("❌ Enqueue job notify ({document_id}) : {err}");
    }
}

/// Chaîne « texte indexé » — extraite du bras `Text` historique
/// (lecture unique T1 : partagée entre le texte local et le texte du
/// fallback OCR) : écriture `text_content`/`indexed`, chaîne IA
/// classify→meta, callback app déposante (branches sans méta), job
/// `identity`, `complete`, enqueue `sync`. Toute panne DB → `fail_job`
/// retryable (le worker ne rate jamais).
#[allow(clippy::too_many_arguments)]
async fn finalize_indexed_text(
    state: &Arc<AppState>,
    ged: &Arc<GedSettings>,
    document_id: &str,
    job_id: &str,
    attempts: i32,
    text: &str,
    type_id: Option<&str>,
    had_text: Option<&str>,
    ai_opt_out: bool,
) {
    let indexed = sqlx::query(
        "UPDATE documents SET text_content = $2, search_status='indexed' WHERE id = $1",
    )
    .bind(document_id)
    .bind(text)
    .execute(&state.pool)
    .await;
    if let Err(err) = indexed {
        fail_job(
            &state.pool,
            job_id,
            document_id,
            attempts,
            &format!("écriture text_content : {err}"),
            true,
        )
        .await;
        return;
    }
    let meta_enqueued = run_classify_and_meta(
        state,
        ged,
        document_id,
        type_id.is_some(),
        had_text.is_some(),
        ai_opt_out,
    )
    .await;
    if had_text.is_none() && !meta_enqueued {
        enqueue_notify_if_due(state, document_id).await;
    }
    if ged.ged_identity_match && !ai_opt_out && had_text.is_none() {
        let identity_job_id = uuid::Uuid::new_v4().to_string();
        if let Err(err) =
            sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'identity')")
                .bind(&identity_job_id)
                .bind(document_id)
                .execute(&state.pool)
                .await
        {
            error!("❌ Enqueue job identity ({document_id}) : {err}");
        }
    }
    let _ = complete_job(&state.pool, job_id).await;
    let sync_job_id = uuid::Uuid::new_v4().to_string();
    if let Err(err) =
        sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')")
            .bind(&sync_job_id)
            .bind(document_id)
            .execute(&state.pool)
            .await
    {
        error!("❌ Enqueue job sync ({document_id}) : {err}");
    }
    info!(
        "📄 Document {document_id} indexé ({} octets de texte extrait)",
        text.len()
    );
}

/// Job `extract` : résout le fichier (`UPLOADS_DIR` + `stored_path` —
/// JAMAIS reconstruit autrement), extraction embarquée, écriture de
/// `text_content` + `search_status`. Erreur → [`fail_job`] (retry puis
/// échec définitif). `Ok` mais document disparu entre-temps (purge
/// concurrente) → job terminé sans état de recherche.
async fn process_extract(
    state: &Arc<AppState>,
    ged: &Arc<GedSettings>,
    job_id: &str,
    document_id: &str,
    attempts: i32,
) {
    let row = sqlx::query_as::<_, (String, Option<String>, Option<String>, Option<String>, bool)>(
        "SELECT stored_path, mime_type, text_content, type_id, ai_opt_out FROM documents WHERE id = $1",
    )
    .bind(document_id)
    .fetch_optional(&state.pool)
    .await;
    let (stored_path, mime_type, text_content, type_id, ai_opt_out) = match row {
        Ok(Some(row)) => row,
        Ok(None) => {
            warn!("⚠️ Job {job_id} : document {document_id} introuvable — job terminé");
            let _ = complete_job(&state.pool, job_id).await;
            return;
        }
        Err(err) => {
            fail_job(
                &state.pool,
                job_id,
                document_id,
                attempts,
                &format!("lecture document : {err}"),
                true,
            )
            .await;
            return;
        }
    };

    let full = StdPath::new(&state.cfg.uploads_dir).join(&stored_path);
    let mime = mime_type.as_deref().unwrap_or("application/octet-stream");
    // Lecture unique (design 2026-12-20-lecture-unique) : pdftotext SEUL
    // ici ; `Scan` (scan détecté ou image) → arm dédiée ci-dessous (sonde
    // doc-ia / OCR fallback), `Err` → pivot, `Text`/`Skipped` → chemins
    // historiques.
    match extract_text(&full, mime, ged).await {
        Ok(ExtractOutcome::Text(text)) => {
            finalize_indexed_text(
                state,
                ged,
                document_id,
                job_id,
                attempts,
                &text,
                type_id.as_deref(),
                text_content.as_deref(),
                ai_opt_out,
            )
            .await;
        }
        Ok(ExtractOutcome::Scan) => {
            // Lecture unique T2 (revue C1/I4) : le chemin IA-pending est
            // réservé à la PREMIÈRE extraction (text_content IS NULL). Un
            // RÉINDEX d'un scan (texte déjà présent) → OCR immédiat + miroir
            // historique (finalize tel quel : texte ET sync — l'objectif du
            // réindex est de re-pusher l'état dans Meili), sans notify ni
            // re-pending. Sonde RAPIDE doc-ia (2 s, PAS la patience).
            let sollicitable = ged.ged_ai_enabled && !ai_opt_out;
            let probe_ok = sollicitable
                && text_content.is_none()
                && docia::get_models_with_timeout(state, Duration::from_secs(2))
                    .await
                    .is_some();
            if probe_ok {
                // Chemin IA pending (première extraction) : PAS d'OCR ici,
                // PAS d'identity/sync — le texte viendra des appels
                // classify/meta (T3 : capture_docia_text écrit + enfile
                // identity/sync). `notify` partira de `meta` à sa
                // complétion (phase 2). search_status reste `pending`.
                let meta_enqueued = run_classify_and_meta(
                    state,
                    ged,
                    document_id,
                    type_id.is_some(),
                    text_content.is_some(),
                    ai_opt_out,
                )
                .await;
                if text_content.is_none() && !meta_enqueued {
                    enqueue_notify_if_due(state, document_id).await;
                }
                let _ = complete_job(&state.pool, job_id).await;
                warn!(
                    "📄 Document {document_id} : scan détecté — texte en attente doc-ia (chemin IA pending)"
                );
                return;
            }
            // OCR immédiat (IA off, opt-out, doc-ia muet à la sonde, OU
            // réindex) — miroir historique : TOUT texte OCR accepté tel
            // quel ; sur première extraction, OCR vide/échec → TERMINAL
            // `failed` + sync + notify (`pending` jamais terminal) ; sur
            // réindex, échec subprocess → job complété tel quel sans
            // toucher le statut (le texte/index existants restent, I5).
            match ocr_fallback(&full, mime, ged).await {
                Ok(text) if !text.trim().is_empty() || text_content.is_some() => {
                    finalize_indexed_text(
                        state,
                        ged,
                        document_id,
                        job_id,
                        attempts,
                        &text,
                        type_id.as_deref(),
                        text_content.as_deref(),
                        ai_opt_out,
                    )
                    .await;
                }
                Ok(_) => {
                    if let Err(db_err) =
                        sqlx::query("UPDATE documents SET search_status='failed' WHERE id = $1")
                            .bind(document_id)
                            .execute(&state.pool)
                            .await
                    {
                        error!("❌ Document {document_id} : search_status='failed' impossible : {db_err}");
                    }
                    let _ = complete_job(&state.pool, job_id).await;
                    let sync_job_id = uuid::Uuid::new_v4().to_string();
                    if let Err(err) = sqlx::query(
                        "INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')",
                    )
                    .bind(&sync_job_id)
                    .bind(document_id)
                    .execute(&state.pool)
                    .await
                    {
                        error!("❌ Enqueue job sync ({document_id}) : {err}");
                    }
                    if text_content.is_none() {
                        enqueue_notify_if_due(state, document_id).await;
                    }
                    warn!(
                        "⚠️ Document {document_id} : OCR fallback sans texte exploitable — terminal failed"
                    );
                }
                Err(ocr_err) => {
                    if text_content.is_some() {
                        // Réindex : le texte/l'index existants restent la
                        // source de vérité — on complète sans dégrader (I5).
                        let _ = complete_job(&state.pool, job_id).await;
                        let sync_job_id = uuid::Uuid::new_v4().to_string();
                        if let Err(err) = sqlx::query(
                            "INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')",
                        )
                        .bind(&sync_job_id)
                        .bind(document_id)
                        .execute(&state.pool)
                        .await
                        {
                            error!("❌ Enqueue job sync ({document_id}) : {err}");
                        }
                        warn!(
                            "⚠️ Document {document_id} : OCR fallback en échec sur réindex ({ocr_err}) — état existant conservé"
                        );
                    } else {
                        if let Err(db_err) =
                            sqlx::query("UPDATE documents SET search_status='failed' WHERE id = $1")
                                .bind(document_id)
                                .execute(&state.pool)
                                .await
                        {
                            error!("❌ Document {document_id} : search_status='failed' impossible : {db_err}");
                        }
                        let _ = complete_job(&state.pool, job_id).await;
                        let sync_job_id = uuid::Uuid::new_v4().to_string();
                        if let Err(err) = sqlx::query(
                            "INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')",
                        )
                        .bind(&sync_job_id)
                        .bind(document_id)
                        .execute(&state.pool)
                        .await
                        {
                            error!("❌ Enqueue job sync ({document_id}) : {err}");
                        }
                        enqueue_notify_if_due(state, document_id).await;
                        warn!(
                            "⚠️ Document {document_id} : OCR fallback sans texte exploitable — terminal failed"
                        );
                    }
                }
            }
        }
        Ok(ExtractOutcome::Skipped) => {
            // Mime non extractible : PAS une erreur — `skipped` est un état
            // final normal (miroir du contrat search_status migration 002).
            if let Err(err) = sqlx::query(
                "UPDATE documents SET text_content = NULL, search_status='skipped' WHERE id = $1",
            )
            .bind(document_id)
            .execute(&state.pool)
            .await
            {
                error!("❌ Document {document_id} : search_status='skipped' impossible : {err}");
            }
            let _ = complete_job(&state.pool, job_id).await;
            // Fin d'extract réussi (indexed OU skipped) → sync (spec v2 §6 :
            // un doc skipped reste indexable par titre/filename/personne).
            let sync_job_id = uuid::Uuid::new_v4().to_string();
            if let Err(err) =
                sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')")
                    .bind(&sync_job_id)
                    .bind(document_id)
                    .execute(&state.pool)
                    .await
            {
                error!("❌ Enqueue job sync ({document_id}) : {err}");
            }
            // Phase 2 (design 2026-12-20) : mime non extractible sur une
            // PREMIÈRE extraction → l'app déposante reçoit `no_ai` (garde
            // première extraction : un réindex d'un doc skipped ne notifie
            // pas — son texte reste NULL mais le callback d'ingestion
            // initial suffit).
            if text_content.is_none() {
                enqueue_notify_if_due(state, document_id).await;
            }
            info!("📄 Document {document_id} ignoré (mime non extractible) — sync planifié");
        }
        Err(err) => {
            // Design 2026-12-17-ged-ia-depot-phase1 : ZÉRO retry sur
            // l'extraction (« next au premier fail ») — le premier échec est
            // TERMINAL : job state='error' + document search_status='failed'
            // (SQL miroir du final de fail_job), PUIS bascule vers la chaîne
            // IA : doc-ia fait sa propre extraction OCR/vision et lit souvent
            // ce que pdftotext refuse. Les erreurs DB transitoires (lecture
            // document, écriture text_content) gardent fail_job retryable —
            // seul l'échec D'EXTRACTION est terminal. text_content est NULL
            // ici (jamais extrait) : le pivot compte comme première
            // extraction. Jamais de panic, la boucle continue.
            if let Err(db_err) = sqlx::query(
                "UPDATE jobs SET state='error', attempts=$2, last_error=$3, updated_at=NOW() \
                 WHERE id = $1",
            )
            .bind(job_id)
            .bind(attempts + 1)
            .bind(&err)
            .execute(&state.pool)
            .await
            {
                error!("❌ Job {job_id} : écriture état 'error' impossible : {db_err}");
            }
            if let Err(db_err) =
                sqlx::query("UPDATE documents SET search_status='failed' WHERE id = $1")
                    .bind(document_id)
                    .execute(&state.pool)
                    .await
            {
                error!("❌ Document {document_id} : search_status='failed' impossible : {db_err}");
            }
            warn!(
                "⚠️ Document {document_id} : extraction en échec ({err}) — pivot doc-ia (zéro retry)"
            );
            // Bascule IA : mêmes gardes que le chemin succès (IA ON, pas
            // d'opt-out) ; pas d'identity ici — sans texte local, le scan
            // ne peut pas tourner.
            let meta_enqueued = run_classify_and_meta(
                state,
                ged,
                document_id,
                type_id.is_some(),
                false,
                ai_opt_out,
            )
            .await;
            // Phase 2 (design 2026-12-20) : pivot = première extraction —
            // branche sans méta → callback de l'app déposante par extract.
            if !meta_enqueued {
                enqueue_notify_if_due(state, document_id).await;
            }
            // Fin de chaîne : le sync reste enfilé même en échec
            // d'extraction — le document reste retrouvable par titre.
            let sync_job_id = uuid::Uuid::new_v4().to_string();
            if let Err(err) =
                sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')")
                    .bind(&sync_job_id)
                    .bind(document_id)
                    .execute(&state.pool)
                    .await
            {
                error!("❌ Enqueue job sync ({document_id}) : {err}");
            }
        }
    }
}

/// Phase 3 (lecture unique) : écrit le texte doc-ia — garde
/// `text_content IS NULL` (le premier résultat qui écrit gagne :
/// classification puis méta) + `search_status='indexed'`, puis enfile
/// `identity` (scan local sur le texte doc-ia) + `sync` (indexer le
/// texte). `false` si texte trop court (< [`SCAN_TEXT_THRESHOLD`]) ou déjà
/// écrit. Jamais d'échec propagé (best-effort, miroir phases 1-2).
pub async fn capture_docia_text(state: &AppState, document_id: &str, text: &str) -> bool {
    if text.trim().chars().count() < SCAN_TEXT_THRESHOLD {
        return false;
    }
    let updated = sqlx::query(
        "UPDATE documents SET text_content = $2, search_status='indexed' \
         WHERE id = $1 AND text_content IS NULL",
    )
    .bind(document_id)
    .bind(text)
    .execute(&state.pool)
    .await;
    match updated {
        Ok(res) if res.rows_affected() == 1 => {
            let identity_pending: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'identity' \
                 AND state IN ('pending','running')",
            )
            .bind(document_id)
            .fetch_one(&state.pool)
            .await
            .unwrap_or(0);
            if identity_pending == 0 {
                let identity_job_id = uuid::Uuid::new_v4().to_string();
                if let Err(err) = sqlx::query(
                    "INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'identity')",
                )
                .bind(&identity_job_id)
                .bind(document_id)
                .execute(&state.pool)
                .await
                {
                    error!("❌ Enqueue job identity ({document_id}) : {err}");
                }
            }
            let sync_job_id = uuid::Uuid::new_v4().to_string();
            if let Err(err) =
                sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')")
                    .bind(&sync_job_id)
                    .bind(document_id)
                    .execute(&state.pool)
                    .await
            {
                error!("❌ Enqueue job sync ({document_id}) : {err}");
            }
            true
        }
        Ok(_) => false, // texte déjà écrit (classify puis méta : le premier gagne)
        Err(err) => {
            error!("❌ Écriture text_content doc-ia ({document_id}) : {err}");
            false
        }
    }
}

/// Phase 3 (lecture unique) : le texte est-il déjà renseigné ? — distingue
/// capture-false « déjà écrit par un chemin concurrent » (pas de fallback)
/// de capture-false « texte doc-ia absent/court » (fallback OCR une fois).
pub async fn text_content_present(pool: &sqlx::PgPool, document_id: &str) -> bool {
    let (text,): (Option<String>,) =
        sqlx::query_as("SELECT text_content FROM documents WHERE id = $1")
            .bind(document_id)
            .fetch_one(pool)
            .await
            .unwrap_or((None,));
    text.is_some()
}

/// Phase 3 (lecture unique) : fallback OCR — UNE tentative, puis la même
/// finalisation que [`capture_docia_text`] (texte accepté tel quel, miroir
/// historique T1). `false` = OCR en échec → l'appelant pose
/// `search_status='failed'` + sync (terminal, `pending` jamais terminal).
async fn write_text_indexed(pool: &sqlx::PgPool, document_id: &str, text: &str) -> bool {
    let updated = sqlx::query(
        "UPDATE documents SET text_content = $2, search_status='indexed' \
         WHERE id = $1 AND text_content IS NULL",
    )
    .bind(document_id)
    .bind(text)
    .execute(pool)
    .await;
    match updated {
        Ok(res) if res.rows_affected() == 1 => {
            // Garde sur TOUS les états : l'identité n'est jamais revue à
            // l'aveugle (règle métier phase 1).
            let identity_any: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM jobs WHERE document_id = $1 \
                 AND job_type = 'identity'",
            )
            .bind(document_id)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
            if identity_any == 0 {
                let identity_job_id = uuid::Uuid::new_v4().to_string();
                if let Err(err) = sqlx::query(
                    "INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'identity')",
                )
                .bind(&identity_job_id)
                .bind(document_id)
                .execute(pool)
                .await
                {
                    error!("❌ Enqueue job identity ({document_id}) : {err}");
                }
            }
            let sync_job_id = uuid::Uuid::new_v4().to_string();
            if let Err(err) =
                sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')")
                    .bind(&sync_job_id)
                    .bind(document_id)
                    .execute(pool)
                    .await
            {
                error!("❌ Enqueue job sync ({document_id}) : {err}");
            }
            info!(
                "📄 Document {document_id} : fallback OCR écrit ({} car.)",
                text.trim().chars().count()
            );
            true
        }
        Ok(_) => true, // écrit par un chemin concurrent — ok
        Err(err) => {
            error!("❌ Écriture text_content fallback OCR ({document_id}) : {err}");
            false
        }
    }
}

async fn mark_failed_with_sync(pool: &sqlx::PgPool, document_id: &str, reason: &str) {
    if let Err(db_err) = sqlx::query("UPDATE documents SET search_status='failed' WHERE id = $1")
        .bind(document_id)
        .execute(pool)
        .await
    {
        error!("❌ Document {document_id} : search_status='failed' impossible : {db_err}");
    }
    let sync_job_id = uuid::Uuid::new_v4().to_string();
    if let Err(err) =
        sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')")
            .bind(&sync_job_id)
            .bind(document_id)
            .execute(pool)
            .await
    {
        error!("❌ Enqueue job sync ({document_id}) : {err}");
    }
    warn!("⚠️ Document {document_id} : {reason} — terminal failed");
}

pub async fn fallback_ocr_if_needed(
    state: &AppState,
    ged: &GedSettings,
    document_id: &str,
    full: &StdPath,
    mime: &str,
) {
    // Gate (revue I3) : un document déjà indexé (PDF numérique extrait,
    // capture doc-ia concurrente) ne déclenche JAMAIS d'OCR ni de
    // dégradation — le fallback ne sert que les textes manquants.
    if text_content_present(&state.pool, document_id).await {
        return;
    }
    match crate::extraction::ocr_fallback(full, mime, ged).await {
        // Miroir T1 : le texte OCR est accepté tel quel (même court).
        Ok(text) if !text.trim().is_empty() => {
            write_text_indexed(&state.pool, document_id, &text).await;
        }
        // OCR vide : terminal `failed` (Review Focus 4 — `pending` jamais
        // terminal, et pas d'« indexed » sans texte).
        Ok(_) => {
            mark_failed_with_sync(
                &state.pool,
                document_id,
                "OCR fallback sans texte exploitable",
            )
            .await;
        }
        Err(ocr_err) => {
            mark_failed_with_sync(
                &state.pool,
                document_id,
                &format!("OCR fallback en échec ({ocr_err})"),
            )
            .await;
        }
    }
}

/// Job `classify` (détection IA manuelle — endpoint POST /analyze) :
/// classification doc-ia déclenchée À LA DEMANDE sur un document SANS type.
/// Miroir du pipeline d'ingestion : type posé → jobs `meta` (enrichissement
/// en cascade) + `sync` (le type_code vient de changer, meili.rs l'indexe).
/// Best-effort TOTAL : doc-ia down, document déjà typé entre-temps (course
/// avec un PUT humain — classify_document relit type_id et refuse) → job
/// terminé SANS erreur, aucun enrichissement partiel ni retry (une nouvelle
/// relance manuelle reste toujours possible).
async fn process_classify(
    state: &Arc<AppState>,
    ged: &Arc<GedSettings>,
    job_id: &str,
    document_id: &str,
) {
    let classified = ai::classify_document(
        &state.pool,
        ged,
        &state,
        &state.cfg.uploads_dir,
        document_id,
    )
    .await;
    if classified {
        // Méta en cascade (miroir process_extract : le type vient d'être
        // posé par l'IA, l'enrichissement suit immédiatement) — best-effort
        // (INSERT loggé, jamais bloquant).
        let meta_job_id = uuid::Uuid::new_v4().to_string();
        if let Err(err) =
            sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'meta')")
                .bind(&meta_job_id)
                .bind(document_id)
                .execute(&state.pool)
                .await
        {
            error!("❌ Enqueue job meta ({document_id}) : {err}");
        }
        // Sync Meili : sans lui, la recherche ne verrait le type appliqué
        // qu'au prochain push du document (miroir ruling 1 de l'ingestion).
        let sync_job_id = uuid::Uuid::new_v4().to_string();
        if let Err(err) =
            sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')")
                .bind(&sync_job_id)
                .bind(document_id)
                .execute(&state.pool)
                .await
        {
            error!("❌ Enqueue job sync ({document_id}) : {err}");
        }
        info!("🤖 Classification manuelle réussie pour {document_id} — méta + sync planifiés");
    }
    let _ = complete_job(&state.pool, job_id).await;
}

/// Job `notify` (Phase 2, design 2026-12-20-ged-phase2) — callback des
/// résultats IA vers l'app déposante : résout `source_app` par découverte
/// Hub puis ENFILE l'envoi dans l'OUTBOX GARANTIE (`POST
/// /api/m2m/ged-results`, auth M2M régénérée à la livraison, 10 retries
/// backoff 30·2ⁿ — la garantie de livraison vit dans l'outbox, le job est
/// terminé dès l'enfilement). `ai_notified` trace le point de bascule.
/// Gardes : sans `source_app` ou auto-dépôt → job terminé sans rien.
/// App absente de la découverte → retry (fail_job retryable, comme
/// extract). Best-effort total : jamais d'échec d'ingestion/worker.
async fn process_notify(
    state: &Arc<AppState>,
    ged: &Arc<GedSettings>,
    job_id: &str,
    document_id: &str,
) {
    let attempts = 0; // le job notify n'est jamais retryé côté ged-am : les retries vivent dans l'outbox
    let row = match sqlx::query_as::<_, DocumentRow>(&format!(
        "{SELECT_DOCUMENT} WHERE d.id = $1 AND d.deleted_at IS NULL"
    ))
    .bind(document_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => {
            warn!("⚠️ Job {job_id} : document {document_id} introuvable — job terminé");
            let _ = complete_job(&state.pool, job_id).await;
            return;
        }
        Err(err) => {
            fail_job(
                &state.pool,
                job_id,
                document_id,
                attempts,
                &format!("lecture document : {err}"),
                false,
            )
            .await;
            return;
        }
    };
    let Some(slug) = row.source_app else {
        // Dépôt humain / app sans header : rien à notifier (le job ne
        // devrait pas exister — garde ceinture + bretelles).
        let _ = complete_job(&state.pool, job_id).await;
        return;
    };
    if slug == state.cfg.app_slug {
        let _ = complete_job(&state.pool, job_id).await;
        return;
    }

    // Statut : opt-out / IA désactivée → skipped (aucun traitement IA
    // demandé, même si le document est typé manuellement) ; type présent →
    // done ; dernier event IA en échec → failed ; mime sans extraction →
    // no_ai ; sinon failed.
    let dernier_event: Option<String> = sqlx::query_scalar(
        "SELECT event FROM ( \
           SELECT DISTINCT ON (document_id) document_id, event \
           FROM ai_events WHERE document_id = $1 \
           ORDER BY document_id, created_at DESC, id DESC \
         ) latest",
    )
    .bind(document_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten();
    let status = if row.ai_opt_out || !ged.ged_ai_enabled {
        "skipped"
    } else if row.type_id.is_some() {
        "done"
    } else if matches!(
        dernier_event.as_deref(),
        Some("meta_failed") | Some("classify_failed")
    ) {
        "failed"
    } else if row.search_status == "skipped" {
        "no_ai"
    } else {
        "failed"
    };

    // Résolution de l'app déposante (découverte Hub, cache 60 s + force).
    let service = match state.m2m.get_service_by_slug(&slug).await {
        Some(service) => Some(service),
        None => state
            .m2m
            .discover_force()
            .await
            .into_iter()
            .find(|service| service.slug == slug),
    };
    let Some(service) = service else {
        fail_job(
            &state.pool,
            job_id,
            document_id,
            attempts,
            &format!("app déposante '{slug}' introuvable dans la découverte Hub"),
            false,
        )
        .await;
        return;
    };

    // Callback résolu → outbox garantie (l'URL est résolue MAINTENANT ; le
    // token M2M est régénéré à la LIVRAISON par l'AuthProvider).
    use hub_client::m2m::GuaranteeSink;
    let url = format!(
        "{}/api/m2m/ged-results",
        service.api_url.trim_end_matches('/')
    );
    let payload = json!({
        "ged_document_id": document_id,
        "titre": row.titre,
        "filename": row.filename,
        "source_app": slug,
        "status": status,
        "type": row.type_id.as_ref().map(|id| json!({
            "id": id,
            "code": row.type_code,
            "libelle": row.type_libelle,
            "ai_suggested": row.ai_suggested,
        })),
        "metadata": row.metadata,
        "ai_meta_keys": row.ai_meta_keys,
        "ai_meta_suggested": row.ai_meta_suggested,
        "identity": row.ext_id.as_ref().map(|id| json!({
            "kind": row.ext_kind,
            "id": id,
            "nom": row.ext_nom,
            "prenom": row.ext_prenom,
        })),
        "search_status": row.search_status,
        "created_at": row.created_at.to_rfc3339(),
        "processed_at": chrono::Utc::now().to_rfc3339(),
    });
    let enqueued = state
        .outbox
        .enqueue(
            url,
            "POST".to_string(),
            Some(json!({})),
            Some(payload),
            Some(slug.clone()),
            Some(json!({"type": "m2m", "slug": slug})),
            10,
        )
        .await;
    if enqueued == 0 {
        fail_job(
            &state.pool,
            job_id,
            document_id,
            attempts,
            "échec d'écriture outbox (callback non enfilé)",
            false,
        )
        .await;
        return;
    }
    let type_code = row.type_code.clone();
    ai::record_event(
        &state.pool,
        document_id,
        "ai_notified",
        type_code.as_deref(),
    )
    .await;
    let _ = complete_job(&state.pool, job_id).await;
    info!("📤 Callback résultats IA enfilé vers '{slug}' ({document_id}, {status})");
}

/// Job `sync` (Task 7) : push du document vers Meilisearch — UNE ligne SQL
/// = un doc ([`meili_doc_json`], texte tronqué `ged_text_max_bytes`).
/// Retry/backoff identiques à `extract` (3 tentatives) mais SANS toucher
/// `search_status` : le texte extrait reste la vérité même si Meili est
/// en panne (rebuild admin pour rattraper). Document supprimé/purgé
/// entre-temps → job terminé (le DELETE handler et la purge ont déjà
/// retiré l'index).
async fn process_sync(
    state: &Arc<AppState>,
    ged: &Arc<GedSettings>,
    job_id: &str,
    document_id: &str,
    attempts: i32,
) {
    let row = sqlx::query_as::<_, DocumentRow>(&format!(
        "{SELECT_DOCUMENT} WHERE d.id = $1 AND d.deleted_at IS NULL"
    ))
    .bind(document_id)
    .fetch_optional(&state.pool)
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => {
            warn!("⚠️ Job {job_id} : document {document_id} supprimé — sync annulé (index à jour)");
            let _ = complete_job(&state.pool, job_id).await;
            return;
        }
        Err(err) => {
            fail_job(
                &state.pool,
                job_id,
                document_id,
                attempts,
                &format!("lecture document : {err}"),
                false,
            )
            .await;
            return;
        }
    };

    // Lecture du texte (G7) : un échec DB est LOGGÉ (warn) — le push part
    // sans text_content plutôt qu'en silence (le rebuild admin
    // resynchronisera ; le `ok().flatten()` antérieur masquait la panne).
    let text: Option<String> = match sqlx::query_as::<_, (Option<String>,)>(
        "SELECT text_content FROM documents WHERE id = $1",
    )
    .bind(document_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some((text,))) => text,
        Ok(None) => None,
        Err(err) => {
            warn!("⚠️ Lecture text_content ({document_id}) impossible — push sans texte : {err}");
            None
        }
    };
    let truncated = text.map(|text| truncate_text(&text, ged.ged_text_max_bytes).to_string());
    let doc = meili_doc_json(&row, truncated.as_deref());

    let client = MeiliClient::from_settings(ged);
    match client.push(std::slice::from_ref(&doc)).await {
        Ok(()) => {
            let _ = complete_job(&state.pool, job_id).await;
            info!("🔎 Document {document_id} poussé vers Meilisearch");
        }
        // Retry 3 identiques à extract, SANS toucher search_status (le
        // texte est déjà extrait et en base — une panne Meili n'est pas
        // un échec d'extraction ; le rebuild admin resynchronisera).
        Err(err) => fail_job(&state.pool, job_id, document_id, attempts, &err, false).await,
    }
}

/// Job terminé avec succès (`state='done'`).
async fn complete_job(pool: &sqlx::PgPool, job_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE jobs SET state='done', updated_at=NOW() WHERE id = $1")
        .bind(job_id)
        .execute(pool)
        .await
        .map(|_| ())
}

/// Échec de traitement : `attempts+1` ; en-deçà de [`MAX_ATTEMPTS`] →
/// re-queue 'pending' (le backoff `attempts * 10 s` est porté par
/// `updated_at` + le filtre du claim), sinon `state='error'` +
/// `last_error`. `touch_search_status` : seul le job `extract` peut
/// basculer le document en `search_status='failed'` (échec D'EXTRACTION,
/// Review Focus 1) — le job `sync` en échec (panne Meili) ne touche
/// JAMAIS l'état de recherche (le texte reste extrait et en base, le
/// rebuild admin resynchronisera, spec v2 §6). Jamais de panic : une DB
/// injoignable est loggée, la boucle continue.
async fn fail_job(
    pool: &sqlx::PgPool,
    job_id: &str,
    document_id: &str,
    attempts: i32,
    err: &str,
    touch_search_status: bool,
) {
    let new_attempts = attempts + 1;
    if new_attempts >= MAX_ATTEMPTS {
        if let Err(db_err) = sqlx::query(
            "UPDATE jobs SET state='error', attempts=$2, last_error=$3, updated_at=NOW() \
             WHERE id = $1",
        )
        .bind(job_id)
        .bind(new_attempts)
        .bind(err)
        .execute(pool)
        .await
        {
            error!("❌ Job {job_id} : écriture état 'error' impossible : {db_err}");
        }
        if touch_search_status {
            if let Err(db_err) =
                sqlx::query("UPDATE documents SET search_status='failed' WHERE id = $1")
                    .bind(document_id)
                    .execute(pool)
                    .await
            {
                error!("❌ Document {document_id} : search_status='failed' impossible : {db_err}");
            }
        }
        error!(
            "❌ Job {job_id} (document {document_id}) : échec définitif après \
             {new_attempts} tentatives : {err}"
        );
    } else {
        if let Err(db_err) = sqlx::query(
            "UPDATE jobs SET state='pending', attempts=$2, last_error=$3, updated_at=NOW() \
             WHERE id = $1",
        )
        .bind(job_id)
        .bind(new_attempts)
        .bind(err)
        .execute(pool)
        .await
        {
            error!("❌ Job {job_id} : re-queue impossible : {db_err}");
        }
        warn!(
            "⚠️ Job {job_id} : tentative {new_attempts}/{MAX_ATTEMPTS} échouée, \
             re-queue (backoff {new_attempts}×10 s) : {err}"
        );
    }
}

/// Purge RGPD (Task 6, spec v2 §6, ruling 2 ; vague 2 §2.3 : advisory
/// lock) : tout document `retention_until < today` — ACTIF ou soft-deleted
/// — est purgé : 1. INSERT purge_log AVANT toute suppression (traçabilité :
/// la ligne documents disparaît, le journal reste ; INSERT en échec →
/// document CONSERVÉ, jamais de purge sans trace) ; 2. suppression du
/// FICHIER ([`storage::delete_document`], idempotent) ; 3. suppression de
/// la LIGNE (jobs liés par CASCADE) + 4. purge des jobs 'done' > 7 jours
/// (G4, loggée à part). Stateless — aucune table d'état : appelé au boot
/// puis toutes les 24 h par la boucle. Retourne le nombre de documents
/// purgés.
///
/// Vague 2 (N instances) : le sweep est sous advisory lock
/// `hashtext('ged-am:sweep')` — `pg_try_advisory_lock` AVANT tout : lock
/// non obtenu → info + skip (re-tenté au prochain cycle 24 h), lock
/// obtenu → sweep complet puis `pg_advisory_unlock` déféré (aucun `?`
/// entre lock et unlock : l'unlock est explicite sur le SEUL chemin de
/// retour NORMAL ; les sorties ANORMALES — panic unwind, early return —
/// passent par le drop-guard [`SweepLockGuard`], qui ferme la connexion
/// et libère ainsi le lock). Le lock est SESSION-scoped : try-lock ET
/// unlock passent par UNE connexion dédiée du pool (deux requêtes de pool
/// peuvent tomber sur deux sessions — l'unlock d'une session étrangère ne
/// libère rien) ; une instance crashée libère le lock d'elle-même
/// (connexion fermée). Unlock non confirmé OU abandon anormal → la
/// connexion est FERMÉE (détachée du pool), jamais rendue au pool avec un
/// lock résiduel (les sweeps suivants skippéraient à l'infini).
pub async fn sweep_retention(
    state: &Arc<AppState>,
    ged: &Arc<GedSettings>,
    today: NaiveDate,
) -> usize {
    // Une SEULE connexion dédiée pour la session du lock (voir doc).
    let mut lock_conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(err) => {
            error!("❌ Sweep rétention : connexion advisory lock impossible : {err}");
            return 0;
        }
    };
    let locked =
        sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock(hashtext('ged-am:sweep'))")
            .fetch_one(&mut *lock_conn)
            .await;
    match locked {
        Ok(true) => {}
        Ok(false) => {
            info!(
                "🧹 Sweep rétention : déjà en cours sur une autre instance — skip \
                 (re-tenté au prochain cycle)"
            );
            return 0; // lock non obtenu : rien à libérer
        }
        Err(err) => {
            error!("❌ Sweep rétention : advisory lock impossible : {err}");
            return 0; // pas de lock pris : rien à libérer
        }
    }

    // Lock tenu : la connexion passe sous le drop-guard — toute sortie
    // anormale (panic unwind d'[`isolated`], early return futur) détache +
    // ferme la connexion via [`SweepLockGuard::drop`], jamais de retour au
    // pool avec un lock résiduel (les sweeps suivants, sur TOUTES les
    // instances, skippéraient silencieusement jusqu'au redémarrage).
    let mut guard = SweepLockGuard {
        conn: Some(lock_conn),
    };

    // Sweep complet ; l'unlock est explicite ci-dessous (aucun `?` entre
    // lock et unlock — déferral, brief vague 2).
    let purged = sweep_retention_locked(state, ged, today).await;

    // Libération normale : la connexion est REPRISE au guard (le drop
    // ultérieur devient un no-op), l'unlock est tenté explicitement.
    let mut lock_conn = guard.take().expect("connexion du lock sous le guard");
    let unlocked =
        sqlx::query_scalar::<_, bool>("SELECT pg_advisory_unlock(hashtext('ged-am:sweep'))")
            .fetch_one(&mut *lock_conn)
            .await;
    if !matches!(unlocked, Ok(true)) {
        // Unlock non confirmé : la session peut retenir le lock — fermeture
        // explicite (le close libère le lock session-scoped, parité crash).
        warn!(
            "⚠️ Sweep rétention : advisory unlock non confirmé ({unlocked:?}) — \
             connexion fermée pour libérer le lock"
        );
        let conn = lock_conn.detach();
        if let Err(err) = conn.close().await {
            error!("❌ Sweep rétention : fermeture connexion lock : {err}");
        }
    }
    purged
}

/// Drop-guard de la connexion du lock advisory du sweep ([`sweep_retention`],
/// review vague 2) : possède la connexion dédiée tant que le lock est tenu.
/// Libération NORMALE : [`sweep_retention`] reprend la connexion
/// ([`SweepLockGuard::take`]) et tente l'unlock explicite. Abandon anormal
/// (panic unwind entre try-lock et take — la panic traverse CE frame AVANT
/// d'être capturée par [`isolated`], appliqué au niveau de la boucle
/// appelante — ou early return futur) : [`Drop`] détache + ferme la
/// connexion, le close libérant le lock SESSION-scopé (parité crash, même
/// technique que le chemin « unlock non confirmé »). La fermeture est
/// `tokio::spawn`ée (Drop est sync) — le drop survient dans le contexte d'un
/// poll de tâche tokio ; seule exception : l'arrêt du runtime (spawn
/// paniquerait), où le process se termine de toute façon et le lock meurt
/// avec lui — trade-off assumé.
struct SweepLockGuard {
    conn: Option<sqlx::pool::PoolConnection<sqlx::Postgres>>,
}

impl SweepLockGuard {
    /// Reprise de la connexion pour la libération normale (unlock explicite)
    /// — le [`Drop`] ne fait alors plus rien.
    fn take(&mut self) -> Option<sqlx::pool::PoolConnection<sqlx::Postgres>> {
        self.conn.take()
    }
}

impl Drop for SweepLockGuard {
    fn drop(&mut self) {
        let Some(conn) = self.conn.take() else {
            return; // libération normale déjà effectuée
        };
        warn!(
            "⚠️ Sweep rétention : abandon anormal avec le lock advisory tenu \
             (panic unwind ?) — connexion fermée pour libérer le lock"
        );
        let conn = conn.detach();
        tokio::spawn(async move {
            if let Err(err) = conn.close().await {
                error!("❌ Sweep rétention : fermeture connexion lock (drop-guard) : {err}");
            }
        });
    }
}

/// Corps du sweep (post-advisory-lock) — lecture des échus, purge_log
/// AVANT, fichier, ligne+CASCADE, retrait Meili best-effort, jobs 'done'
/// > 7 jours. Isolé pour déférer l'unlock (voir [`sweep_retention`]).
async fn sweep_retention_locked(
    state: &Arc<AppState>,
    ged: &Arc<GedSettings>,
    today: NaiveDate,
) -> usize {
    let rows = sqlx::query_as::<
        _,
        (
            String,
            String,
            String,
            String,
            Option<String>,
            Option<NaiveDate>,
        ),
    >(
        "SELECT id, stored_path, titre, filename, sha256, retention_until \
         FROM documents WHERE retention_until < $1",
    )
    .bind(today)
    .fetch_all(&state.pool)
    .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(err) => {
            error!("❌ Sweep rétention : lecture des documents échus impossible : {err}");
            return 0;
        }
    };

    let mut purged = 0usize;
    // Client construit UNE fois par passage (Task 7 : retrait de l'index
    // best-effort, l'échec est loggé, JAMAIS bloquant — ruling 2).
    let meili = MeiliClient::from_settings(ged);
    for (id, stored_path, titre, filename, sha256, retention_until) in rows {
        // 1. purge_log AVANT (colonne document_id encore valide). Task 7 :
        //    la colonne legacy des fiches internes n'est plus journalisée
        //    (la purge purge des documents, pas des personnes).
        let logged = sqlx::query(
            "INSERT INTO purge_log (id, document_id, titre, filename, sha256, \
             retention_until, details) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(&id)
        .bind(&titre)
        .bind(&filename)
        .bind(&sha256)
        .bind(retention_until)
        .bind(json!({ "reason": "retention_expired" }))
        .execute(&state.pool)
        .await;
        if let Err(err) = logged {
            error!("❌ Purge {id} : purge_log impossible ({err}) — document conservé");
            continue;
        }
        // 2. Fichier (idempotent — absent du volume = OK).
        let full = StdPath::new(&state.cfg.uploads_dir).join(&stored_path);
        if let Err(err) = storage::delete_document(&full) {
            error!("⚠️ Purge {id} : fichier {stored_path} non supprimé : {err}");
        }
        // 3. Ligne — les jobs liés disparaissent par ON DELETE CASCADE.
        match sqlx::query("DELETE FROM documents WHERE id = $1")
            .bind(&id)
            .execute(&state.pool)
            .await
        {
            Ok(_) => {
                // 3bis. Retrait de l'index Meilisearch (best-effort).
                if let Err(err) = meili.delete_doc(&id).await {
                    warn!("⚠️ Purge {id} : retrait Meili impossible : {err}");
                }
                info!(
                    "🗑️ Purge RGPD : document {id} (« {titre} », fichier {stored_path}, \
                     rétention échue {:?})",
                    retention_until.map(|d| d.to_string())
                );
                purged += 1;
            }
            Err(err) => error!("❌ Purge {id} : suppression de la ligne impossible : {err}"),
        }
    }

    // 4. Hygiène de la file (G4) : les jobs 'done' de plus de 7 jours sont
    //    purgés — chaque dépôt crée extract+sync et, jusqu'ici, aucune
    //    rotation n'existait (croissance sans borne de `jobs`). Les states
    //    pending/running/error ne sont JAMAIS touchés (trace des échecs
    //    conservée, jobs en vol intacts). Échec → loggé, non bloquant (le
    //    sweep RGPD reste la priorité).
    match sqlx::query(
        "DELETE FROM jobs \
         WHERE state = 'done' AND updated_at < NOW() - interval '7 days'",
    )
    .execute(&state.pool)
    .await
    {
        Ok(result) => {
            let purged_jobs = result.rows_affected();
            if purged_jobs > 0 {
                info!("🧹 Sweep rétention : {purged_jobs} job(s) 'done' > 7 jours purgé(s)");
            }
        }
        Err(err) => error!("❌ Sweep rétention : purge des jobs 'done' impossible : {err}"),
    }

    purged
}

// ---------------------------------------------------------------------------
// Tests unitaires internes — isolation panic (fix review C, plan)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Une panic dans un tick est ABSORBÉE (pas propagée à la boucle) et
    /// loggée ; un tick sain passe tel quel. Pin structurel de l'isolation
    /// « par itération » exigée par le plan : même si la boucle est
    /// panic-free par construction, une panic future ne tue ni l'ingestion
    /// ni le sweep RGPD.
    #[tokio::test]
    async fn isolated_absorbs_panic_and_passes_values() {
        // Silence du hook de panic pour un output de test propre (la panic
        // EST attendue et capturée par catch_unwind).
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));

        let panicked = isolated(AssertUnwindSafe(async {
            panic!("boom ingestion");
        }))
        .await;
        let healthy = isolated(AssertUnwindSafe(async { 42u8 })).await;

        // Restaure le hook AVANT tout assert (les asserts peuvent paniquer).
        std::panic::set_hook(default_hook);

        assert!(panicked.is_none(), "panic absorbée : None, jamais propagée");
        assert_eq!(healthy, Some(42), "tick sain transmis intact");
    }

    /// Binding « fallback uuid4 » : sans env ni hostname, le repli est un
    /// uuid v4 — parsable ET unique (deux appels consécutifs diffèrent),
    /// jamais l'id statique partagé `ged-worker` (review round 1, Important
    /// #1 : deux workers sur le repli auraient eu le même `claimed_by`).
    #[test]
    fn instance_id_fallback_is_fresh_uuid() {
        let first = instance_id_from(None, None, None);
        let second = instance_id_from(None, None, None);

        let parsed = uuid::Uuid::parse_str(&first).expect("repli parseable comme uuid");
        assert_ne!(
            parsed.get_version_num(),
            0,
            "variante renseignée (v4 attendu)"
        );
        assert_ne!(first, second, "deux replis consécutifs sont uniques");
        assert_ne!(first, "ged-worker", "jamais l'ancien id statique partagé");
    }

    /// Les valeurs vides/whitespace ne masquent pas le repli : un
    /// GED_WORKER_INSTANCE_ID="" retombe sur HOSTNAME, un HOSTNAME="   "
    /// retombe sur /etc/hostname, tous vides → uuid.
    #[test]
    fn instance_id_empty_values_skipped() {
        let from_hostname = instance_id_from(Some(String::new()), Some("  wkr-a  ".into()), None);
        assert_eq!(from_hostname, "wkr-a", "env vide ignorée, hostname trimé");

        let uuid = instance_id_from(Some(String::new()), Some("   ".into()), None);
        uuid::Uuid::parse_str(&uuid).expect("tout vide → uuid");
    }

    /// Ordre de priorité : l'env dédié gagne sur HOSTNAME et /etc/hostname.
    #[test]
    fn instance_id_env_wins() {
        let id = instance_id_from(
            Some("wkr-explicit".into()),
            Some("wkr-host".into()),
            Some("wkr-file\n".into()),
        );
        assert_eq!(id, "wkr-explicit", "GED_WORKER_INSTANCE_ID prioritaire");
    }

    /// Pin du drop-guard du lock advisory ([`SweepLockGuard`]) : un abandon
    /// SANS libération normale (panic unwind simulé par un drop direct du
    /// guard) détache + ferme la connexion — le lock SESSION-scopé est
    /// libéré par la fermeture (parité crash), prouvé par un try-lock
    /// RÉUSSI depuis une connexion sonde distincte. Sans DATABASE_URL :
    /// skip gracieux (même convention que les tests d'intégration). Clé de
    /// lock dédiée : aucune collision avec le sweep réel.
    #[tokio::test]
    async fn sweep_lock_guard_drop_without_release_releases_lock() {
        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let Ok(pool) = sqlx::PgPool::connect(&url).await else {
            return;
        };

        // Lock pris sur une connexion dédiée, connexion passée sous le
        // guard, abandon anormal (le drop du guard = ce que fait le panic
        // unwind entre try-lock et libération normale).
        {
            let mut conn = pool.acquire().await.expect("connexion dédiée");
            let locked = sqlx::query_scalar::<_, bool>(
                "SELECT pg_try_advisory_lock(hashtext('ged-am:sweep-guard-test'))",
            )
            .fetch_one(&mut *conn)
            .await
            .expect("try-lock connexion dédiée");
            assert!(locked, "pré-requis : lock libre");
            let guard = SweepLockGuard { conn: Some(conn) };
            drop(guard); // panic unwind simulé
        }

        // La fermeture est spawnée par le Drop : polling borné (~2 s) sur
        // une connexion sonde jusqu'à libération du lock.
        let mut probe = pool.acquire().await.expect("connexion sonde");
        let mut released = false;
        for _ in 0..100 {
            let free = sqlx::query_scalar::<_, bool>(
                "SELECT pg_try_advisory_lock(hashtext('ged-am:sweep-guard-test'))",
            )
            .fetch_one(&mut *probe)
            .await
            .expect("try-lock sonde");
            if free {
                released = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Nettoyage (la sonde détient le lock si released — unlock ; sinon
        // le unlock rend false, sans effet).
        let _: bool = sqlx::query_scalar::<_, bool>(
            "SELECT pg_advisory_unlock(hashtext('ged-am:sweep-guard-test'))",
        )
        .fetch_one(&mut *probe)
        .await
        .unwrap_or(false);
        // La sonde est rendue AVANT le close (Pool::close attend les
        // checkouts — close().await avec une connexion encore détenue
        // dead-lockerait sur lui-même). Le `assert!(released)` vient
        // APRÈS le nettoyage : un échec n'a pas à fuir la sonde ni
        // bloquer le close du pool.
        drop(probe);
        pool.close().await;
        assert!(
            released,
            "drop du guard sans libération normale → connexion fermée, lock libéré"
        );
    }
}
