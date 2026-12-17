// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests tableau de bord IA admin (design 2026-11-29-ged-ia-dashboard) —
//! migration 008 `ai_events`, helper `record_event`, events worker/PUT,
//! endpoints `/api/admin/ai/status` + `/api/admin/ai/stats` (garde ADMIN).
//! IA mockée PAR test (wiremock — jamais d'Ollama en test) ; PostgreSQL
//! réel jetable, skip gracieux sans `HUB_TEST_DATABASE_URL`.

mod common;

use std::sync::Arc;

use common::{
    app_router_with_ged, apply_app_migrations, fresh_pool, generate_key, grant_domains,
    mount_hub_m2m_service, mount_meili, request, serve, setup_test_db, state_with_jwks,
    teardown_db, test_config,
};
use ged_am::settings::GedSettings;
use hub_client::state::AppState;
use serde_json::json;
use sqlx::PgPool;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// id du type seedé `contrat` (both) — migration 001.
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";
/// id du type seedé `attestation` (both) — migration 006.
const SEED_ATTESTATION: &str = "3af2f89d-f65e-4390-9f85-d2158290e03d";

struct Ctx {
    state: Arc<AppState>,
    router: axum::Router,
    ged: Arc<GedSettings>,
    manager: String,
    admin: String,
    user: String,
    ai_server: MockServer,
    uploads: tempfile::TempDir,
    db_name: String,
}

impl Ctx {
    /// Chemin du dossier uploads du test (flux v0.4 : le fichier est
    /// envoyé tel quel à doc-ia).
    fn uploads_dir(&self) -> String {
        self.uploads.path().to_string_lossy().to_string()
    }
}

async fn mount(enabled: bool) -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    mount_meili(&server).await;
    let key = generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let ai_server = MockServer::start().await;
    let uploads = tempfile::tempdir().expect("tempdir uploads");
    let mut cfg = test_config(&server);
    cfg.insert("MEILI_URL".to_string(), server.uri());
    cfg.insert(
        "UPLOADS_DIR".to_string(),
        uploads.path().to_string_lossy().to_string(),
    );
    if enabled {
        cfg.insert("GED_AI_ENABLED".to_string(), "1".to_string());
    }
    let ged = Arc::new(GedSettings::from_map(&cfg));
    // Discovery : doc-ia pointe sur le serveur IA DÉDIÉ (bascule v0.4).
    mount_hub_m2m_service(&server, "doc-ia", "Doc IA", &ai_server.uri()).await;
    let state = state_with_jwks(&server, pool, &key, cfg).await;
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let router = app_router_with_ged(state.clone(), ged.clone());
    Some(Ctx {
        manager: common::token_for(&key, "chef", "manager"),
        admin: common::token_for(&key, "chef", "admin"),
        user: common::token_for(&key, "alice", "user"),
        ged,
        router,
        ai_server,
        uploads,
        state,
        db_name: db.name,
    })
}

impl Ctx {
    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// INSERT direct d'un document (type/flag IA/soft-delete paramétrables).
async fn insert_doc(
    pool: &PgPool,
    type_id: Option<&str>,
    ai_suggested: bool,
    deleted: bool,
) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, ai_suggested, deleted_at, text_content) \
         VALUES ($1, $2, 'Doc IA', 'doc.pdf', $1 || '.pdf', 'application/pdf', 10, $3, \
         'tester', $4, CASE WHEN $5 THEN NOW() ELSE NULL END, 'Facture EDF janvier montant 89,50 euros')",
    )
    .bind(&id)
    .bind(type_id)
    .bind("0".repeat(64))
    .bind(ai_suggested)
    .bind(deleted)
    .execute(pool)
    .await
    .expect("INSERT doc dashboard");
    id
}

// ---------------------------------------------------------------------------
// Task 1 — migration 008 + record_event
// ---------------------------------------------------------------------------

