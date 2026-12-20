// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests Meilisearch (Task 7, plan 2026-11-22-ged-am-v2) — sync worker,
//! recherche à facettes proxifiée, rebuild admin, repli dégradé.
//!
//! Pinés (wiremock simule Meili — base commune via `mount_meili`) :
//! - `search_injects_domain_filter` : habilitations INJECTÉES serveur dans
//!   le filtre (`(domain IN ["rh"] OR domain = "both")` — types both
//!   toujours visibles, clause miroir SQL), filtres user + facets transmis,
//!   réponse mappée (items = hits, total = totalHits, facets =
//!   facetDistribution, degraded = false) ;
//! - fail-closed `Some([])` (ruling 5) : réponse vide DIRECTE sans appel
//!   Meili ;
//! - `search_degraded_fallback` : Meili 500 → 200 en repli SQL
//!   (`degraded: true`, items shape v1) — jamais de 500 (Review Focus 2) ;
//! - `sync_pushes_meili_doc` : upload PDF réel → extract (INSERT sync à la
//!   fin) → run manuel de la boucle → 1 push avec text_content ;
//! - `reindex_endpoint` : admin → lots de 500 pushés (count exact) +
//!   settings appliqués ; user → 403 ;
//! - `delete_removes_from_index` : soft delete → DELETE index reçu ;
//! - détail (ruling 6, gap spec §10) : GET /api/documents/{id} → 200 +
//!   `text_content` tronqué à 10 000 caractères (le complet reste en base),
//!   `stored_path` jamais exposé ; hors domaine → 403 ; id inconnu → 404 ;
//! - `purge_log_endpoint_paginates` : GET /api/admin/purge-log (ADMIN,
//!   page/page_size) ; user → 403.
//!
//! PostgreSQL réel jetable, skip gracieux sans `HUB_TEST_DATABASE_URL` ;
//! `sync_pushes_meili_doc` skip si `pdftotext` absent de l'hôte.

mod common;

use std::sync::Arc;

use chrono::{NaiveDate, Utc};
use common::{
    app_router_with_ged, apply_app_migrations, file_part, fresh_pool, grant_domains, has_bin,
    minimal_pdf, mount_meili, multipart_request, received_count, received_json, request, serve,
    setup_test_db, state_with_jwks, teardown_db, test_config, text_part,
};
use ged_am::meili::{MeiliClient, FILTERABLE_ATTRIBUTES};
use ged_am::routes::documents::{meili_doc_json, DocumentRow};
use ged_am::settings::GedSettings;
use ged_am::worker::run_once;
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// id du type seedé `contrat` (domain both, rétention 5) — migration 001.
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

/// Routes Meilisearch de l'index par défaut des tests (`MEILI_INDEX`
/// non surchargé → « documents »).
const SEARCH_ROUTE: &str = "/indexes/documents/search";
const DOCS_ROUTE: &str = "/indexes/documents/documents";

/// Contexte de test : router + state (MEILI_URL → wiremock) + settings
/// (`ged` — MÊMES valeurs que cfg, dont MEILI_URL du mock) + tokens +
/// tempdir uploads + DB.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    ged: Arc<GedSettings>,
    server: MockServer,
    manager: String,
    admin: String,
    user: String,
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
    cfg.insert("MEILI_URL".to_string(), server.uri());
    // Settings AVANT le move de cfg : mêmes valeurs que state.cfg ex-portait.
    let ged = Arc::new(GedSettings::from_map(&cfg));
    let state = state_with_jwks(&server, pool, &key, cfg).await;
    let manager = common::token_for(&key, "chef", "manager");
    let admin = common::token_for(&key, "root", "admin");
    let user = common::token_for(&key, "alice", "user");
    Some(Ctx {
        router: app_router_with_ged(state.clone(), ged.clone()),
        state,
        ged,
        server,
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

/// Upload d'un PDF (manager) — retourne l'id du document créé.
async fn upload_pdf(ctx: &Ctx, bytes: Vec<u8>, titre: Option<&str>) -> String {
    let mut parts = vec![
        file_part("files", "doc.pdf", "application/pdf", bytes),
        text_part("type_id", SEED_CONTRAT),
    ];
    if let Some(titre) = titre {
        parts.push(text_part("titre", titre));
    }
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    body["items"].as_array().unwrap()[0]["id"]
        .as_str()
        .expect("id du document créé")
        .to_string()
}

/// INSERT direct d'un type avec domaine métier — retourne son id.
async fn insert_type(ctx: &Ctx, code: &str, domain: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO document_types (id, code, libelle, applies_to, sort_order, domain, \
         retention_years) VALUES ($1, $2, $2, 'both', 60, $3, 3)",
    )
    .bind(&id)
    .bind(code)
    .bind(domain)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct type");
    id
}

/// INSERT direct d'un document actif avec text_content — retourne son id.
async fn insert_document(ctx: &Ctx, type_id: &str, text_content: Option<&str>) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, text_content) \
         VALUES ($1, $2, 'Document test', 'test.pdf', $3, 'application/pdf', 10, $4, 'tester', $5)",
    )
    .bind(&id)
    .bind(type_id)
    .bind(format!("bulk/{id}.pdf"))
    .bind("0".repeat(64))
    .bind(text_content)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct document");
    id
}

