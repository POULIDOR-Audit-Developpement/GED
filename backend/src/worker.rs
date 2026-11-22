// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Worker GED (Task 6, plan 2026-11-22-ged-am-v2, spec v2 §6) — ingestion
//! asynchrone + purge RGPD, entièrement en fond (le serveur ne dépend
//! JAMAIS de la vitesse des subprocess poppler/tesseract).
//!
//! Boucle ([`spawn`], no-op si `GED_WORKER_ENABLED=0`) :
//! 1. boot : reset des jobs 'running' orphelins d'un crash (→ 'pending',
//!    immédiatement re-claimables) puis PREMIER passage du sweep rétention
//!    — stateless, rejoué toutes les 24 h (aucune table d'état, ruling 2) ;
//! 2. claim d'UN job ([`claim_job`] : `FOR UPDATE SKIP LOCKED` — exclusif
//!    entre workers concurrents, ordre `created_at`, backoff
//!    `attempts * 10 s`), traitement ([`run_once`]), sleep
//!    `ged_worker_poll_ms`.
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
//! `claim_job` / `run_once` sont `pub` pour le harness d'intégration
//! (exclusivité du claim, run « manuel de la boucle » des tests) — en
//! production seul [`spawn`] est appelé (main.rs).

use std::path::Path as StdPath;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{NaiveDate, Utc};
use serde_json::json;
use tracing::{error, info, warn};

use hub_client::state::AppState;

use crate::extraction::{extract_text, truncate_text, ExtractOutcome};
use crate::meili::MeiliClient;
use crate::routes::documents::{meili_doc_json, DocumentRow, SELECT_DOCUMENT};
use crate::storage;

/// Tentatives maximum d'un job avant `state='error'` (spec v2 §6).
const MAX_ATTEMPTS: i32 = 3;
/// Intervalle du sweep rétention (ruling 2 : boot puis toutes les 24 h).
const SWEEP_INTERVAL: Duration = Duration::from_secs(24 * 3600);

/// Démarre la boucle du worker en tâche de fond — no-op si
/// `GED_WORKER_ENABLED=0` (main.rs double le garde, ceinture + bretelles).
pub fn spawn(state: Arc<AppState>) {
    if !state.cfg.ged_worker_enabled {
        info!("worker GED désactivé (GED_WORKER_ENABLED=0)");
        return;
    }
    tokio::spawn(async move { worker_loop(state).await });
}

/// Boucle infinie du worker : boot (orphelins + sweep), puis claim /
/// traitement / sleep `ged_worker_poll_ms`, sweep re-déclenché toutes les
/// 24 h. Aucun retour en erreur ne sort de la boucle : le worker ne crash
/// jamais (chaque incident est loggé et le cycle reprend).
async fn worker_loop(state: Arc<AppState>) {
    info!("worker GED démarré");

    // Jobs 'running' restés d'un crash précédent → 'pending' : un job
    // interrompu en vol est rejoué au boot (l'extraction est idempotente).
    if let Err(err) =
        sqlx::query("UPDATE jobs SET state='pending' WHERE state='running'")
            .execute(&state.pool)
            .await
    {
        error!("❌ Reset jobs orphelins : {err}");
    }

    // Premier passage immédiat (ruling 2), puis toutes les 24 h.
    let mut last_sweep = Instant::now();
    run_sweep(&state).await;

    // Meilisearch (Task 7) : settings appliqués au boot si joignable —
    // best-effort : panne → recherche en repli SQL dégradé (Review Focus 2,
    // jamais bloquant ; un rebuild admin réconciliera au besoin).
    let client = MeiliClient::from_cfg(&state.cfg);
    if client.healthy().await {
        match client.ensure_settings().await {
            Ok(()) => info!("🔎 Meilisearch prêt (index + settings appliqués)"),
            Err(err) => warn!("⚠️ Meilisearch settings au boot : {err}"),
        }
    } else {
        warn!("⚠️ Meilisearch injoignable au boot — recherche en repli SQL dégradé");
    }

    loop {
        run_once(&state).await;
        tokio::time::sleep(Duration::from_millis(state.cfg.ged_worker_poll_ms)).await;
        if last_sweep.elapsed() >= SWEEP_INTERVAL {
            run_sweep(&state).await;
            last_sweep = Instant::now();
        }
    }
}

