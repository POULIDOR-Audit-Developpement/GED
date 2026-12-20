// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests détection IA MANUELLE (bouton « Détecter par l'IA » des actions) —
//! endpoint `POST /api/documents/{id}/analyze` (manager+), job `classify`
//! du worker (migration 013), cascade méta+sync, gardes 404/403/409.
//! IA mockée PAR test (wiremock, jamais d'Ollama) ; PostgreSQL réel jetable,
//! skip gracieux sans `HUB_TEST_DATABASE_URL`. Patterns miroir
//! test_ai_classify.rs.

mod common;

use std::sync::Arc;

use common::{
    app_router_with_ged, apply_app_migrations, fresh_pool, generate_key, grant_domains,
    mount_hub_m2m_service, mount_meili, request, scan_pdf, serve, setup_test_db, state_with_jwks,
    teardown_db, test_config,
};
use ged_am::settings::GedSettings;
use ged_am::worker::run_once;
use hub_client::state::AppState;
use serde_json::json;
use sqlx::PgPool;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// id du type seedé `facture` (both, rétention 10 ans) — migration 006.
const SEED_FACTURE: &str = "85b08343-8246-4b7a-a371-a4559e5b5e82";

// ---------------------------------------------------------------------------
// Contexte (miroir test_ai_classify.rs)
// ---------------------------------------------------------------------------

struct Ctx {
    state: Arc<AppState>,
    router: axum::Router,
    manager: String,
    user: String,
    ged: Arc<GedSettings>,
    ai_server: MockServer,
    uploads: tempfile::TempDir,
    db_name: String,
}

impl Ctx {
    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

async fn mount(enabled: bool, with_docia: bool) -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    mount_meili(&server).await;
    let key = generate_key();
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
    cfg.insert("GED_AI_TIMEOUT_MS".to_string(), "10000".to_string());
    if enabled {
        cfg.insert("GED_AI_ENABLED".to_string(), "1".to_string());
    }
    // Discovery M2M : doc-ia présent SEULEMENT si demandé (le garde 409
    // « indisponible » teste l'absence de découverte).
    if with_docia {
        mount_hub_m2m_service(&server, "doc-ia", "Doc IA", &ai_server.uri()).await;
    }
    let ged = Arc::new(GedSettings::from_map(&cfg));
    let state = state_with_jwks(&server, pool, &key, cfg).await;
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    // Router avec les MÊMES settings que le Ctx (Extension(ged) — sinon
    // l'endpoint lit des défauts purs : IA désactivée, garde 409 partout).
    let router = app_router_with_ged(state.clone(), ged.clone());
    Some(Ctx {
        state,
        router,
        manager,
        user,
        ged,
        ai_server,
        uploads,
        db_name: db.name,
    })
}

// ---------------------------------------------------------------------------
// Helpers (miroir test_ai_classify.rs)
// ---------------------------------------------------------------------------

/// INSERT direct d'un document (type paramétrable) — `type_id = None` =
/// candidat classification.
async fn insert_doc(pool: &PgPool, type_id: Option<&str>) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, date_debut) \
         VALUES ($1, $2, 'Doc IA', 'doc.pdf', $1 || '.pdf', 'application/pdf', 10, $3, \
         'tester', '2026-01-15')",
    )
    .bind(&id)
    .bind(type_id)
    .bind("0".repeat(64))
    .execute(pool)
    .await
    .expect("INSERT doc IA");
    id
}

/// INSERT d'un document DÉJÀ rattaché (ext_* complets — CHECK 003) : le
/// garde identity de l'analyze s'applique différemment (déjà tranché).
async fn insert_attached_doc(pool: &PgPool, type_id: Option<&str>) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, date_debut, \
         ext_source, ext_kind, ext_id, ext_nom, ext_prenom) \
         VALUES ($1, $2, 'Doc IA rattaché', 'doc.pdf', $1 || '.pdf', 'application/pdf', 10, $3, \
         'tester', '2026-01-15', 'local', 'client', 'zz', 'AUTRE', 'Nom')",
    )
    .bind(&id)
    .bind(type_id)
    .bind("0".repeat(64))
    .execute(pool)
    .await
    .expect("INSERT doc IA rattaché");
    id
}