// ---------------------------------------------------------------------------
// GET /api/documents/search — proxification Meili à facettes (layer USER)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn search_injects_domain_filter() {
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "alice", &["rh"]).await;
    Mock::given(method("POST"))
        .and(path(SEARCH_ROUTE))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "hits": [{"id": "hit-1", "titre": "Contrat Dupont"}],
            "totalHits": 1,
            "facetDistribution": {"type_code": {"contrat": 1}},
            "page": 1,
            "hitsPerPage": 20,
        })))
        .mount(&ctx.server)
        .await;

    // `ext_kind=salarie` ajouté : pin du mapping Task 5 (param API
    // `ext_kind` → filtre Meili sur l'attribut indexé `ext_kind`).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/search?q=contrat&type_code=contrat&ext_kind=salarie&page=1&page_size=20",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    // Réponse mappée : items = hits, total = totalHits, facets =
    // facetDistribution, degraded = false (Review Focus : aucun 500).
    assert_eq!(body["items"][0]["id"], "hit-1", "{body}");
    assert_eq!(body["total"], 1);
    assert_eq!(body["facets"]["type_code"]["contrat"], 1);
    assert_eq!(body["degraded"], false);
    assert_eq!(body["page"], 1);
    assert_eq!(body["page_size"], 20);

    // Requête reçue par Meili : filtre domaine INJECTÉ SERVEUR + filtre
    // user, facets canoniques, pagination transmise.
    let searches = received_json(&ctx.server, "POST", SEARCH_ROUTE).await;
    assert_eq!(
        searches.len(),
        1,
        "une seule requête search : {:?}",
        searches
    );
    let sent = &searches[0];
    assert_eq!(sent["q"], "contrat", "{sent}");
    let filter = sent["filter"].as_str().expect("filter string");
    assert!(
        filter.contains("domain IN [\"rh\"]"),
        "habilitations injectées serveur : {filter}"
    );
    // Types « both » toujours visibles à tout utilisateur HABILITÉ (clause
    // canonique SQL miroir — gap adjacent C1 révélé par la recette réelle :
    // sans ce OR, contrat/avenant/justificatif (domain=both, seedés) sont
    // invisibles en /search pour tout user habilité).
    assert!(
        filter.contains("domain = \"both\""),
        "clause both toujours visible : {filter}"
    );
    assert!(
        filter.contains("type_code = \"contrat\""),
        "filtre user transmis : {filter}"
    );
    // Task 5 : le filtre cible l'attribut indexé `ext_kind` (identité
    // externe) — les attributs `kind`/`person_kind` n'existent plus.
    assert!(
        filter.contains("ext_kind = \"salarie\""),
        "filtre ext_kind transmis : {filter}"
    );
    let clauses: Vec<&str> = filter.split(" AND ").collect();
    assert!(
        clauses
            .iter()
            .all(|c| !c.starts_with("kind") && !c.contains("person_kind")),
        "les attributs kind/person_kind n'existent plus : {filter}"
    );
    // G2 : attributesToRetrieve — la recherche ne rapporcche JAMAIS
    // text_content (jusqu'à 2 Mo/doc × 20 hits inutiles côté front).
    let retrieved = sent["attributesToRetrieve"]
        .as_array()
        .expect("attributesToRetrieve");
    let names: Vec<&str> = retrieved.iter().filter_map(|v| v.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "id",
            "titre",
            "filename",
            "ext_id",
            "person_name",
            "ext_kind",
            "type_code",
            "type_libelle",
            "domain",
            "status",
            "date_debut",
            "date_fin",
            "retention_until",
            "created_at",
        ],
        "shape attributesToRetrieve exacte : {names:?}"
    );
    assert!(
        !names.contains(&"text_content"),
        "text_content JAMAIS rappatrié par /search : {names:?}"
    );
    // Task 4 (design 2026-11-30, revue builder Q2) : `metadata` est
    // CHERCHABLE mais JAMAIS rappatriée dans les hits (le panneau du
    // viewer passe par GET /documents/{id} — +8 Ko × 20 hits inutiles).
    assert!(
        !names.contains(&"metadata"),
        "metadata cherchable mais JAMAIS rappatriée par /search : {names:?}"
    );
    assert_eq!(
        sent["facets"],
        json!(["type_code", "domain", "status"]),
        "{sent}"
    );
    assert_eq!(sent["page"], 1, "{sent}");
    assert_eq!(sent["hitsPerPage"], 20, "{sent}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Snippets Meili (viewer PDF + zones détectées, Task 1) — highlight+crop
// transmis à Meili, _formatted.text_content mappé en `snippet`
// ---------------------------------------------------------------------------

/// Le body search porte les paramètres highlight/crop (occurrences balisées
/// `<mark>…</mark>`, extrait ~30 mots sur text_content) — la réponse Meili
/// suivra `_formatted` même sans `attributesToRetrieve` (spike 27/11).
#[tokio::test]
async fn search_sends_highlight_params() {
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "alice", &["rh"]).await;
    Mock::given(method("POST"))
        .and(path(SEARCH_ROUTE))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "hits": [{"id": "hit-1", "titre": "Contrat Dupont"}],
            "totalHits": 1,
            "facetDistribution": {"type_code": {"contrat": 1}},
            "page": 1,
            "hitsPerPage": 20,
        })))
        .mount(&ctx.server)
        .await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/search?q=dupont",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    // Paramètres highlight/crop transmis à Meili (spike 27/11 : crop
    // « text_content:30 » = extrait ~30 mots, balises littérales <mark>).
    let searches = received_json(&ctx.server, "POST", SEARCH_ROUTE).await;
    assert_eq!(
        searches.len(),
        1,
        "une seule requête search : {:?}",
        searches
    );
    let sent = &searches[0];
    assert_eq!(
        sent["attributesToHighlight"],
        json!(["text_content"]),
        "{sent}"
    );
    assert_eq!(
        sent["attributesToCrop"],
        json!(["text_content:30"]),
        "{sent}"
    );
    assert_eq!(sent["highlightPreTag"], json!("<mark>"), "{sent}");
    assert_eq!(sent["highlightPostTag"], json!("</mark>"), "{sent}");

    ctx.teardown().await;
}