/// Sweep horodaté « maintenant » (wrapper de boucle — les tests appellent
/// [`sweep_retention`] directement avec une date contrôlée).
async fn run_sweep(state: &Arc<AppState>) {
    let purged = sweep_retention(state, Utc::now().date_naive()).await;
    if purged > 0 {
        info!("🧹 Sweep rétention : {purged} document(s) purgé(s)");
    }
}

/// UN cycle de la boucle : claim d'UN job + traitement complet (succès,
/// skip, retry ou erreur). `pub` : run « manuel de la boucle » des tests
/// (test_worker, test_search). Retourne true si un job a été traité.
pub async fn run_once(state: &Arc<AppState>) -> bool {
    let Some((id, document_id, job_type, attempts)) = claim_job(&state.pool).await else {
        return false;
    };
    process_job(state, &id, &document_id, &job_type, attempts).await;
    true
}

/// Claim EXCLUSIF d'UN job pending — SQL canonique du plan :
/// `FOR UPDATE SKIP LOCKED` (deux workers concurrents ne prennent JAMAIS le
/// même job), ordre `created_at` (le plus ancien d'abord), backoff
/// `attempts * 10 s` (un job re-queué n'est pas re-claimable immédiatement).
/// `pub` : harness test_worker (production : spawn seul). Retourne
/// `(id, document_id, job_type, attempts)` — `attempts` est la valeur AU
/// MOMENT du claim (incrémenté par le traitement des échecs, pas le claim).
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

/// Dispatch par type — T6 ne connaît qu'`extract` (contrainte CHECK en
/// base, branche défensive pour tout type futur).
async fn process_job(
    state: &Arc<AppState>,
    job_id: &str,
    document_id: &str,
    job_type: &str,
    attempts: i32,
) {
    match job_type {
        "extract" => process_extract(state, job_id, document_id, attempts).await,
        "sync" => process_sync(state, job_id, document_id, attempts).await,
        other => {
            warn!("⚠️ Job {job_id} : type inconnu « {other} » — abandonné");
            let _ = complete_job(&state.pool, job_id).await;
        }
    }
}

/// Job `extract` : résout le fichier (`UPLOADS_DIR` + `stored_path` —
/// JAMAIS reconstruit autrement), extraction embarquée, écriture de
/// `text_content` + `search_status`. Erreur → [`fail_job`] (retry puis
/// échec définitif). `Ok` mais document disparu entre-temps (purge
/// concurrente) → job terminé sans état de recherche.
async fn process_extract(state: &Arc<AppState>, job_id: &str, document_id: &str, attempts: i32) {
    let row = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT stored_path, mime_type FROM documents WHERE id = $1",
    )
    .bind(document_id)
    .fetch_optional(&state.pool)
    .await;
    let (stored_path, mime_type) = match row {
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
            )
            .await;
            return;
        }
    };

    let full = StdPath::new(&state.cfg.uploads_dir).join(&stored_path);
    let mime = mime_type.as_deref().unwrap_or("application/octet-stream");
    match extract_text(&full, mime, &state.cfg).await {
        Ok(ExtractOutcome::Text(text)) => {
            let indexed = sqlx::query(
                "UPDATE documents SET text_content = $2, search_status='indexed' WHERE id = $1",
            )
            .bind(document_id)
            .bind(&text)
            .execute(&state.pool)
            .await;
            if let Err(err) = indexed {
                fail_job(
                    &state.pool,
                    job_id,
                    document_id,
                    attempts,
                    &format!("écriture text_content : {err}"),
                )
                .await;
                return;
            }
            let _ = complete_job(&state.pool, job_id).await;
            // Enqueue du sync Meilisearch (Task 7, ruling 1 : l'INSERT est
            // ajouté EN FIN d'extraction réussie, indexed comme skipped) —
            // le texte est déjà en base (source de vérité) : une panne
            // Meili ne fait que retarder le push (retry/backoff du sync).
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
            info!(
                "📄 Document {document_id} indexé ({} octets de texte extrait)",
                text.len()
            );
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
            info!("📄 Document {document_id} ignoré (mime non extractible) — sync planifié");
        }
        Err(err) => fail_job(&state.pool, job_id, document_id, attempts, &err).await,
    }
}

