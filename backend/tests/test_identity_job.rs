// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests du job `identity` (design 2026-12-02-ged-identites-locales, Task 2)
//! — rattachement IA hybride, scan local exact du `text_content` :
//! - match exact NORMALISÉ (casse/accents ignorés, word-boundary, ordre
//!   « prénom nom » ET « nom prénom ») → auto-rattachement silencieux :
//!   UPDATE documents.ext_* (ext_source='local') + event `identity_auto` +
//!   job `sync` Meili ;
//! - homonymes (≥ 2 fiches distinctes) → JAMAIS d'UPDATE : suggestion
//!   `ai_suggestions` kind `identity` `{matches: [...]}` ;
//! - document déjà rattaché (ext_id posé) → job sauté (jamais d'écrasement
//!   d'un choix humain) ;
//! - `document_types.applies_to` filtre les candidats (pas d'auto
//!   cross-kind) ;
//! - knob `GED_IDENTITY_MATCH` : défaut actif — enfilé à l'ingestion MÊME
//!   sans IA (GED_AI_ENABLED=0, la détection locale ne dépend pas de
//!   doc-ia) ; `=0` → plus aucun job identity enfilé.
//!
//! Mirroir `test_worker` : PostgreSQL réel jetable, skip gracieux sans DB,
//! extraction réelle pdftotext (skip si absent de l'hôte — rejeu
//! in-container via verify-feature).

mod common;

use std::path::Path;
use std::sync::Arc;

use common::{
    app_router_with_ged, apply_app_migrations, fresh_pool, grant_domains, has_bin, minimal_pdf,
    mount_meili, request, serve, setup_test_db, state_with_jwks, teardown_db, test_config,
    token_for,
};
use ged_am::identity::{run_identity_job, IdentityOutcome};
use ged_am::settings::GedSettings;
use ged_am::worker::run_once;
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// id du type seedé `contrat` (both) — migration 001.
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";
/// id du type seedé `bulletin_salaire` (applies_to salarie) — migration 006.
const SEED_BULLETIN: &str = "20765de9-8f07-4dc3-b91e-90a311edf334";

/// Contexte : state (pool) + settings (`ged`) + DB jetable + Meili simulé.
/// `overrides` : paires GED_* injectées dans les settings (knob…).
async fn mount(overrides: &[(&str, &str)]) -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = docia_server().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let mut cfg = test_config(&server);
    for (key, value) in overrides {
        cfg.insert(key.to_string(), value.to_string());
    }
    let ged = Arc::new(GedSettings::from_map(&cfg));
    let state = state_with_jwks(&server, pool, &key, cfg).await;
    let router = app_router_with_ged(state.clone(), ged.clone());
    Some(Ctx {
        state,
        router,
        manager: token_for(&key, "chef", "manager"),
        ged,
        ai: None,
        db_name: db.name,
    })
}

/// Montage AVEC doc-ia découvert (Task 3, miroir `test_docia_client.rs`) :
/// hub wiremock (JWKS + Meili simulé + discovery M2M doc-ia → `ai`) + DB
/// jetable. Les réponses doc-ia (POST 202 / GET done) sont posées par
/// chaque test via `ctx.ai` (le Ctx POSSÈDE le faux doc-ia — MockServer
/// n'est pas Clone).
async fn mount_with_docia(overrides: &[(&str, &str)], ai: MockServer) -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = docia_server().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let mut cfg = test_config(&server);
    for (key, value) in overrides {
        cfg.insert(key.to_string(), value.to_string());
    }
    let ged = Arc::new(GedSettings::from_map(&cfg));
    common::mount_hub_m2m_service(&server, "doc-ia", "Doc IA", &ai.uri()).await;
    let state = state_with_jwks(&server, pool, &key, cfg).await;
    let router = app_router_with_ged(state.clone(), ged.clone());
    Some(Ctx {
        state,
        router,
        manager: token_for(&key, "chef", "manager"),
        ged,
        ai: Some(ai),
        db_name: db.name,
    })
}

/// Meili simulé (health/index/settings) — le mount_meili du harness attend
/// un MockServer ; petit wrapper nommé pour la lisibilité (renommé
/// `docia_server` — follow-ups reviews 02/12 : le serveur simulé sert de
/// Hub/M2M+Meili, le faux doc-ia est un MockServer DÉDIÉ par test).
async fn docia_server() -> wiremock::MockServer {
    let server = wiremock::MockServer::start().await;
    mount_meili(&server).await;
    server
}

struct Ctx {
    state: Arc<AppState>,
    /// Router complet de l'app (mêmes settings que `state`) — pins
    /// endpoint (reindex).
    router: axum::Router,
    /// Token manager (`chef`) du router.
    manager: String,
    ged: Arc<GedSettings>,
    /// Faux doc-ia quand DÉCOUVERT par le Hub (Task 3) — assertions
    /// d'appels HTTP (jamais appelé si GED_AI_ENABLED=0).
    ai: Option<MockServer>,
    db_name: String,
}

impl Ctx {
    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// Seed d'une fiche locale à id FIXE (l'id devient l'ext_id attendu).
async fn seed_person(ctx: &Ctx, id: &str, kind: &str, nom: &str, prenom: &str) {
    sqlx::query("INSERT INTO persons (id, kind, nom, prenom) VALUES ($1, $2, $3, $4)")
        .bind(id)
        .bind(kind)
        .bind(nom)
        .bind(prenom)
        .execute(&ctx.state.pool)
        .await
        .expect("seed persons");
}

/// INSERT direct d'un document + texte extrait déjà en base (état post-`extract`
/// posé manuellement — run_identity_job lit `text_content`, jamais le fichier).
async fn insert_doc_with_text(ctx: &Ctx, type_id: Option<&str>, text: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, text_content, search_status) \
         VALUES ($1, $2, 'Document test', 'test.pdf', $3, 'application/pdf', 10, $4, \
         'tester', $5, 'indexed')",
    )
    .bind(&id)
    .bind(type_id)
    .bind(format!("bulk/{id}.pdf"))
    .bind("0".repeat(64))
    .bind(text)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT document avec texte");
    id
}