/// Mapping de la réponse : `_formatted.text_content` (renvoyé par Meili même
/// sans retrieve — spike 27/11) devient `snippet` sur le hit ; `_formatted`
/// et `text_content` ne fuient JAMAIS dans les items (G2) ; un hit SANS
/// `_formatted` ne porte PAS de `snippet` (pas de fabrication de null).
#[tokio::test]
async fn search_maps_formatted_to_snippet() {
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "alice", &["rh"]).await;
    Mock::given(method("POST"))
        .and(path(SEARCH_ROUTE))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "hits": [
                {
                    "id": "hit-1",
                    "titre": "Contrat Dupont",
                    "_formatted": {
                        "text_content": "…contexte <mark>dupont</mark> suite…",
                    },
                },
                {"id": "hit-2", "titre": "Contrat Martin"},
            ],
            "totalHits": 2,
            "facetDistribution": {},
            "page": 1,
            "hitsPerPage": 20,
        })))
        .mount(&ctx.server)
        .await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/search?q=dupont",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    // Extrait cropé balisé porté tel quel par `snippet`.
    assert_eq!(
        body["items"][0]["snippet"], "…contexte <mark>dupont</mark> suite…",
        "{body}"
    );
    // G2 : `_formatted` ET `text_content` jamais présents dans les items.
    assert!(
        body["items"][0].get("_formatted").is_none(),
        "_formatted ne fuit pas : {body}"
    );
    assert!(
        body["items"][0].get("text_content").is_none(),
        "text_content ne fuit pas : {body}"
    );
    // Hit sans `_formatted` → PAS de snippet (le front teste sa présence).
    assert!(
        body["items"][1].get("snippet").is_none(),
        "pas de snippet fabriqué sans _formatted : {body}"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn search_empty_domains_short_circuits_without_meili() {
    let Some(ctx) = mount().await else { return };
    // alice n'a AUCUNE habilitation en base → Some([]) fail-closed :
    // réponse vide DIRECTE, SANS appel Meili (ruling 5 — cohérence B).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/search?q=contrat",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["items"], json!([]), "{body}");
    assert_eq!(body["total"], 0);
    assert_eq!(body["degraded"], false);
    assert_eq!(body["facets"], json!({}));
    assert!(
        received_json(&ctx.server, "POST", SEARCH_ROUTE)
            .await
            .is_empty(),
        "aucun appel Meili pour un utilisateur sans habilitation"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn search_degraded_fallback() {
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "alice", &["rh", "medicosocial"]).await;
    // Le dépôt (manager « chef ») est aussi cloisonné (fail-closed strict).
    grant_domains(&ctx.state.pool, "chef", &["rh", "medicosocial"]).await;
    let doc_id = upload_pdf(
        &ctx,
        b"%PDF-1.4 contrat dupont".to_vec(),
        Some("Contrat Dupont"),
    )
    .await;

    // Meili EN PANNE (500) : repli SQL dégradé — 200, jamais de 500.
    Mock::given(method("POST"))
        .and(path(SEARCH_ROUTE))
        .respond_with(ResponseTemplate::new(500))
        .mount(&ctx.server)
        .await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/search?q=dupont&status=actif",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["degraded"], true, "{body}");
    assert_eq!(body["total"], 1, "{body}");
    assert_eq!(body["items"][0]["id"], doc_id, "{body}");
    assert_eq!(body["items"][0]["titre"], "Contrat Dupont", "{body}");
    // Shape v1 (document_item) : search_status présent, stored_path absent.
    assert_eq!(body["items"][0]["search_status"], "pending", "{body}");
    assert!(body["items"][0].get("stored_path").is_none(), "{body}");
    assert_eq!(body["facets"], json!({}), "pas de facettes en SQL : {body}");
    assert_eq!(body["page"], 1);
    assert_eq!(body["page_size"], 20);

    ctx.teardown().await;
}

/// G3 (spec §10) : les filtres `domain=` / `ext_kind=` du /search sont
/// appliqués AUSSI par le repli SQL dégradé (`ListParams` partagés) —
/// intersection avec l'habilitation (un user rh demandant domain=medicosocial
/// → vide), ext_kind filtre l'identité externe liée.
#[tokio::test]
async fn search_degraded_fallback_applies_domain_and_ext_kind() {
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "alice", &["rh"]).await;
    // Seed SQL : un type rh, un type Social ; un document rh sur identité
    // salarié, un document both sur identité client, un document Social.
    let med_type = {
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO document_types (id, code, libelle, applies_to, sort_order, domain) \
             VALUES ($1, 'med-fallback', 'Médico', 'both', 70, 'medicosocial')",
        )
        .bind(&id)
        .execute(&ctx.state.pool)
        .await
        .expect("INSERT type");
        id
    };
    let doc_rh = insert_document(&ctx, SEED_CONTRAT, Some("texte contrat")).await;
    sqlx::query(
        "UPDATE documents SET ext_source = 'philia', ext_kind = 'salarie', ext_id = '202', \
         ext_nom = 'Martin', ext_prenom = 'Claire' WHERE id = $1",
    )
    .bind(&doc_rh)
    .execute(&ctx.state.pool)
    .await
    .expect("identité salarié");
    let doc_med = insert_document(&ctx, &med_type, Some("texte médical")).await;
    sqlx::query(
        "UPDATE documents SET ext_source = 'philia', ext_kind = 'client', ext_id = '101', \
         ext_nom = 'Dupont', ext_prenom = 'Eve' WHERE id = $1",
    )
    .bind(&doc_med)
    .execute(&ctx.state.pool)
    .await
    .expect("identité client");

    // Meili EN PANNE (500) → repli SQL dégradé sur toutes les requêtes.
    Mock::given(method("POST"))
        .and(path(SEARCH_ROUTE))
        .respond_with(ResponseTemplate::new(500))
        .mount(&ctx.server)
        .await;

    // domain=both (type contrat) en user rh → le contrat salarié seul
    // (l'intersect habilitation laisse passer both + rh).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/search?domain=both",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["degraded"], true, "{body}");
    assert_eq!(body["total"], 1, "{body}");
    assert_eq!(body["items"][0]["id"], doc_rh, "{body}");

    // ext_kind=salarie → l'identité salarié seule (le contrat).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/search?ext_kind=salarie",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["total"], 1, "{body}");
    assert_eq!(body["items"][0]["id"], doc_rh, "{body}");

    // domain=medicosocial en user rh → vide (habilitation intersectée).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/search?domain=medicosocial",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["total"], 0, "habilitation intersectée : {body}");

    // domain=medicosocial en admin (bypass) → le document Social seul.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/search?domain=medicosocial",
            Some(&ctx.admin),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["total"], 1, "{body}");
    assert_eq!(body["items"][0]["id"], doc_med, "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 5 — filtre Meili ext_kind/ext_id : transmis tel quel (valeurs
// échappées) aux clauses du body
// ---------------------------------------------------------------------------

#[tokio::test]
async fn search_meili_filters_ext_kind() {
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "alice", &["rh", "medicosocial"]).await;
    Mock::given(method("POST"))
        .and(path(SEARCH_ROUTE))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "hits": [], "totalHits": 0, "facetDistribution": {},
        })))
        .mount(&ctx.server)
        .await;

    let (status, _) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/search?ext_kind=salarie&ext_id=202",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200);

    // Le filtre transmis à Meili porte les DEUX clauses ext (identité
    // externe) en plus du domaine injecté serveur.
    let searches = received_json(&ctx.server, "POST", SEARCH_ROUTE).await;
    assert_eq!(searches.len(), 1, "{searches:?}");
    let filter = searches[0]["filter"].as_str().expect("filter string");
    assert!(
        filter.contains("ext_kind = \"salarie\""),
        "filtre ext_kind transmis : {filter}"
    );
    assert!(
        filter.contains("ext_id = \"202\""),
        "filtre ext_id transmis : {filter}"
    );
    assert!(
        !filter.contains("person_id") && !filter.contains("\"kind\""),
        "les filtres person_id/kind n'existent plus : {filter}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Sync worker — extract → INSERT jobs(sync) → push Meili
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sync_pushes_meili_doc() {
    if !has_bin("pdftotext") {
        eprintln!("⏭️ SKIP sync Meili : pdftotext absent de l'hôte (extraction réelle requise)");
        return;
    }
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "chef", &["rh", "medicosocial"]).await;
    Mock::given(method("POST"))
        .and(path(DOCS_ROUTE))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"taskUid": 1})))
        .mount(&ctx.server)
        .await;

    let doc_id = upload_pdf(
        &ctx,
        minimal_pdf("Contrat de maintenance Dupont ref GEDTEST2026"),
        Some("Contrat Dupont"),
    )
    .await;

    // Run manuel de la boucle #1 : le job `extract` (créé à l'upload) est
    // traité → texte indexé + INSERT jobs(sync) en fin d'extraction.
    assert!(run_once(&ctx.state, &ctx.ged).await, "job extract claimé");
    let (search_status, text): (String, Option<String>) =
        sqlx::query_as("SELECT search_status, text_content FROM documents WHERE id = $1")
            .bind(&doc_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture document");
    assert_eq!(search_status, "indexed", "{search_status}");
    assert!(
        text.as_deref().unwrap_or_default().contains("GEDTEST2026"),
        "texte extrait en base"
    );

    // Run manuel #1bis : le job `identity` (enfilé par l'extract AVANT le
    // sync, design 2026-12-02) tourne — aucune fiche `persons` semée →
    // Nothing, aucun job supplémentaire (le push reste unique).
    assert!(
        run_once(&ctx.state, &ctx.ged).await,
        "job identity claimé (no-op)"
    );

    // Run manuel #2 : le job `sync` → push Meili du document complet.
    assert!(run_once(&ctx.state, &ctx.ged).await, "job sync claimé");
    let pushes = received_json(&ctx.server, "POST", DOCS_ROUTE).await;
    assert_eq!(pushes.len(), 1, "exactement un push : {pushes:?}");
    let docs = pushes[0].as_array().expect("push = tableau de docs");
    assert_eq!(docs.len(), 1, "un document par sync : {docs:?}");
    let pushed = &docs[0];
    assert_eq!(pushed["id"], doc_id, "{pushed}");
    assert_eq!(pushed["titre"], "Contrat Dupont", "{pushed}");
    assert_eq!(pushed["type_code"], "contrat", "{pushed}");
    // Champ d'habilitation indexé sous « domain » (C1) : c'est le nom
    // attendu par le filtre serveur (`domain IN [...]`) et la facette front
    // (`facets?.domain`) — « type_domain » n'existe plus dans l'index.
    assert_eq!(pushed["domain"], "both", "{pushed}");
    assert_eq!(pushed["status"], "actif", "{pushed}");
    // Task 5 : les attributs indexés de l'identité sont `ext_kind`/`ext_id`
    // (l'ancien `kind` n'existe plus) — document général → null.
    assert_eq!(pushed["ext_kind"], Value::Null, "{pushed}");
    assert_eq!(pushed["ext_id"], Value::Null, "{pushed}");
    assert!(
        pushed.get("kind").is_none() && pushed.get("person_id").is_none(),
        "les attributs kind/person_id n'existent plus : {pushed}"
    );
    assert_eq!(pushed["person_name"], "", "{pushed}");
    assert!(
        pushed["text_content"]
            .as_str()
            .unwrap_or_default()
            .contains("GEDTEST2026"),
        "text_content poussé : {pushed}"
    );

    // Les TROIS jobs sont 'done' : extract (design 2026-12-02 : + job
    // `identity` enfilé par l'extract — aucune fiche semée → Nothing) +
    // sync.
    let (states): Vec<(String,)> = sqlx::query_as("SELECT state FROM jobs ORDER BY created_at")
        .fetch_all(&ctx.state.pool)
        .await
        .expect("lecture jobs");
    assert_eq!(states.len(), 3, "extract + identity + sync");
    assert!(states.iter().all(|(s,)| s == "done"), "{states:?}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// POST /api/admin/search/reindex — rebuild complet (ADMIN)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reindex_endpoint() {
    let Some(ctx) = mount().await else { return };
    // 1005 documents en UNE requête (generate_series) → 3 lots de 500.
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by) \
         SELECT md5(g::text), $1, 'Doc ' || g, 'doc' || g || '.pdf', \
         'bulk/' || g || '.pdf', 'application/pdf', 10, md5('x' || g), 'tester' \
         FROM generate_series(1, 1005) g",
    )
    .bind(SEED_CONTRAT)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT bulk documents");
    Mock::given(method("POST"))
        .and(path(DOCS_ROUTE))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"taskUid": 2})))
        .mount(&ctx.server)
        .await;
    // Wipe préalable (review finale I2) : le rebuild purge l'index avant
    // de re-pousser — mock requis sinon la purge serait une panne (500).
    Mock::given(method("DELETE"))
        .and(path(DOCS_ROUTE))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({ "taskUid": 3 })))
        .mount(&ctx.server)
        .await;

    let (status, body) = serve(
        ctx.router.clone(),
        request("POST", "/api/admin/search/reindex", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["message"], "1005 documents réindexés", "{body}");

    // Wipe reçu UNE fois (spec v2 §7 : « vide l'index puis re-push »).
    assert_eq!(
        received_count(&ctx.server, "DELETE", DOCS_ROUTE).await,
        1,
        "wipe de l'index au rebuild (I2)"
    );

    // Settings appliqués AVANT le push (facettes/filtres connus de Meili) —
    // PATCH (v1.13.3), miroir ensure_settings.
    assert!(
        !received_json(&ctx.server, "PATCH", "/indexes/documents/settings")
            .await
            .is_empty(),
        "ensure_settings appelée au rebuild"
    );
    // Lots de 500 : 500 + 500 + 5.
    let pushes = received_json(&ctx.server, "POST", DOCS_ROUTE).await;
    let mut sizes: Vec<usize> = pushes
        .iter()
        .filter_map(|p| p.as_array().map(|docs| docs.len()))
        .collect();
    sizes.sort_unstable();
    assert_eq!(sizes, vec![5, 500, 500], "lots de 500 : {sizes:?}");

    // user ≠ ADMIN → 403 (byte-exact hub-client via route_layer).
    let (status, _) = serve(
        ctx.router.clone(),
        request("POST", "/api/admin/search/reindex", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 403);

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// DELETE document — retrait de l'index best-effort (ruling 7)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delete_removes_from_index() {
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "chef", &["rh", "medicosocial"]).await;
    let doc_id = upload_pdf(
        &ctx,
        b"%PDF-1.4 contrat".to_vec(),
        Some("Contrat à supprimer"),
    )
    .await;

    let index_route = format!("/indexes/documents/documents/{doc_id}");
    Mock::given(method("DELETE"))
        .and(path(&index_route))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"taskUid": 3})))
        .mount(&ctx.server)
        .await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["message"], "Document supprimé", "{body}");

    let deletions = received_count(&ctx.server, "DELETE", &index_route).await;
    assert_eq!(
        deletions, 1,
        "retrait de l'index reçu (best-effort) : {deletions}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// GET /api/documents/{id} — détail + aperçu text_content (ruling 6)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn document_detail_shows_truncated_text() {
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "alice", &["rh"]).await;
    // 10 050 caractères en base → l'aperçu DOIT être tronqué à 10 000.
    let doc_id = insert_document(&ctx, SEED_CONTRAT, Some(&"x".repeat(10_050))).await;
    sqlx::query("UPDATE documents SET search_status = 'indexed' WHERE id = $1")
        .bind(&doc_id)
        .execute(&ctx.state.pool)
        .await
        .expect("search_status indexed");

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let preview = body["text_content"].as_str().expect("aperçu text_content");
    assert_eq!(
        preview.chars().count(),
        10_000,
        "tronqué à 10 000 caractères"
    );
    // Le texte COMPLET reste en base (source de vérité, spec v2 §7).
    let (full,): (String,) = sqlx::query_as("SELECT text_content FROM documents WHERE id = $1")
        .bind(&doc_id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("texte complet");
    assert_eq!(full.chars().count(), 10_050, "base intacte");
    assert_eq!(body["search_status"], "indexed", "{body}");
    assert_eq!(body["titre"], "Document test", "{body}");
    assert!(
        body.get("stored_path").is_none(),
        "stored_path jamais exposé : {body}"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn document_detail_forbidden_outside_domain() {
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "alice", &["rh"]).await;
    let type_id = insert_type(&ctx, "medsoc-detail", "medicosocial").await;
    let doc_id = insert_document(&ctx, &type_id, Some("dossier médico")).await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["detail"], "Domaine non habilité", "{body}");

    ctx.teardown().await;
}