/// GET /api/v1/models → 200 : doc-ia SAIN — consommé par `wait_for_docia`
/// (design 2026-12-17 : l'IA sonde la santé avant d'envoyer).
async fn mount_docia_models(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/api/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"active": true})))
        .mount(server)
        .await;
}

/// POST /api/v1/analyses → 202 {id, pending} — premier pas doc-ia.
async fn mount_docia_post(server: &MockServer, id: &str) {
    Mock::given(method("POST"))
        .and(path("/api/v1/analyses"))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({
            "id": id, "status": "pending"
        })))
        .mount(server)
        .await;
}

/// GET /api/v1/analyses/{id} → done + classification `code` (shape doc-ia).
async fn mount_docia_result(server: &MockServer, id: &str, code: &str) {
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/analyses/{id}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": id, "status": "done", "processor": "text-v1",
            "result": {
                "text": "TEXTE EXTRAIT FICTIF",
                "classification": [{"code": code, "confidence": 0.9, "alternates": []}],
                "fields": {}, "warnings": []
            },
            "error": null,
            "created_at": "2026-01-01T00:00:00Z", "finished_at": "2026-01-01T00:00:01Z"
        })))
        .mount(server)
        .await;
}

/// Écrit le fichier uploadé (stored_path = id.pdf) — envoyé TEL QUEL à
/// doc-ia (extraction/OCR/vision chez le service, v0.4).
fn write_upload(ctx: &Ctx, id: &str) {
    std::fs::write(
        ctx.uploads.path().join(format!("{id}.pdf")),
        b"%PDF-1.4 factice",
    )
    .expect("écriture upload");
}

/// Types de jobs d'un document, dans l'ordre de création.
async fn job_types(pool: &PgPool, doc_id: &str) -> Vec<String> {
    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT job_type FROM jobs WHERE document_id = $1 ORDER BY created_at")
            .bind(doc_id)
            .fetch_all(pool)
            .await
            .expect("SELECT jobs");
    rows.into_iter().map(|(t,)| t).collect()
}

/// (type_id, ai_suggested) d'une ligne document.
async fn doc_state(pool: &PgPool, id: &str) -> (Option<String>, bool) {
    sqlx::query_as::<_, (Option<String>, bool)>(
        "SELECT type_id, ai_suggested FROM documents WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .expect("SELECT doc")
}

// ---------------------------------------------------------------------------
// Endpoint POST /api/documents/{id}/analyze
// ---------------------------------------------------------------------------

/// Document SANS type → mode `classify` (job enfilé), message dédié. Le
/// worker traite ensuite : type posé + ai_suggested, méta + sync en cascade
/// (miroir ingestion).
#[tokio::test]
async fn analyze_sans_type_planifie_classify() {
    let Some(ctx) = mount(true, true).await else {
        return;
    };
    let doc_id = insert_doc(&ctx.state.pool, None).await;
    write_upload(&ctx, &doc_id);
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "a1").await;
    mount_docia_result(&ctx.ai_server, "a1", "facture").await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            &format!("/api/documents/{doc_id}/analyze"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "réponse analyze : {body}");
    assert_eq!(body["mode"], "classify");
    assert_eq!(body["message"], "Détection IA planifiée");

    // Jobs en base : `identity` (knob actif par défaut, document non
    // rattaché — design 2026-12-02 : enfilé AVANT le garde IA) puis
    // `classify`. Le worker fera le reste. (Comparaison ensembliste : les
    // INSERT successifs peuvent partager le même created_at sous charge.)
    let mut types = job_types(&ctx.state.pool, &doc_id).await;
    types.sort();
    assert_eq!(types, vec!["classify", "identity"]);

    // Passage worker : le job `identity` (enfilé en premier) tourne
    // d'abord — aucun match local ici (aucune fiche semée) → no-op — puis
    // le job `classify` (un job traité par tour), qui enfile la cascade
    // méta/sync.
    assert!(
        run_once(&ctx.state, &ctx.ged).await,
        "job identity traité (no-op)"
    );
    assert!(run_once(&ctx.state, &ctx.ged).await, "job classify traité");
    let (type_id, ai_suggested) = doc_state(&ctx.state.pool, &doc_id).await;
    assert_eq!(type_id.as_deref(), Some(SEED_FACTURE), "type posé par l'IA");
    assert!(ai_suggested, "drapeau ai_suggested posé");
    let mut types = job_types(&ctx.state.pool, &doc_id).await;
    types.retain(|t| t != "classify");
    types.sort();
    types.dedup();
    assert_eq!(
        types,
        vec!["identity", "meta", "sync"],
        "cascade méta + sync enfilée (lecture unique : identity/sync peuvent \
         aussi venir de la capture du texte doc-ia — dédupliqués ici)"
    );

    ctx.teardown().await;
}