/// INSERT d'un document DÉJÀ rattaché (ext_* complets, CHECK 003).
async fn insert_attached_doc(ctx: &Ctx, text: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, text_content, search_status, \
         ext_source, ext_kind, ext_id, ext_nom, ext_prenom) \
         VALUES ($1, $2, 'Déjà rattaché', 'test.pdf', $3, 'application/pdf', 10, $4, \
         'tester', $5, 'indexed', 'local', 'client', 'zz', 'AUTRE', 'Nom')",
    )
    .bind(&id)
    .bind(SEED_CONTRAT)
    .bind(format!("bulk/{id}.pdf"))
    .bind("0".repeat(64))
    .bind(text)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT document rattaché");
    id
}

async fn ext_of(
    ctx: &Ctx,
    doc_id: &str,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    sqlx::query_as(
        "SELECT ext_source, ext_kind, ext_id, ext_nom, ext_prenom \
         FROM documents WHERE id = $1",
    )
    .bind(doc_id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("lecture ext_*")
}

/// Nombre de lignes ai_events d'un document (tous events).
async fn events_count(ctx: &Ctx, doc_id: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM ai_events WHERE document_id = $1")
        .bind(doc_id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("count ai_events")
}

/// Nombre de jobs `identity` d'un document.
async fn identity_jobs(ctx: &Ctx, doc_id: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'identity'")
        .bind(doc_id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("count jobs identity")
}

/// Suggestion identity d'un document (result JSON), si posée.
async fn identity_suggestion(ctx: &Ctx, doc_id: &str) -> Option<Value> {
    sqlx::query_scalar::<_, Value>(
        "SELECT result FROM ai_suggestions WHERE document_id = $1 AND kind = 'identity'",
    )
    .bind(doc_id)
    .fetch_optional(&ctx.state.pool)
    .await
    .expect("lecture ai_suggestions")
}

// ---------------------------------------------------------------------------
// Match exact normalisé → auto-rattachement (event + sync Meili)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn exact_match_auto_attaches_despite_case_and_accents() {
    let Some(ctx) = mount(&[]).await else { return };
    // Fiche « Dupont Marie » : le texte porte la casse inverse, un accent
    // parasite (DÚPONT) et les DEUX ordres (« nom prénom » + « prénom nom »).
    seed_person(&ctx, "p1", "client", "Dupont", "Marie").await;
    let doc = insert_doc_with_text(
        &ctx,
        Some(SEED_CONTRAT),
        "Contrat remis à dupont MARIE le 12 mai, contresigné par MARIE DUPONT \
         (DÚPONT sur la pièce d'identité).",
    )
    .await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert!(
        matches!(outcome, IdentityOutcome::AutoAttached { ref person_id } if person_id == "p1"),
        "match exact unique → AutoAttached(p1) : {outcome:?}"
    );

    // ext_* posés : source locale + snapshot de la fiche (jamais le texte).
    let (ext_source, ext_kind, ext_id, ext_nom, ext_prenom) = ext_of(&ctx, &doc).await;
    assert_eq!(
        ext_source.as_deref(),
        Some("local"),
        "ext_source épinglé local"
    );
    assert_eq!(ext_kind.as_deref(), Some("client"));
    assert_eq!(ext_id.as_deref(), Some("p1"));
    assert_eq!(
        (ext_nom.as_deref(), ext_prenom.as_deref()),
        (Some("Dupont"), Some("Marie")),
        "snapshot nom/prénom de la fiche"
    );

    // Traçabilité : event identity_auto (CHECK élargie 017) + job sync Meili.
    assert_eq!(
        events_count(&ctx, &doc).await,
        1,
        "event identity_auto tracé"
    );
    let (event,): (String,) = sqlx::query_as("SELECT event FROM ai_events WHERE document_id = $1")
        .bind(&doc)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("lecture ai_events");
    assert_eq!(event, "identity_auto");
    let (sync_jobs,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'")
            .bind(&doc)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("count jobs sync");
    assert!(sync_jobs >= 1, "≥ 1 job sync Meili : {sync_jobs}");

    // Aucune suggestion (auto ≠ suggestion).
    assert!(
        identity_suggestion(&ctx, &doc).await.is_none(),
        "pas de suggestion identity pour un auto-rattachement"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Accents : tolérance RÉELLE (NFKD + filtrage des combining marks) — wave
// finale. Le bug historique : après NFKD, TOUT non-alnum-ASCII (donc les
// combining marks U+0301…) devenait un espace → « Émilie » se scindait en
// tokens e/le/ve et ne matchait jamais « emilie ».
// ---------------------------------------------------------------------------

/// Fiche accentuée vs texte OCR sans accents : « Émilie Martin » (fiche) doit
/// rattraper « emilie martin » (texte).
#[tokio::test]
async fn accented_person_matches_unaccented_text() {
    let Some(ctx) = mount(&[]).await else { return };
    seed_person(&ctx, "p1", "client", "Martin", "Émilie").await;
    let doc = insert_doc_with_text(
        &ctx,
        Some(SEED_CONTRAT),
        "contrat remis a emilie martin le 3 juin",
    )
    .await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert!(
        matches!(outcome, IdentityOutcome::AutoAttached { ref person_id } if person_id == "p1"),
        "fiche accentuée vs texte sans accents → AutoAttached(p1) : {outcome:?}"
    );
    let (ext_source, _, ext_id, ext_nom, ext_prenom) = ext_of(&ctx, &doc).await;
    assert_eq!(ext_source.as_deref(), Some("local"));
    assert_eq!(ext_id.as_deref(), Some("p1"));
    assert_eq!(
        (ext_nom.as_deref(), ext_prenom.as_deref()),
        (Some("Martin"), Some("Émilie")),
        "snapshot de la fiche (accents d'origine conservés)"
    );

    ctx.teardown().await;
}

/// Inverse : fiche sans accents vs texte accentué (miroir du scan OCR).
#[tokio::test]
async fn unaccented_person_matches_accented_text() {
    let Some(ctx) = mount(&[]).await else { return };
    seed_person(&ctx, "p1", "client", "Martin", "Emilie").await;
    let doc = insert_doc_with_text(&ctx, Some(SEED_CONTRAT), "Rapport pour ÉMILIE MARTIN").await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert!(
        matches!(outcome, IdentityOutcome::AutoAttached { ref person_id } if person_id == "p1"),
        "fiche sans accents vs texte accentué → AutoAttached(p1) : {outcome:?}"
    );

    ctx.teardown().await;
}

/// Non-régression : les espaces restent des séparateurs de tokens — une fois
/// les combining marks filtrés, « D ú pont » donne les tokens d/u/pont et ne
/// doit JAMAIS matcher « Dupont » (interdit de compacter les séparateurs).
#[tokio::test]
async fn spaced_out_name_never_matches() {
    let Some(ctx) = mount(&[]).await else { return };
    seed_person(&ctx, "p1", "client", "Dupont", "Marie").await;
    let doc = insert_doc_with_text(
        &ctx,
        Some(SEED_CONTRAT),
        "Mention D ú pont dans la marge, sans identité complète.",
    )
    .await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert_eq!(
        outcome,
        IdentityOutcome::Nothing,
        "espaces = séparateurs : pas de faux positif : {outcome:?}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Homonymes → suggestion {matches}, JAMAIS d'UPDATE (Review Focus 3)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn homonyms_never_auto_attach() {
    let Some(ctx) = mount(&[]).await else { return };
    seed_person(&ctx, "h1", "client", "Dupont", "Marie").await;
    seed_person(&ctx, "h2", "client", "Dupont", "Marie").await;
    let doc = insert_doc_with_text(
        &ctx,
        Some(SEED_CONTRAT),
        "Contrat signé par marie dupont le 3 juin.",
    )
    .await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert_eq!(
        outcome,
        IdentityOutcome::Suggested,
        "≥ 2 personnes distinctes → Suggested : {outcome:?}"
    );

    // documents.ext_id RESTE NULL (jamais d'auto en cas d'homonymes).
    let (ext_source, _, ext_id, _, _) = ext_of(&ctx, &doc).await;
    assert!(ext_source.is_none() && ext_id.is_none(), "ext_* intacts");

    // Suggestion kind identity avec 2 matches (id/kind/nom/prenom/dossierRef).
    let result = identity_suggestion(&ctx, &doc)
        .await
        .expect("suggestion posée");
    let matches = result["matches"].as_array().expect("matches array");
    assert_eq!(matches.len(), 2, "2 homonymes : {result}");
    for (m, expected_id) in matches.iter().zip(["h1", "h2"]) {
        assert_eq!(m["id"], json!(expected_id));
        for key in ["id", "kind", "nom", "prenom", "dossierRef"] {
            assert!(m.get(key).is_some(), "clé match '{key}' : {m}");
        }
    }
    assert_eq!(matches[0]["nom"], json!("Dupont"));
    assert_eq!(matches[0]["kind"], json!("client"));

    // Pas d'event (aucun rattachement), pas de job sync.
    assert_eq!(
        events_count(&ctx, &doc).await,
        0,
        "aucun event : rien rattaché"
    );
    let (sync_jobs,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'")
            .bind(&doc)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("count jobs sync");
    assert_eq!(sync_jobs, 0, "aucun sync : rien à réindexer");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Document déjà rattaché → Skipped (Review Focus 2 : jamais d'écrasement)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn identity_job_skips_document_already_attached() {
    let Some(ctx) = mount(&[]).await else { return };
    seed_person(&ctx, "p1", "client", "Dupont", "Marie").await;
    let doc = insert_attached_doc(&ctx, "Contrat de dupont marie, déjà rattaché.").await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert_eq!(outcome, IdentityOutcome::Skipped, "{outcome:?}");

    // RIEN modifié : ext_* intacts, ni event, ni suggestion, ni job.
    let (ext_source, _, ext_id, ext_nom, _) = ext_of(&ctx, &doc).await;
    assert_eq!(ext_id.as_deref(), Some("zz"), "ext_id intact");
    assert_eq!(ext_nom.as_deref(), Some("AUTRE"), "snapshot intact");
    assert_eq!(ext_source.as_deref(), Some("local"));
    assert_eq!(events_count(&ctx, &doc).await, 0);
    assert!(identity_suggestion(&ctx, &doc).await.is_none());
    let (sync_jobs,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'")
            .bind(&doc)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("count jobs sync");
    assert_eq!(sync_jobs, 0);

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// applies_to filtre les candidats (pas d'auto cross-kind)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn applies_to_filters_candidates() {
    let Some(ctx) = mount(&[]).await else { return };
    // Seule personne matchante = CLIENTE ; le type du document est réservé
    // aux SALARIÉS (bulletin_salaire, applies_to='salarie').
    seed_person(&ctx, "c1", "client", "Dupont", "Marie").await;
    let doc = insert_doc_with_text(
        &ctx,
        Some(SEED_BULLETIN),
        "Bulletin de dupont marie — salaire mars 2026.",
    )
    .await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert_eq!(
        outcome,
        IdentityOutcome::Nothing,
        "pas d'auto cross-kind : {outcome:?}"
    );

    // Ni rattachement, ni suggestion : le texte ne désigne aucun candidat
    // du bon kind (le candidat doc-ia arrive au Task 3).
    let (_, _, ext_id, _, _) = ext_of(&ctx, &doc).await;
    assert!(ext_id.is_none(), "ext_id NULL");
    assert!(identity_suggestion(&ctx, &doc).await.is_none());
    assert_eq!(events_count(&ctx, &doc).await, 0);

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Knob actif (défaut) : job enfilé à l'ingestion MÊME sans doc-ia
// ---------------------------------------------------------------------------

/// Dépose un PDF minimal textuel (fichier écrit sous UPLOADS_DIR) + job
/// extract en file — miroir `insert_job`/`insert_document` de test_worker.
async fn seed_text_document_for_extract(ctx: &Ctx, text: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let rel = format!("identity/{id}.pdf");
    let full = Path::new(&ctx.state.cfg.uploads_dir).join(&rel);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).expect("mkdir uploads");
    }
    std::fs::write(&full, minimal_pdf(text)).expect("écriture PDF minimal");
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, search_status) \
         VALUES ($1, $2, 'Ingestion', 'ingest.pdf', $3, 'application/pdf', 10, $4, \
         'tester', 'pending')",
    )
    .bind(&id)
    .bind(SEED_CONTRAT)
    .bind(&rel)
    .bind("0".repeat(64))
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT document pending");
    sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'extract')")
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(&id)
        .execute(&ctx.state.pool)
        .await
        .expect("INSERT job extract");
    id
}

#[tokio::test]
async fn identity_enqueued_while_ai_disabled() {
    if !has_bin("pdftotext") {
        eprintln!("⏭️ SKIP : pdftotext absent de l'hôte (rejeu in-container)");
        return;
    }
    let Some(ctx) = mount(&[]).await else { return };
    // GED_AI_ENABLED n'est PAS posé → défaut OFF (settings) ; le knob
    // GED_IDENTITY_MATCH non posé → défaut ON (design : indépendants).
    assert!(!ctx.ged.ged_ai_enabled, "prérequis : IA OFF par défaut");
    assert!(ctx.ged.ged_identity_match, "prérequis : knob ON par défaut");

    let doc = seed_text_document_for_extract(&ctx, "Contrat remis a DUPONT MARIE le 3 juin.").await;

    // Un tour de worker : le job extract tourne, écrit text_content et
    // ENQUEUE le job identity (malgré l'IA désactivée).
    assert!(run_once(&ctx.state, &ctx.ged).await, "job extract traité");

    assert_eq!(
        identity_jobs(&ctx, &doc).await,
        1,
        "job identity enfilé SANS doc-ia (GED_AI_ENABLED=0)"
    );
    // Le job identity ne s'est PAS encore exécuté (mono-job par tour) :
    // ext_id reste NULL, c'est le prochain tour qui le rattachera.
    let (_, _, ext_id, _, _) = ext_of(&ctx, &doc).await;
    assert!(ext_id.is_none(), "identity pas encore traité : ext_id NULL");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Knob GED_IDENTITY_MATCH=0 → plus aucun job identity enfilé ; appel direct
// no-op safe
// ---------------------------------------------------------------------------

#[tokio::test]
async fn knob_off_disables_job() {
    if !has_bin("pdftotext") {
        eprintln!("⏭️ SKIP : pdftotext absent de l'hôte (rejeu in-container)");
        return;
    }
    let Some(ctx) = mount(&[("GED_IDENTITY_MATCH", "0")]).await else {
        return;
    };
    assert!(!ctx.ged.ged_identity_match, "prérequis : knob OFF");

    seed_person(&ctx, "p1", "client", "Dupont", "Marie").await;
    let doc = seed_text_document_for_extract(&ctx, "Contrat remis a DUPONT MARIE le 3 juin.").await;
    assert!(run_once(&ctx.state, &ctx.ged).await, "job extract traité");

    // AUCUN job identity enfilé à l'ingestion (knob OFF).
    assert_eq!(
        identity_jobs(&ctx, &doc).await,
        0,
        "knob OFF : pas de job identity à l'upload"
    );

    // run_identity_job appelé directement sur un document SANS texte →
    // follow-ups reviews v0.24 : le scan local est impossible (pas de NER)
    // MAIS le candidat doc-ia est TENTÉ — ici court-circuité PAR LE GATE
    // GED_AI_ENABLED (défaut OFF) → Nothing contractuel, zéro appel HTTP.
    // Rien modifié : ni ext_*, ni event, ni suggestion, ni job sync.
    let bare = insert_doc_with_text(&ctx, Some(SEED_CONTRAT), "").await;
    sqlx::query("UPDATE documents SET text_content = NULL WHERE id = $1")
        .bind(&bare)
        .execute(&ctx.state.pool)
        .await
        .expect("text NULL");
    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &bare).await;
    assert_eq!(
        outcome,
        IdentityOutcome::Nothing,
        "sans texte : gate IA OFF → Nothing (pas de scan, pas de candidat) : {outcome:?}"
    );
    let (ext_source, _, ext_id, _, _) = ext_of(&ctx, &bare).await;
    assert!(ext_source.is_none() && ext_id.is_none(), "rien modifié");
    assert_eq!(events_count(&ctx, &bare).await, 0);
    assert!(identity_suggestion(&ctx, &bare).await.is_none());
    let (jobs_bare,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE document_id = $1")
        .bind(&bare)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("count jobs");
    assert_eq!(jobs_bare, 0, "aucun job enfilé par le no-op");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 3 — candidat doc-ia : suggestion de création confirmée 1 clic
// (design §5.3 étape 3 — 0 match local → appel doc-ia best-effort,
// GED_AI_ENABLED gate, garde-fous + re-scan local avant suggestion)
// ---------------------------------------------------------------------------

/// INSERT d'un document + texte extrait posé + FICHIER RÉEL sous
/// UPLOADS_DIR (doc-ia reçoit le fichier et fait SA propre extraction —
/// miroir `seed_text_document_for_extract` : sans fichier sur le volume,
/// la branche candidat n'aurait rien à envoyer).
async fn insert_doc_for_doc_ia(ctx: &Ctx, type_id: Option<&str>, text: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let rel = format!("identity/{id}.pdf");
    let full = Path::new(&ctx.state.cfg.uploads_dir).join(&rel);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).expect("mkdir uploads");
    }
    std::fs::write(&full, minimal_pdf(text)).expect("écriture PDF minimal");
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, text_content, search_status) \
         VALUES ($1, $2, 'Document doc-ia', 'test.pdf', $3, 'application/pdf', 10, $4, \
         'tester', $5, 'indexed')",
    )
    .bind(&id)
    .bind(type_id)
    .bind(&rel)
    .bind("0".repeat(64))
    .bind(text)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT document avec fichier");
    id
}

/// Montes doc-ia : POST → 202 id `a1`, GET a1 → `done` avec les champs
/// nom/prenom demandés (shape `fields.{name}.value` — miroir extract_meta).
async fn mount_docia_done(ai: &MockServer, nom: &str, prenom: &str) {
    Mock::given(method("POST"))
        .and(path("/api/v1/analyses"))
        .respond_with(
            ResponseTemplate::new(202).set_body_json(json!({"id": "a1", "status": "pending"})),
        )
        .mount(ai)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/analyses/a1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "a1",
            "status": "done",
            "result": {
                "text": "<extraction fictive>",
                "fields": {
                    "nom": {"value": nom, "confidence": 0.9},
                    "prenom": {"value": prenom, "confidence": 0.85},
                },
                "warnings": []
            },
            "error": null,
        })))
        .mount(ai)
        .await;
}