/// Table `ai_events` présente (migration 008 au boot du ctx) et
/// `record_event` insère une ligne relachable.
#[tokio::test]
async fn migration_008_and_record_event() {
    let Some(ctx) = mount(true).await else { return };
    let exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM information_schema.tables \
         WHERE table_name = 'ai_events'",
    )
    .fetch_one(&ctx.state.pool)
    .await
    .expect("SELECT table");
    assert_eq!(exists, 1, "table ai_events créée par la migration 008");

    let doc = insert_doc(&ctx.state.pool, None, false, false).await;
    ged_am::ai::record_event(&ctx.state.pool, &doc, "suggested", Some("facture")).await;
    let row: (String, Option<String>) =
        sqlx::query_as("SELECT event, type_code FROM ai_events WHERE document_id = $1")
            .bind(&doc)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("SELECT event");
    assert_eq!(row, ("suggested".to_string(), Some("facture".to_string())));
    ctx.teardown().await;
}

/// FK violée (document_id inexistant) → `record_event` ne panique PAS et
/// ne remonte rien (best-effort, Review Focus 3).
#[tokio::test]
async fn record_event_missing_doc_is_quiet() {
    let Some(ctx) = mount(true).await else { return };
    // Ne doit PAS paniquer ni propager d'erreur :
    ged_am::ai::record_event(
        &ctx.state.pool,
        "ffffffff-0000-4000-8000-000000000000",
        "suggested",
        Some("facture"),
    )
    .await;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ai_events")
        .fetch_one(&ctx.state.pool)
        .await
        .expect("COUNT events");
    assert_eq!(count, 0, "aucune ligne insérée (FK violée, loggée)");
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 2 — event `suggested` côté worker
// ---------------------------------------------------------------------------

/// id du type seedé `facture` (both) — migration 006.
const SEED_FACTURE: &str = "85b08343-8246-4b7a-a371-a4559e5b5e82";

/// Chaque classification réussie trace exactement 1 event `suggested` avec
/// le code appliqué.
#[tokio::test]
async fn classify_traces_suggested_event() {
    let Some(ctx) = mount(true).await else { return };
    let doc = insert_doc(&ctx.state.pool, None, false, false).await;
    // Stubs doc-ia (bascule v0.4) : sonde /models (design 2026-12-17 :
    // `wait_for_docia` vérifie la santé AVANT d'envoyer) + POST 202 +
    // GET done (facture).
    Mock::given(method("GET"))
        .and(path("/api/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"active": true})))
        .mount(&ctx.ai_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/analyses"))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({
            "id": "evt1", "status": "pending"
        })))
        .mount(&ctx.ai_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/analyses/evt1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "evt1", "status": "done", "processor": "text-v1",
            "result": {
                "text": "FICTIF", "classification": [{"code": "facture", "confidence": 0.9, "alternates": []}],
                "fields": {}, "warnings": []
            },
            "error": null, "created_at": "2026-01-01T00:00:00Z", "finished_at": "2026-01-01T00:00:01Z"
        })))
        .mount(&ctx.ai_server)
        .await;
    // Le flux v0.4 envoie le FICHIER (stored_path = {id}.pdf — la lecture
    // doc-ia de classify_document suit stored_path, JAMAIS un nom fixe).
    std::fs::write(
        ctx.uploads.path().join(format!("{doc}.pdf")),
        b"%PDF-1.4 factice",
    )
    .expect("écriture upload");

    let applied = ged_am::ai::classify_document(
        &ctx.state.pool,
        &ctx.ged,
        &ctx.state,
        &ctx.uploads_dir(),
        &doc,
    )
    .await;
    assert!(applied, "classification réussie attendue");

    let events: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT event, type_code FROM ai_events WHERE document_id = $1")
            .bind(&doc)
            .fetch_all(&ctx.state.pool)
            .await
            .expect("SELECT events");
    assert_eq!(
        events,
        vec![("suggested".to_string(), Some("facture".to_string()))],
        "exactement 1 event suggested avec le code appliqué"
    );
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 3 — events PUT + endpoints admin (status / stats)
// ---------------------------------------------------------------------------

/// Montre la sonde doc-ia (`GET /api/v1/models` — shape
/// `{active, installed, ollama_ok}`).
async fn mount_probe(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/api/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "active": "docia-llm",
            "installed": ["docia-llm:latest"],
            "ollama_ok": true
        })))
        .mount(server)
        .await;
}