/// Job `sync` (Task 7) : push du document vers Meilisearch — UNE ligne SQL
/// = un doc ([`meili_doc_json`], texte tronqué `ged_text_max_bytes`).
/// Retry/backoff identiques à `extract` (3 tentatives) mais SANS toucher
/// `search_status` : le texte extrait reste la vérité même si Meili est
/// en panne (rebuild admin pour rattraper). Document supprimé/purgé
/// entre-temps → job terminé (le DELETE handler et la purge ont déjà
/// retiré l'index).
async fn process_sync(state: &Arc<AppState>, job_id: &str, document_id: &str, attempts: i32) {
    let row = sqlx::query_as::<_, DocumentRow>(&format!(
        "{SELECT_DOCUMENT} WHERE d.id = $1 AND d.deleted_at IS NULL"
    ))
    .bind(document_id)
    .fetch_optional(&state.pool)
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => {
            warn!(
                "⚠️ Job {job_id} : document {document_id} supprimé — sync annulé (index à jour)"
            );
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
            )
            .await;
            return;
        }
    };

    let text: Option<String> =
        sqlx::query_as::<_, (Option<String>,)>("SELECT text_content FROM documents WHERE id = $1")
            .bind(document_id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten()
            .and_then(|(text,)| text);
    let truncated =
        text.map(|text| truncate_text(&text, state.cfg.ged_text_max_bytes).to_string());
    let doc = meili_doc_json(&row, truncated.as_deref());

    let client = MeiliClient::from_cfg(&state.cfg);
    match client.push(std::slice::from_ref(&doc)).await {
        Ok(()) => {
            let _ = complete_job(&state.pool, job_id).await;
            info!("🔎 Document {document_id} poussé vers Meilisearch");
        }
        Err(err) => fail_job(&state.pool, job_id, document_id, attempts, &err).await,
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
/// `last_error` + document `search_status='failed'`. Jamais de panic :
/// une DB injoignable est loggée, la boucle continue.
async fn fail_job(pool: &sqlx::PgPool, job_id: &str, document_id: &str, attempts: i32, err: &str) {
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
        if let Err(db_err) =
            sqlx::query("UPDATE documents SET search_status='failed' WHERE id = $1")
                .bind(document_id)
                .execute(pool)
                .await
        {
            error!("❌ Document {document_id} : search_status='failed' impossible : {db_err}");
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

/// Purge RGPD (Task 6, spec v2 §6, ruling 2) : tout document
/// `retention_until < today` — ACTIF ou soft-deleted — est purgé :
/// 1. INSERT purge_log AVANT toute suppression (traçabilité : la ligne
///    documents disparaît, le journal reste ; INSERT en échec → document
///    CONSERVÉ, jamais de purge sans trace) ;
/// 2. suppression du FICHIER ([`storage::delete_document`], idempotent) ;
/// 3. suppression de la LIGNE (jobs liés par CASCADE).
/// Stateless — aucune table d'état : appelé au boot puis toutes les 24 h
/// par la boucle. Retourne le nombre de documents purgés.
pub async fn sweep_retention(state: &Arc<AppState>, today: NaiveDate) -> usize {
    let rows = sqlx::query_as::<_, (String, String, String, String, Option<String>, Option<String>, Option<NaiveDate>)>(
        "SELECT id, stored_path, titre, filename, person_id, sha256, retention_until \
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
    let meili = MeiliClient::from_cfg(&state.cfg);
    for (id, stored_path, titre, filename, person_id, sha256, retention_until) in rows {
        // 1. purge_log AVANT (colonne document_id encore valide).
        let logged = sqlx::query(
            "INSERT INTO purge_log (id, document_id, titre, filename, person_id, sha256, \
             retention_until, details) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(&id)
        .bind(&titre)
        .bind(&filename)
        .bind(&person_id)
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
    purged
}