/// Document DÉJÀ typé → mode `meta` SEULEMENT (jamais de re-classification —
/// garde v1 : le type humain/IA reste inviolable, aucun appel doc-ia classify).
#[tokio::test]
async fn analyze_type_pose_planifie_meta() {
    let Some(ctx) = mount(true, true).await else {
        return;
    };
    let doc_id = insert_doc(&ctx.state.pool, Some(SEED_FACTURE)).await;
    write_upload(&ctx, &doc_id);
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "a2").await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            &format!("/api/documents/{doc_id}/analyze"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "réponse analyze : {body}");
    assert_eq!(body["mode"], "meta");
    assert_eq!(body["message"], "Analyse des métadonnées IA planifiée");

    // Jobs en base : `identity` (knob actif par défaut — design
    // 2026-12-02, enfilé AVANT le garde IA) + `meta` UNIQUE — pas de
    // classify. (Comparaison ensembliste : created_at peut faire égalité.)
    let mut types = job_types(&ctx.state.pool, &doc_id).await;
    types.sort();
    assert_eq!(types, vec!["identity", "meta"]);

    // Le type n'a pas bougé (aucun classify déclenché).
    let (type_id, _) = doc_state(&ctx.state.pool, &doc_id).await;
    assert_eq!(type_id.as_deref(), Some(SEED_FACTURE));

    ctx.teardown().await;
}