#[tokio::test]
async fn status_docia_up() {
    let Some(ctx) = mount(true).await else { return };
    mount_probe(&ctx.ai_server).await;
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/admin/ai/status", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["enabled"], json!(true));
    assert_eq!(
        body["url"],
        json!(ctx.ai_server.uri()),
        "url doc-ia découverte"
    );
    assert_eq!(body["model"], json!("docia-llm"));
    assert_eq!(body["container"]["up"], json!(true));
    assert_eq!(body["loaded"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["loaded"][0]["name"], json!("docia-llm"));
    assert_eq!(body["available"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["available"][0]["name"], json!("docia-llm:latest"));
    ctx.teardown().await;
}

#[tokio::test]
async fn status_docia_down_still_200() {
    let Some(ctx) = mount(true).await else { return };
    // AUCUN mock models → sonde 404 : 200 quand même, up=false, model null,
    // listes vides (Review Focus 1 — jamais 500). L'url découverte reste
    // affichée (le service est connu du Hub, juste son modèle est down).
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/admin/ai/status", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["container"]["up"], json!(false));
    assert_eq!(body["url"], json!(ctx.ai_server.uri()));
    assert_eq!(body["model"], json!(null));
    assert_eq!(body["loaded"], json!([]));
    assert_eq!(body["available"], json!([]));
    ctx.teardown().await;
}

#[tokio::test]
async fn status_disabled_no_probe() {
    let Some(ctx) = mount(false).await else {
        return;
    };
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/admin/ai/status", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["enabled"], json!(false));
    assert_eq!(
        body["url"],
        json!(null),
        "disabled : rien à sonder, url null"
    );
    assert_eq!(body["loaded"], json!([]));
    let requests = ctx.ai_server.received_requests().await;
    let no_call = requests.map(|r| r.is_empty()).unwrap_or(true);
    assert!(no_call, "disabled : aucune sonde envoyée (Review Focus 2)");
    ctx.teardown().await;
}

/// Pose directement les events d'un doc (helper stats).
async fn insert_event(pool: &PgPool, document_id: &str, event: &str, type_code: &str) {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO ai_events (id, document_id, event, type_code) VALUES ($1, $2, $3, $4)",
    )
    .bind(&id)
    .bind(document_id)
    .bind(event)
    .bind(type_code)
    .execute(pool)
    .await
    .expect("INSERT event");
}

#[tokio::test]
async fn stats_aggregates_and_by_type() {
    let Some(ctx) = mount(true).await else { return };
    let d1 = insert_doc(&ctx.state.pool, Some(SEED_FACTURE), true, false).await;
    let d2 = insert_doc(&ctx.state.pool, Some(SEED_CONTRAT), false, false).await;
    let _d3 = insert_doc(&ctx.state.pool, None, false, false).await;
    insert_event(&ctx.state.pool, &d1, "suggested", "facture").await;
    insert_event(&ctx.state.pool, &d1, "accepted", "facture").await;
    insert_event(&ctx.state.pool, &d2, "suggested", "contrat").await;
    insert_event(&ctx.state.pool, &d1, "corrected", "attestation").await;

    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/admin/ai/stats", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["documents"]["pending"], json!(1));
    assert_eq!(body["documents"]["untyped"], json!(1));
    assert_eq!(body["documents"]["total"], json!(3));
    assert_eq!(body["events"]["suggested"], json!(2));
    assert_eq!(body["events"]["accepted"], json!(1));
    assert_eq!(body["events"]["corrected"], json!(1));
    assert_eq!(body["events"]["cleared"], json!(0));
    assert_eq!(body["events"]["acceptance_rate"], json!(0.5));
    let by_type = body["by_type"].as_array().expect("by_type");
    assert_eq!(by_type.len(), 3, "facture/contrat/attestation : {body}");
    ctx.teardown().await;
}

#[tokio::test]
async fn stats_excludes_soft_deleted() {
    let Some(ctx) = mount(true).await else { return };
    let d1 = insert_doc(&ctx.state.pool, Some(SEED_FACTURE), true, false).await;
    let _d2 = insert_doc(&ctx.state.pool, None, true, true).await; // soft-deleté suggéré
    insert_event(&ctx.state.pool, &d1, "suggested", "facture").await;
    insert_event(&ctx.state.pool, &_d2, "suggested", "courrier").await;

    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/admin/ai/stats", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["documents"]["pending"],
        json!(1),
        "soft-deleté exclu (Review Focus 4)"
    );
    assert_eq!(
        body["events"]["suggested"],
        json!(1),
        "events du soft-deleté exclus"
    );
    ctx.teardown().await;
}