#[tokio::test]
async fn candidate_doc_ia_creates_suggestion() {
    let ai = MockServer::start().await;
    let Some(ctx) = mount_with_docia(
        &[("GED_AI_ENABLED", "1"), ("GED_AI_TIMEOUT_MS", "5000")],
        ai,
    )
    .await
    else {
        return;
    };
    mount_docia_done(
        ctx.ai.as_ref().expect("doc-ia mocké"),
        "  Lefevre  ",
        "Julien",
    )
    .await;
    // Une fiche LOCALE qui ne matche pas le texte : le scan du Task 2 reste
    // muet → c'est bien la branche candidat qui répond.
    seed_person(&ctx, "p1", "client", "Martin", "Claire").await;
    let doc = insert_doc_for_doc_ia(
        &ctx,
        Some(SEED_CONTRAT),
        "Rapport de visite, dossier 2026-042, aucun nom connu.",
    )
    .await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    // Suggestion {candidate} posée — valeurs TRIMÉES, identités seules (RGPD :
    // jamais de contenu du document dans ai_suggestions).
    assert_eq!(
        outcome,
        IdentityOutcome::Suggested,
        "candidat plausible → Suggested : {outcome:?}"
    );
    let result = identity_suggestion(&ctx, &doc)
        .await
        .expect("suggestion candidate posée");
    assert_eq!(result["candidate"]["nom"], json!("Lefevre"), "{result}");
    assert_eq!(result["candidate"]["prenom"], json!("Julien"), "{result}");
    let keys: Vec<String> = result["candidate"]
        .as_object()
        .expect("candidate objet")
        .keys()
        .cloned()
        .collect();
    assert_eq!(keys, vec!["nom", "prenom"], "identités seules : {result}");

    // Aucun UPDATE documents : la création reste confirmée par l'humain.
    let (ext_source, _, ext_id, _, _) = ext_of(&ctx, &doc).await;
    assert!(
        ext_source.is_none() && ext_id.is_none(),
        "pas d'auto-rattachement sur un candidat"
    );
    // Ni event, ni job sync (rien rattaché).
    assert_eq!(events_count(&ctx, &doc).await, 0, "aucun event");
    let (sync_jobs,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'")
            .bind(&doc)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("count jobs sync");
    assert_eq!(sync_jobs, 0, "aucun sync : rien à réindexer");

    // Contrat du profil envoyé à doc-ia : champs nom/prenom avec les
    // descriptions épinglées + fichier du document (miroir extract_meta).
    let requetes = ctx
        .ai
        .as_ref()
        .expect("doc-ia mocké")
        .received_requests()
        .await
        .expect("requêtes doc-ia");
    let post = requetes
        .iter()
        .find(|r| r.method.as_str() == "POST" && r.url.path() == "/api/v1/analyses")
        .expect("POST analyse doc-ia");
    let corps = String::from_utf8_lossy(&post.body).to_string();
    assert!(
        corps.contains("Nom de famille figurant dans le document"),
        "profil : description du champ nom : {corps}"
    );
    assert!(
        corps.contains("Prénom figurant dans le document"),
        "profil : description du champ prenom : {corps}"
    );
    assert!(
        corps.contains("test.pdf"),
        "part file : le document est envoyé"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn candidate_who_actually_matches_local_person_attaches_instead() {
    let ai = MockServer::start().await;
    let Some(ctx) = mount_with_docia(
        &[("GED_AI_ENABLED", "1"), ("GED_AI_TIMEOUT_MS", "5000")],
        ai,
    )
    .await
    else {
        return;
    };
    // doc-ia « voit » Dupont Marie ; le TEXTE, lui, ne contient pas la
    // séquence (le scan exact du Task 2 est muet — c'est le cas visé :
    // candidat qui est en fait une fiche connue).
    mount_docia_done(ctx.ai.as_ref().expect("doc-ia mocké"), "Dupont", "Marie").await;
    seed_person(&ctx, "p1", "client", "Dupont", "Marie").await;
    let doc = insert_doc_for_doc_ia(
        &ctx,
        Some(SEED_CONTRAT),
        "Contrat de location saisonnière, référence D-2026-042, signé le 3 juin.",
    )
    .await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    // Re-scan local du candidat → fiche connue EXACTE → comportement du
    // cas 1 : auto-rattachement, JAMAIS de {candidate} pour un connu.
    assert!(
        matches!(outcome, IdentityOutcome::AutoAttached { ref person_id } if person_id == "p1"),
        "candidat = fiche connue unique → AutoAttached : {outcome:?}"
    );
    let (ext_source, ext_kind, ext_id, ext_nom, ext_prenom) = ext_of(&ctx, &doc).await;
    assert_eq!(ext_source.as_deref(), Some("local"));
    assert_eq!(ext_kind.as_deref(), Some("client"));
    assert_eq!(ext_id.as_deref(), Some("p1"));
    assert_eq!(
        (ext_nom.as_deref(), ext_prenom.as_deref()),
        (Some("Dupont"), Some("Marie")),
        "snapshot de la fiche"
    );
    assert_eq!(events_count(&ctx, &doc).await, 1, "event identity_auto");
    assert!(
        identity_suggestion(&ctx, &doc).await.is_none(),
        "aucune suggestion {{candidate}} pour une personne connue"
    );

    ctx.teardown().await;
}

/// Le re-scan du candidat respecte AUSSI le cas 2 : deux homonymes exactes
/// → suggestion {matches} (l'humain choisit), jamais d'auto-rattachement
/// ni de {candidate}.
#[tokio::test]
async fn candidate_matching_homonyms_suggests_matches() {
    let ai = MockServer::start().await;
    let Some(ctx) = mount_with_docia(
        &[("GED_AI_ENABLED", "1"), ("GED_AI_TIMEOUT_MS", "5000")],
        ai,
    )
    .await
    else {
        return;
    };
    mount_docia_done(ctx.ai.as_ref().expect("doc-ia mocké"), "Dupont", "Marie").await;
    seed_person(&ctx, "h1", "client", "Dupont", "Marie").await;
    seed_person(&ctx, "h2", "client", "Dupont", "Marie").await;
    let doc = insert_doc_for_doc_ia(
        &ctx,
        Some(SEED_CONTRAT),
        "Attestation de prise en charge, dossier 2026-77.",
    )
    .await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert_eq!(outcome, IdentityOutcome::Suggested, "{outcome:?}");
    let (ext_source, _, ext_id, _, _) = ext_of(&ctx, &doc).await;
    assert!(ext_source.is_none() && ext_id.is_none(), "jamais d'auto");
    let result = identity_suggestion(&ctx, &doc)
        .await
        .expect("suggestion posée");
    let matches = result["matches"]
        .as_array()
        .expect("matches (pas candidate)");
    assert_eq!(matches.len(), 2, "2 homonymes via re-scan : {result}");
    assert!(result.get("candidate").is_none(), "{result}");

    ctx.teardown().await;
}

#[tokio::test]
async fn doc_ia_unreachable_means_nothing() {
    // GED_AI_ENABLED actif mais doc-ia ABSENT de la découverte M2M (mount
    // sans discovery) : best-effort total → Nothing, pas de suggestion,
    // JAMAIS d'erreur.
    let Some(ctx) = mount(&[("GED_AI_ENABLED", "1"), ("GED_AI_TIMEOUT_MS", "2000")]).await else {
        return;
    };
    seed_person(&ctx, "p1", "client", "Martin", "Claire").await;
    let doc = insert_doc_for_doc_ia(
        &ctx,
        Some(SEED_CONTRAT),
        "Rapport de visite, dossier 2026-042.",
    )
    .await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert_eq!(outcome, IdentityOutcome::Nothing, "{outcome:?}");
    assert!(identity_suggestion(&ctx, &doc).await.is_none());
    let (ext_source, _, ext_id, _, _) = ext_of(&ctx, &doc).await;
    assert!(ext_source.is_none() && ext_id.is_none(), "rien modifié");
    assert_eq!(events_count(&ctx, &doc).await, 0);

    ctx.teardown().await;
}

#[tokio::test]
async fn ai_disabled_means_no_doc_ia_call() {
    let ai = MockServer::start().await;
    // GED_AI_ENABLED=0 : doc-ia pourtant DÉCOUVERT (les mocks répondraient
    // s'ils étaient montés) — le gate court AVANT tout appel. Deux documents
    // dans ce test :
    // 1. texte NE matchant AUCUNE fiche → la branche candidat doc-ia est
    //    ATTEINTE et doit être court-circuitée par le gate : Nothing +
    //    ZÉRO appel HTTP (assertion DISCRIMINANTE : sans le gate, le POST
    //    partirait vers le mock et received_requests() ne serait plus vide) ;
    // 2. texte matchant UNE fiche exacte → le scan LOCAL du Task 2 reste
    //    actif malgré GED_AI_ENABLED=0 (auto-rattachement).
    let Some(ctx) = mount_with_docia(&[("GED_AI_ENABLED", "0")], ai).await else {
        return;
    };

    // 1. Gate OFF + 0 match local : la branche candidat est atteinte mais
    //    bloquée AVANT tout accès disque/réseau.
    seed_person(&ctx, "p1", "client", "Martin", "Claire").await;
    let sans_match = insert_doc_for_doc_ia(
        &ctx,
        Some(SEED_CONTRAT),
        "Rapport de visite, dossier 2026-042.",
    )
    .await;
    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &sans_match).await;
    assert_eq!(
        outcome,
        IdentityOutcome::Nothing,
        "gate OFF + 0 match : Nothing : {outcome:?}"
    );
    assert!(
        identity_suggestion(&ctx, &sans_match).await.is_none(),
        "aucune suggestion candidate quand l'IA est désactivée"
    );

    // 2. Scan local toujours actif sans IA : match exact → auto-rattachement.
    seed_person(&ctx, "p2", "client", "Dupont", "Marie").await;
    let avec_match = insert_doc_for_doc_ia(
        &ctx,
        Some(SEED_CONTRAT),
        "Contrat remis a dupont marie le 3 juin.",
    )
    .await;
    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &avec_match).await;
    assert!(
        matches!(outcome, IdentityOutcome::AutoAttached { ref person_id } if person_id == "p2"),
        "scan local actif même sans IA : {outcome:?}"
    );

    // Les DEUX documents confondus : AUCUN appel HTTP doc-ia (miroir du pin
    // Review I3 : l'invariant est épinglé sur l'endpoint VIVANT — un stub
    // sur un endpoint mort passerait trivialement).
    let requetes = ctx
        .ai
        .as_ref()
        .expect("doc-ia mocké")
        .received_requests()
        .await
        .expect("requêtes doc-ia");
    assert!(
        requetes.is_empty(),
        "GED_AI_ENABLED=0 : AUCUN appel HTTP doc-ia : {:?}",
        requetes.iter().map(|r| r.url.path()).collect::<Vec<_>>()
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Fix ruling controller (round G2) — l'auto-rattachement purge une suggestion
// `identity` OBSOLÈTE (ex. `{matches}` d'une analyse antérieure, homonymes
// depuis résolus) : la carte UI ne doit JAMAIS montrer un choix `{matches}`
// pour un document déjà rattaché. Miroir best-effort de la purge du PUT
// (Task 4, Review Focus 4).
// ---------------------------------------------------------------------------

/// Semer une suggestion identity (état laissé par une analyse antérieure —
/// le job la remplace via store_suggestion, mais l'auto ne la touchait pas).
async fn seed_identity_suggestion(ctx: &Ctx, doc_id: &str, result: Value) {
    sqlx::query(
        "INSERT INTO ai_suggestions (id, document_id, kind, result) \
         VALUES ($1, $2, 'identity', $3)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(doc_id)
    .bind(result)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT ai_suggestions identity");
}

#[tokio::test]
async fn auto_attach_purges_stale_matches_suggestion() {
    let Some(ctx) = mount(&[]).await else { return };
    seed_person(&ctx, "p1", "client", "Dupont", "Marie").await;
    let doc = insert_doc_with_text(
        &ctx,
        Some(SEED_CONTRAT),
        "Contrat remis a dupont marie le 3 juin.",
    )
    .await;
    // Suggestion OBSOLÈTE d'une analyse antérieure : deux homonymes
    // {matches} — la fiche doublon a depuis disparu, le scan ne voit plus
    // qu'UNE fiche exacte → auto-rattachement.
    seed_identity_suggestion(
        &ctx,
        &doc,
        json!({"matches": [
            {"id": "h1", "kind": "client", "nom": "Dupont", "prenom": "Marie", "dossierRef": null},
            {"id": "h2", "kind": "client", "nom": "Dupont", "prenom": "Marie", "dossierRef": null}
        ]}),
    )
    .await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    // Auto-rattachement nominal (1 fiche exacte).
    assert!(
        matches!(outcome, IdentityOutcome::AutoAttached { ref person_id } if person_id == "p1"),
        "auto-rattachement : {outcome:?}"
    );
    let (_, _, ext_id, _, _) = ext_of(&ctx, &doc).await;
    assert_eq!(ext_id.as_deref(), Some("p1"), "identité posée");
    // La suggestion obsolète est PURGÉE (jamais de {matches} sur un doc rattaché).
    assert!(
        identity_suggestion(&ctx, &doc).await.is_none(),
        "suggestion identity obsolète purgée à l'auto-rattachement"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Follow-ups reviews v0.24 — documents SANS texte (scannés, OCR raté) :
// pas de scan local MAIS candidat doc-ia TENTÉ (il fait sa propre extraction
// du fichier, miroir du job `meta`)
// ---------------------------------------------------------------------------

/// INSERT d'un document SANS `text_content` (scanné / OCR raté) + FICHIER
/// RÉEL sous UPLOADS_DIR — run_identity_job ne peut pas scanner le texte
/// (absent), le candidat doc-ia envoie le fichier au service (miroir
/// `insert_doc_for_doc_ia` : sans fichier, la branche n'aurait rien à
/// envoyer).
async fn insert_scanned_doc(ctx: &Ctx, type_id: Option<&str>) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let rel = format!("identity/{id}.pdf");
    let full = Path::new(&ctx.state.cfg.uploads_dir).join(&rel);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).expect("mkdir uploads");
    }
    std::fs::write(&full, minimal_pdf("page scannée (image sans OCR)")).expect("écriture PDF");
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, text_content, search_status) \
         VALUES ($1, $2, 'Document scanné', 'scan.pdf', $3, 'application/pdf', 10, $4, \
         'tester', NULL, 'indexed')",
    )
    .bind(&id)
    .bind(type_id)
    .bind(&rel)
    .bind("0".repeat(64))
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT document scanné");
    id
}

/// doc-ia brut (garde-fous) : POST → 202 id `a1`, GET a1 → `body` TEL QUEL
/// (status ≠ done, fields manquant, valeurs hors bornes — miroir
/// `mount_docia_done` sans shape figée).
async fn mount_docia_raw(ai: &MockServer, body: Value) {
    Mock::given(method("POST"))
        .and(path("/api/v1/analyses"))
        .respond_with(
            ResponseTemplate::new(202).set_body_json(json!({"id": "a1", "status": "pending"})),
        )
        .mount(ai)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/analyses/a1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(ai)
        .await;
}

/// Document scanné (sans texte) + doc-ia disponible → le candidat est
/// TOUT DE MÊME posé : suggestion `{candidate}` (best-effort, scan local
/// sauté). Follow-ups reviews v0.24 — le corpus scanné accède à l'IA.
#[tokio::test]
async fn scanned_doc_candidate_best_effort() {
    let ai = MockServer::start().await;
    let Some(ctx) = mount_with_docia(
        &[("GED_AI_ENABLED", "1"), ("GED_AI_TIMEOUT_MS", "5000")],
        ai,
    )
    .await
    else {
        return;
    };
    mount_docia_done(ctx.ai.as_ref().expect("doc-ia mocké"), "Lefevre", "Julien").await;
    // Fiche locale non matchante : aucun re-scan ne retient le candidat.
    seed_person(&ctx, "p1", "client", "Martin", "Claire").await;
    let doc = insert_scanned_doc(&ctx, Some(SEED_CONTRAT)).await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert_eq!(
        outcome,
        IdentityOutcome::Suggested,
        "scanné + doc-ia → suggestion candidate : {outcome:?}"
    );
    let result = identity_suggestion(&ctx, &doc)
        .await
        .expect("suggestion candidate posée");
    assert_eq!(result["candidate"]["nom"], json!("Lefevre"), "{result}");
    assert_eq!(result["candidate"]["prenom"], json!("Julien"), "{result}");

    // Aucun UPDATE documents (création confirmée par l'humain), aucun event.
    let (ext_source, _, ext_id, _, _) = ext_of(&ctx, &doc).await;
    assert!(ext_source.is_none() && ext_id.is_none(), "pas d'auto");
    assert_eq!(events_count(&ctx, &doc).await, 0, "aucun event");

    ctx.teardown().await;
}

/// Document scanné SANS doc-ia (GED_AI_ENABLED actif mais service absent de
/// la découverte M2M) → Nothing : best-effort TOTAL, jamais d'erreur ni de
/// suggestion fabriquée (miroir `doc_ia_unreachable_means_nothing`, voie
/// scannée).
#[tokio::test]
async fn scanned_doc_no_doc_ia_means_nothing() {
    let Some(ctx) = mount(&[("GED_AI_ENABLED", "1"), ("GED_AI_TIMEOUT_MS", "2000")]).await else {
        return;
    };
    seed_person(&ctx, "p1", "client", "Martin", "Claire").await;
    let doc = insert_scanned_doc(&ctx, Some(SEED_CONTRAT)).await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert_eq!(outcome, IdentityOutcome::Nothing, "{outcome:?}");
    assert!(identity_suggestion(&ctx, &doc).await.is_none(), "rien posé");
    let (ext_source, _, ext_id, _, _) = ext_of(&ctx, &doc).await;
    assert!(ext_source.is_none() && ext_id.is_none(), "rien modifié");
    assert_eq!(events_count(&ctx, &doc).await, 0);

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Garde-fous du candidat doc-ia (épinglés sur la VOIE SCANNÉE — le même
// `doc_ia_candidate` sert aux deux voies) : vide, > 80, status ≠ done,
// fields manquant → Nothing, ZÉRO suggestion.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn candidate_empty_fields_means_nothing() {
    let ai = MockServer::start().await;
    let Some(ctx) = mount_with_docia(
        &[("GED_AI_ENABLED", "1"), ("GED_AI_TIMEOUT_MS", "5000")],
        ai,
    )
    .await
    else {
        return;
    };
    mount_docia_raw(
        ctx.ai.as_ref().expect("doc-ia mocké"),
        json!({
            "id": "a1", "status": "done",
            "result": {"text": "…", "fields": {
                "nom": {"value": "   "}, "prenom": {"value": "Julien"}
            }, "warnings": []}
        }),
    )
    .await;
    let doc = insert_scanned_doc(&ctx, Some(SEED_CONTRAT)).await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert_eq!(
        outcome,
        IdentityOutcome::Nothing,
        "nom vide → Nothing : {outcome:?}"
    );
    assert!(
        identity_suggestion(&ctx, &doc).await.is_none(),
        "zéro suggestion"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn candidate_over_80_chars_means_nothing() {
    let ai = MockServer::start().await;
    let Some(ctx) = mount_with_docia(
        &[("GED_AI_ENABLED", "1"), ("GED_AI_TIMEOUT_MS", "5000")],
        ai,
    )
    .await
    else {
        return;
    };
    mount_docia_raw(
        ctx.ai.as_ref().expect("doc-ia mocké"),
        json!({
            "id": "a1", "status": "done",
            "result": {"text": "…", "fields": {
                "nom": {"value": "A".repeat(81)}, "prenom": {"value": "Julien"}
            }, "warnings": []}
        }),
    )
    .await;
    let doc = insert_scanned_doc(&ctx, Some(SEED_CONTRAT)).await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert_eq!(
        outcome,
        IdentityOutcome::Nothing,
        "nom > 80 → Nothing : {outcome:?}"
    );
    assert!(
        identity_suggestion(&ctx, &doc).await.is_none(),
        "zéro suggestion"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn candidate_status_not_done_means_nothing() {
    let ai = MockServer::start().await;
    let Some(ctx) = mount_with_docia(
        &[("GED_AI_ENABLED", "1"), ("GED_AI_TIMEOUT_MS", "5000")],
        ai,
    )
    .await
    else {
        return;
    };
    mount_docia_raw(
        ctx.ai.as_ref().expect("doc-ia mocké"),
        json!({"id": "a1", "status": "failed", "result": null, "error": "boom"}),
    )
    .await;
    let doc = insert_scanned_doc(&ctx, Some(SEED_CONTRAT)).await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert_eq!(
        outcome,
        IdentityOutcome::Nothing,
        "status ≠ done → Nothing : {outcome:?}"
    );
    assert!(
        identity_suggestion(&ctx, &doc).await.is_none(),
        "zéro suggestion"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn candidate_missing_fields_means_nothing() {
    let ai = MockServer::start().await;
    let Some(ctx) = mount_with_docia(
        &[("GED_AI_ENABLED", "1"), ("GED_AI_TIMEOUT_MS", "5000")],
        ai,
    )
    .await
    else {
        return;
    };
    // done mais result SANS fields (réponse partielle) → pas de fabrication.
    mount_docia_raw(
        ctx.ai.as_ref().expect("doc-ia mocké"),
        json!({"id": "a1", "status": "done", "result": {"text": "seulement du texte"}, "error": null}),
    )
    .await;
    let doc = insert_scanned_doc(&ctx, Some(SEED_CONTRAT)).await;

    let outcome = run_identity_job(&ctx.state.pool, &ctx.state, &ctx.ged, &doc).await;

    assert_eq!(
        outcome,
        IdentityOutcome::Nothing,
        "fields manquant → Nothing : {outcome:?}"
    );
    assert!(
        identity_suggestion(&ctx, &doc).await.is_none(),
        "zéro suggestion"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Pin review v0.24 — la réindexation unitaire n'enfile JAMAIS de job
// `identity` : extract seul (ré-extraction + sync Meili par le worker). Le
// rattachement reste la voie ingestion (1ʳᵉ extraction) + analyze manuel.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reindex_does_not_enqueue_identity() {
    let Some(ctx) = mount(&[]).await else { return };
    grant_domains(&ctx.state.pool, "chef", &["rh", "medicosocial"]).await;
    seed_person(&ctx, "p1", "client", "Dupont", "Marie").await;
    let doc = insert_doc_with_text(
        &ctx,
        Some(SEED_CONTRAT),
        "Contrat remis a dupont marie le 3 juin.",
    )
    .await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            &format!("/api/documents/{doc}/reindex"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["message"], json!("Réindexation planifiée"));

    // extract SEUL — zéro job `identity` enfilé par le reindex.
    let types: Vec<String> =
        sqlx::query_scalar("SELECT job_type FROM jobs WHERE document_id = $1 ORDER BY job_type")
            .bind(&doc)
            .fetch_all(&ctx.state.pool)
            .await
            .expect("jobs du document");
    assert_eq!(types, vec!["extract"], "0 job identity : {types:?}");

    ctx.teardown().await;
}