/// Garde USER < MANAGER → 403 byte-exact hub-client (route_layer, miroir
/// reindex/search admin).
#[tokio::test]
async fn analyze_refuse_user() {
    let Some(ctx) = mount(true, true).await else {
        return;
    };
    let doc_id = insert_doc(&ctx.state.pool, None).await;
    let (status, _) = serve(
        ctx.router.clone(),
        request(
            "POST",
            &format!("/api/documents/{doc_id}/analyze"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 403);
    ctx.teardown().await;
}

/// Document inconnu → 404 (miroir reindex : lecture AVANT toute écriture).
#[tokio::test]
async fn analyze_404_inconnu() {
    let Some(ctx) = mount(true, true).await else {
        return;
    };
    let (status, _) = serve(
        ctx.router.clone(),
        request(
            "POST",
            "/api/documents/id-inexistant/analyze",
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404);
    ctx.teardown().await;
}

/// IA désactivée (GED_AI_ENABLED absent) → 409 immédiat. Follow-ups reviews
/// 02/12 : QUAND un job identity a été enfilé (knob actif + document non
/// rattaché), le message ne dit plus « aucun document analysé » (FAUX — le
/// rattachement local part) mais reflète le lancement local ; wording
/// épinglé byte-exact.
#[tokio::test]
async fn analyze_ia_desactivee_409() {
    let Some(ctx) = mount(false, true).await else {
        return;
    };
    let doc_id = insert_doc(&ctx.state.pool, None).await;
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            &format!("/api/documents/{doc_id}/analyze"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(
        body["message"],
        json!("Service IA désactivé — rattachement local planifié si applicable"),
        "wording épinglé (follow-ups reviews 02/12) : {body}"
    );
    // IA désactivée : AUCUN job classify/meta (409 avant l'enfilement) —
    // mais le job `identity` EST enfilé avant le garde (design 2026-12-02 :
    // la détection locale ne dépend pas de doc-ia ; knob actif par défaut +
    // document non rattaché).
    let types = job_types(&ctx.state.pool, &doc_id).await;
    assert_eq!(types, vec!["identity"], "identity seul : {types:?}");
    ctx.teardown().await;
}

/// IA désactivée + document DÉJÀ rattaché (ext_id posé) : AUCUN job enfilé
/// (ni identity — déjà tranché, ni classify/meta) → le 409 garde le wording
/// historique « aucun document analysé » (rien n'a effectivement été lancé).
#[tokio::test]
async fn analyze_ia_desactivee_doc_attache_wording_historique() {
    let Some(ctx) = mount(false, true).await else {
        return;
    };
    let doc_id = insert_attached_doc(&ctx.state.pool, None).await;
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            &format!("/api/documents/{doc_id}/analyze"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(
        body["message"],
        json!("Service IA désactivé — aucun document analysé"),
        "wording historique conservé sans job identity : {body}"
    );
    assert!(
        job_types(&ctx.state.pool, &doc_id).await.is_empty(),
        "0 job : déjà rattaché (identity se re-protège à l'enfilement)"
    );
    ctx.teardown().await;
}

/// IA activée mais doc-ia ABSENT de la découverte M2M → 409 immédiat, aucun
/// job (résolution locale en cache — aucun réseau lent dans la requête).
#[tokio::test]
async fn analyze_docia_absent_409() {
    let Some(ctx) = mount(true, false).await else {
        return;
    };
    let doc_id = insert_doc(&ctx.state.pool, None).await;
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            &format!("/api/documents/{doc_id}/analyze"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 409);
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("indisponible"),
        "message : {body}"
    );
    // doc-ia absent : aucun job classify/meta, mais le job `identity` EST
    // enfilé avant le garde (design 2026-12-02 — détection locale sans doc-ia).
    assert_eq!(job_types(&ctx.state.pool, &doc_id).await, vec!["identity"]);
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Job `classify` du worker — courses défensives
// ---------------------------------------------------------------------------

/// Course PUT humain : job `classify` sur un document devenu typé ENTRE
/// l'enfilement et le passage worker → classify_document refuse, job terminé
/// SANS erreur, AUCUNE cascade méta/sync (aucun écrasement du type humain).
#[tokio::test]
async fn classify_job_deja_type_noop() {
    let Some(ctx) = mount(true, true).await else {
        return;
    };
    let doc_id = insert_doc(&ctx.state.pool, Some(SEED_FACTURE)).await;
    write_upload(&ctx, &doc_id);
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "w1").await;
    // Enfilement DIRECT du job (simule : planifié sans type, typé depuis).
    let job_id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'classify')")
        .bind(&job_id)
        .bind(&doc_id)
        .execute(&ctx.state.pool)
        .await
        .expect("INSERT job classify");

    assert!(run_once(&ctx.state, &ctx.ged).await, "job classify traité");
    // Aucun enrichissement : type intact, aucune cascade.
    let (type_id, ai_suggested) = doc_state(&ctx.state.pool, &doc_id).await;
    assert_eq!(type_id.as_deref(), Some(SEED_FACTURE));
    assert!(!ai_suggested);
    assert_eq!(job_types(&ctx.state.pool, &doc_id).await, vec!["classify"]);
    let (state,): (String,) = sqlx::query_as("SELECT state FROM jobs WHERE id = $1")
        .bind(&job_id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("SELECT job");
    assert_eq!(state, "done", "job terminé sans erreur (best-effort)");

    ctx.teardown().await;
}

/// doc-ia injoignable au moment du run (POST refused) → job classify terminé
/// sans erreur, aucun job en cascade (best-effort total, miroir ingestion).
#[tokio::test]
async fn classify_job_docia_down_noop() {
    let Some(ctx) = mount(true, true).await else {
        return;
    };
    let doc_id = insert_doc(&ctx.state.pool, None).await;
    write_upload(&ctx, &doc_id);
    // AUCUN mock POST : le serveur IA répond 404 à toute analyse.
    Mock::given(method("POST"))
        .and(path("/api/v1/analyses"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&ctx.ai_server)
        .await;
    let job_id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'classify')")
        .bind(&job_id)
        .bind(&doc_id)
        .execute(&ctx.state.pool)
        .await
        .expect("INSERT job classify");

    assert!(run_once(&ctx.state, &ctx.ged).await, "job classify traité");
    let (type_id, _) = doc_state(&ctx.state.pool, &doc_id).await;
    assert_eq!(type_id, None, "rien posé sans doc-ia");
    assert_eq!(job_types(&ctx.state.pool, &doc_id).await, vec!["classify"]);
    let (state,): (String,) = sqlx::query_as("SELECT state FROM jobs WHERE id = $1")
        .bind(&job_id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("SELECT job");
    assert_eq!(state, "done");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Phase 3, Task 4 (design 2026-12-20-lecture-unique) — relance manuelle sur
// un SCAN : classify_document capture le texte doc-ia dans text_content
// (lecture unique) + cascades méta/sync inchangées.
// ---------------------------------------------------------------------------

/// Relance « Détecter par l'IA » sur un scan → texte doc-ia capturé
/// (`text_content` + `indexed`) + type posé + méta en cascade.
#[tokio::test]
async fn analyze_scan_captures_docia_text() {
    let Some(ctx) = mount(true, true).await else {
        return;
    };
    let doc_id = insert_doc(&ctx.state.pool, None).await;
    // Fixture scan : PDF valide SANS couche texte (pdftotext < 20 car.).
    std::fs::write(ctx.uploads.path().join(format!("{doc_id}.pdf")), scan_pdf())
        .expect("écriture scan");
    mount_docia_models(&ctx.ai_server).await;
    mount_docia_post(&ctx.ai_server, "s1").await;
    Mock::given(method("GET"))
        .and(path("/api/v1/analyses/s1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "s1", "status": "done", "processor": "text-v1",
            "result": {
                "text": "TEXTE DOC-IA RELANCE POUR LA RECHERCHE 5555555555",
                "classification": [{"code": "facture", "confidence": 0.9, "alternates": []}],
                "fields": {}, "warnings": []
            },
            "error": null, "created_at": "2026-01-01T00:00:00Z",
            "finished_at": "2026-01-01T00:00:01Z"
        })))
        .mount(&ctx.ai_server)
        .await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            &format!("/api/documents/{doc_id}/analyze"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "analyze : {body}");

    // Drain : classify → méta → sync → notify…
    for _ in 0..6 {
        run_once(&ctx.state, &ctx.ged).await;
    }

    let (text, search_status, type_id, ai_suggested): (
        Option<String>,
        String,
        Option<String>,
        bool,
    ) = sqlx::query_as(
        "SELECT text_content, search_status, type_id, ai_suggested FROM documents WHERE id = $1",
    )
    .bind(&doc_id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("doc relu");
    assert_eq!(type_id.as_deref(), Some(SEED_FACTURE), "type posé par l'IA");
    assert!(ai_suggested, "badge ai_suggested");
    assert_eq!(search_status, "indexed", "texte doc-ia indexé");
    let text = text.expect("text_content capturé");
    assert!(
        text.contains("TEXTE DOC-IA"),
        "texte vient de doc-ia (lecture unique) : {text:?}"
    );
    ctx.teardown().await;
}