#[tokio::test]
async fn put_ai_events_accepted_corrected_cleared() {
    let Some(ctx) = mount(true).await else { return };
    // 4 docs suggérés (contrat) : accepted / corrected / cleared / inchangé.
    let d_acc = insert_doc(&ctx.state.pool, Some(SEED_CONTRAT), true, false).await;
    let d_cor = insert_doc(&ctx.state.pool, Some(SEED_CONTRAT), true, false).await;
    let d_clr = insert_doc(&ctx.state.pool, Some(SEED_CONTRAT), true, false).await;
    let d_unchanged = insert_doc(&ctx.state.pool, Some(SEED_CONTRAT), true, false).await;

    // accepted : PUT même type.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{d_acc}"),
            Some(&ctx.manager),
            Some(json!({"type_id": SEED_CONTRAT})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    // corrected : PUT type différent.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{d_cor}"),
            Some(&ctx.manager),
            Some(json!({"type_id": SEED_FACTURE})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    // cleared : PUT type null.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{d_clr}"),
            Some(&ctx.manager),
            Some(json!({"type_id": null})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    // inchangé : PUT SANS type_id → aucun event.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{d_unchanged}"),
            Some(&ctx.manager),
            Some(json!({"titre": "Retitré"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    let mut events: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT event, type_code FROM ai_events WHERE document_id = ANY($1) \
         ORDER BY event",
    )
    .bind(&[d_acc, d_cor, d_clr, d_unchanged])
    .fetch_all(&ctx.state.pool)
    .await
    .expect("SELECT events");
    events.sort();
    // accepted/cleared portent l'ANCIEN code, corrected le NOUVEAU (Review
    // Focus 5) ; le doc inchangé n'a AUCUN event.
    assert_eq!(
        events,
        vec![
            ("accepted".to_string(), Some("contrat".to_string())),
            ("cleared".to_string(), Some("contrat".to_string())),
            ("corrected".to_string(), Some("facture".to_string())),
        ]
    );
    ctx.teardown().await;
}

#[tokio::test]
async fn admin_guard_403() {
    let Some(ctx) = mount(true).await else { return };
    for endpoint in ["/api/admin/ai/status", "/api/admin/ai/stats"] {
        let (status, _) = serve(
            ctx.router.clone(),
            request("GET", endpoint, Some(&ctx.user), None),
        )
        .await;
        assert_eq!(status, 403, "{endpoint} : user non-admin (Review Focus 6)");
        let (status, _) = serve(ctx.router.clone(), request("GET", endpoint, None, None)).await;
        assert_eq!(status, 401, "{endpoint} : sans token");
    }
    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Revue finale I1 — panne DB sur stats : 500, pas de zéros fabriqués
// ---------------------------------------------------------------------------

/// La table `ai_events` absente (panne/corruption) → 500 via detail_response
/// (convention des endpoints DB) — JAMAIS un 200 aux compteurs à zéro qui
/// ferait croire l'admin à « rien à valider » pendant une panne.
#[tokio::test]
async fn stats_db_error_is_500() {
    let Some(ctx) = mount(true).await else { return };
    sqlx::query("DROP TABLE ai_events")
        .execute(&ctx.state.pool)
        .await
        .expect("DROP TABLE ai_events");
    let (status, _) = serve(
        ctx.router.clone(),
        request("GET", "/api/admin/ai/stats", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(status, 500, "panne DB : 500 attendu (revue I1)");
    ctx.teardown().await;
}

/// Défaut limite de dépôt : 1000 fichiers (dépôt en masse — Task 2).
#[test]
fn defaults_max_files_per_upload_1000() {
    assert_eq!(GedSettings::defaults().ged_max_files_per_upload, 1000);
}