#[tokio::test]
async fn document_detail_not_found() {
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "alice", &["rh", "medicosocial"]).await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{}", uuid::Uuid::new_v4()),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["detail"], "Document introuvable", "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// GET /api/admin/purge-log — journal RGPD paginé (ADMIN)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn purge_log_endpoint_paginates() {
    let Some(ctx) = mount().await else { return };
    for index in 1..=3 {
        sqlx::query(
            "INSERT INTO purge_log (id, document_id, titre, filename, sha256, details) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(format!("Purgé {index}"))
        .bind(format!("purge-{index}.pdf"))
        .bind("0".repeat(64))
        .bind(json!({"reason": "retention_expired"}))
        .execute(&ctx.state.pool)
        .await
        .expect("INSERT purge_log");
    }

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/admin/purge-log?page=1&page_size=2",
            Some(&ctx.admin),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["total"], 3, "{body}");
    assert_eq!(body["page"], 1);
    assert_eq!(body["page_size"], 2);
    assert_eq!(body["items"].as_array().map(Vec::len), Some(2), "{body}");
    assert_eq!(
        body["items"][0]["details"]["reason"], "retention_expired",
        "{body}"
    );
    assert!(
        body["items"][0].get("stored_path").is_none(),
        "stored_path jamais exposé"
    );

    // user ≠ ADMIN → 403.
    let (status, _) = serve(
        ctx.router.clone(),
        request("GET", "/api/admin/purge-log", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 403);

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Pin d'intégration C1 (review finale) — attributs filtrables présents
// dans le document poussé
// ---------------------------------------------------------------------------

/// Le document poussé vers Meili ([`meili_doc_json`]) doit porter CHAQUE
/// attribut déclaré filtrable ([`FILTERABLE_ATTRIBUTES`] — source partagée
/// avec `ensure_settings`). Sinon Meili accepte la recherche (200) mais le
/// filtre d'habilitation `domain` et les facettes `type_code`/`status`
/// n'ont AUCUNE valeur à matcher → réponse vide pour tout utilisateur
/// habilité, sans erreur (le Critical C1 de la review finale : couture
/// inter-modules settings ↔ shape du document). Test pur (doc construit en
/// mémoire) : aucune DB/Meili requis, jamais skip.
#[test]
fn pushed_doc_exposes_all_filterable_attributes() {
    let row = doc_row(None);
    let doc = meili_doc_json(&row, Some("texte extrait"));
    for attribute in FILTERABLE_ATTRIBUTES {
        assert!(
            doc.get(*attribute).is_some(),
            "attribut filtrable « {attribute} » absent du doc poussé — le filtre/facette ne matchera jamais rien (C1) : {doc}"
        );
    }
    // Chaque attribut filtrable est alimenté avec sa valeur attendue :
    assert_eq!(
        doc["domain"], "rh",
        "habilitation portée par « domain » : {doc}"
    );
    assert_eq!(doc["type_code"], "contrat", "{doc}");
    assert_eq!(doc["status"], "actif", "{doc}");
    // Task 5 : l'identité externe est indexée sous ext_kind/ext_id —
    // person_name concaténé (recherche nominative).
    assert_eq!(doc["ext_kind"], "client", "{doc}");
    assert_eq!(doc["ext_id"], "201", "{doc}");
    assert_eq!(doc["person_name"], "DUPONT Eve", "{doc}");
    assert!(
        doc.get("kind").is_none() && doc.get("person_id").is_none(),
        "les attributs kind/person_id n'existent plus : {doc}"
    );
    // Task 4 (design 2026-11-30) : metadata ABSENT du doc → poussé `null`
    // (attribut présent pour le searchable, sans valeur à indexer).
    assert!(doc["metadata"].is_null(), "metadata null poussée : {doc}");
}

/// Row de référence du pin — helper partagé (paramètre : metadata).
fn doc_row(metadata: Option<Value>) -> DocumentRow {
    DocumentRow {
        id: "d1".to_string(),
        type_id: Some("t1".to_string()),
        titre: "Titre".to_string(),
        filename: "fichier.pdf".to_string(),
        stored_path: "client/201/contrat/2026/11/d1.pdf".to_string(),
        mime_type: Some("application/pdf".to_string()),
        size_bytes: 12,
        sha256: "0".repeat(64),
        status: "actif".to_string(),
        date_debut: NaiveDate::from_ymd_opt(2026, 1, 1),
        date_fin: NaiveDate::from_ymd_opt(2026, 12, 31),
        notes: None,
        uploaded_by: "chef".to_string(),
        deleted_at: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        search_status: "indexed".to_string(),
        retention_until: NaiveDate::from_ymd_opt(2031, 1, 1),
        metadata,
        ext_source: Some("philia".to_string()),
        ext_kind: Some("client".to_string()),
        ext_id: Some("201".to_string()),
        ext_nom: Some("DUPONT".to_string()),
        ext_prenom: Some("Eve".to_string()),
        type_code: Some("contrat".to_string()),
        type_libelle: Some("Contrat".to_string()),
        type_domain: Some("rh".to_string()),
        ai_suggested: false,
        ai_meta_keys: serde_json::json!([]),
        ai_meta_suggested: false,
        ai_opt_out: false,
        source_app: None,
    }
}

/// Task 4 (design 2026-11-30) : le doc poussé porte `metadata` ENTIÈRE —
/// c'est elle qui rend les valeurs extraites (fournisseur, référence,
/// montant…) cherchables (« ACME » trouve la facture). L'objet est indexé
/// tel quel : Meili aplatit les clés imbriquées, aucun couplage au schéma
/// des types.
#[test]
fn pushed_doc_carries_metadata_for_search() {
    let doc = meili_doc_json(
        &doc_row(Some(json!({"fournisseur": "ACME", "montant": 1250}))),
        Some("texte extrait"),
    );
    assert_eq!(doc["metadata"]["fournisseur"], "ACME", "{doc}");
    assert_eq!(doc["metadata"]["montant"], 1250, "{doc}");
}

/// Task 4 (design 2026-11-30, revue builder Q1/Q2) : pin du PATCH settings
/// de `ensure_settings` — `searchableAttributes` inclut `metadata` (la
/// recherche traverse les métadonnées), `filterableAttributes`/`sortable`
/// INCHANGÉS (choix utilisateur : recherche globale, pas de facettes).
#[tokio::test]
async fn index_settings_pin_metadata_searchable() {
    let Some(ctx) = mount().await else { return };
    let client = MeiliClient::from_settings(&ctx.ged);
    client
        .ensure_settings()
        .await
        .expect("ensure_settings (mock Meili)");

    let body = received_json(&ctx.server, "PATCH", "/indexes/documents/settings")
        .await
        .pop()
        .expect("PATCH settings capturé");
    assert_eq!(
        body["searchableAttributes"],
        json!([
            "titre",
            "filename",
            "person_name",
            "text_content",
            "metadata"
        ]),
        "searchableAttributes exactes : {body}"
    );
    assert_eq!(
        body["filterableAttributes"],
        json!(FILTERABLE_ATTRIBUTES),
        "filterables INCHANGÉS (source unique) : {body}"
    );
    assert_eq!(
        body["sortableAttributes"],
        json!(["created_at", "date_fin"]),
        "sortables inchangés : {body}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Rebuild admin avec wipe préalable (review finale I2, spec v2 §7)
// ---------------------------------------------------------------------------

/// Rebuild avec WIPE de l'index : un document soft-deleté pendant une panne
/// Meili n'a JAMAIS vu son DELETE délivré — l'entrée obsolète resterait
/// indexée pour toujours (hit dont le download 404), le push seul ne
/// faisant qu'UPSERT les actifs. Piné : le wipe (DELETE sur la route
/// documents) est reçu AVANT les pushes (enregistreur ordonné), et les
/// lots poussés ne contiennent que le document actif.
#[tokio::test]
async fn admin_reindex_wipes_stale_entries() {
    let Some(ctx) = mount().await else { return };
    let active = insert_document(&ctx, SEED_CONTRAT, Some("texte actif")).await;
    let stale = insert_document(&ctx, SEED_CONTRAT, Some("texte supprimé")).await;
    // « Supprimé pendant une panne Meili » : le DELETE unitaire n'a jamais
    // atteint l'index — seule la ligne SQL est soft-deletée.
    sqlx::query("UPDATE documents SET deleted_at = NOW() WHERE id = $1")
        .bind(&stale)
        .execute(&ctx.state.pool)
        .await
        .expect("soft delete direct");

    // Enregistreur ORDONNÉ : le wipe doit précéder les pushes (sinon le
    // re-push réindexerait sur un index jamais purgé de ses obsolètes).
    let order: Arc<std::sync::Mutex<Vec<&'static str>>> = Default::default();
    let wipe_log = order.clone();
    Mock::given(method("DELETE"))
        .and(path(DOCS_ROUTE))
        .respond_with(move |_: &_| {
            wipe_log.lock().expect("lock wipe").push("wipe");
            ResponseTemplate::new(202).set_body_json(json!({ "taskUid": 9 }))
        })
        .mount(&ctx.server)
        .await;
    let push_log = order.clone();
    Mock::given(method("POST"))
        .and(path(DOCS_ROUTE))
        .respond_with(move |_: &_| {
            push_log.lock().expect("lock push").push("push");
            ResponseTemplate::new(202).set_body_json(json!({ "taskUid": 10 }))
        })
        .mount(&ctx.server)
        .await;

    let (status, body) = serve(
        ctx.router.clone(),
        request("POST", "/api/admin/search/reindex", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["message"], "1 documents réindexés", "{body}");

    assert_eq!(
        *order.lock().expect("lock order"),
        vec!["wipe", "push"],
        "wipe AVANT push (I2)"
    );
    // Lots poussés : SEUL le document actif — l'entrée obsolète est
    // éliminée par le wipe, jamais re-poussée.
    let pushes = received_json(&ctx.server, "POST", DOCS_ROUTE).await;
    let pushed_ids: Vec<String> = pushes
        .iter()
        .flat_map(|batch| batch.as_array().cloned().unwrap_or_default())
        .filter_map(|doc| doc["id"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        pushed_ids,
        vec![active],
        "seul l'actif est re-poussé (l'obsolète sort par le wipe) : {pushed_ids:?}"
    );

    ctx.teardown().await;
}
