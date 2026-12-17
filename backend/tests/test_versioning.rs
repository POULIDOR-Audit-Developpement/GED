// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests versioning chaîné des documents (Task 8, plan 2026-11-22-ged-am-v2)
//! — spec v2 §8 (chaînage non destructif `parent_document_id`).
//!
//! Pinés (Review Focus 4 du plan + ruling contrôleur) :
//! - avenant chaîné à un contrat → 201, `GET /api/documents/{id}/versions`
//!   → 2 `DocumentItem` par `created_at` ASC + `root_id` = contrat ;
//! - parent inexistant OU soft-deleted → 422 « Document parent
//!   indisponible » (message unifié G15 — pas d'oracle d'existence) ;
//! - garde anti-cycle DÉFENSIVE (spec §8, ceinture de sécurité sur base
//!   altérée) : chaîne cyclique → 422 « Cycle de versions détecté », la
//!   remontée récursive est plafonnée à 100 (jamais de boucle infinie) ;
//! - chaîne de 3 docs → /versions renvoie 3 items ; chaîne > 100 (base
//!   altérée) → réponse immédiate plafonnée, jamais de hang ;
//! - cloisonnement : un user `rh` ne voit PAS un document `medicosocial`
//!   de la chaîne (filtré, clause canonique), admin voit tout.
//!
//! PostgreSQL réel jetable via `HUB_TEST_DATABASE_URL` (skip gracieux sans).

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{
    app_router, apply_app_migrations, file_part, fresh_pool, grant_domains, multipart_request,
    request, serve, setup_test_db, state_with_jwks, teardown_db, test_config, text_part,
};
use rsa::RsaPrivateKey;
use serde_json::{json, Value};
use wiremock::MockServer;

use hub_client::state::AppState;

/// id du type seedé `contrat` (both) — migration 001 (seed 002 : domain
/// `both`, rétention 5 ans).
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

/// id du type seedé `avenant` (both) — migration 001.
const SEED_AVENANT: &str = "ed7fe83d-0bc0-46da-9141-58f978dd0c1e";

/// Garde-fou anti-hang des tests (la garantie « jamais de boucle infinie »
/// doit se voir en échec de test, pas en suite bloquée).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Contexte de test : router + state + tokens + DB jetable.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    key: RsaPrivateKey,
    admin: String,
    manager: String,
    user: String,
    db_name: String,
}

impl Ctx {
    /// Token d'un sub/rôle arbitraire (habilitations en BASE via
    /// `grant_domains`).
    fn token_for(&self, sub: &str, role: &str) -> String {
        common::token_for(&self.key, sub, role)
    }

    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// Montage complet : DB jetable + JWKS wiremock + UPLOADS_DIR tempdir +
/// router de l'app (miroir test_domain_scope). `None` → DB absente (skip).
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
    let admin = common::token_for(&key, "root", "admin");
    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    // Fixtures v1 : visibilité complète (habilitations en BASE) pour les
    // subs manager/user ; tokens admin inchangés (bypass).
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    Some(Ctx {
        router: app_router(state.clone()),
        state,
        key,
        admin,
        manager,
        user,
        db_name: db.name,
    })
}

/// Upload d'un document unique avec parent de versioning optionnel —
/// retourne (status, body).
async fn upload_doc(
    ctx: &Ctx,
    token: &str,
    type_id: &str,
    filename: &str,
    bytes: &[u8],
    parent_id: Option<&str>,
) -> (axum::http::StatusCode, Value) {
    let mut parts: Vec<common::MpPart> = vec![
        file_part("files", filename, "application/pdf", bytes.to_vec()),
        text_part("type_id", type_id),
    ];
    if let Some(pid) = parent_id {
        parts.push(text_part("parent_document_id", pid));
    }
    serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(token), &parts),
    )
    .await
}

/// GET /api/documents/{id}/versions sous garde anti-hang.
async fn versions_of(ctx: &Ctx, token: &str, doc_id: &str) -> (axum::http::StatusCode, Value) {
    let req = request(
        "GET",
        &format!("/api/documents/{doc_id}/versions"),
        Some(token),
        None,
    );
    tokio::time::timeout(REQUEST_TIMEOUT, serve(ctx.router.clone(), req))
        .await
        .expect("GET /versions rendu (jamais de hang)")
}

/// INSERT direct d'un maillon de chaîne (base « altérée » contrôlée :
/// chaînes profondes > cap et cycles impossibles via l'API) — retourne id.
async fn insert_chain_doc(ctx: &Ctx, parent_id: Option<&str>, type_id: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    // sha256 CHAR(64) unique par maillon (uuid simple ×2 — la colonne n'a
    // pas d'unicité mais chaque INSERT reste réaliste).
    let half = uuid::Uuid::new_v4().simple().to_string();
    let sha = format!("{half}{half}");
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, size_bytes, \
         sha256, status, uploaded_by, parent_document_id) \
         VALUES ($1, $2, 'maillon', 'maillon.pdf', $3, 3, $4, 'actif', 'tester', $5)",
    )
    .bind(&id)
    .bind(type_id)
    .bind(format!("direct/{id}.pdf"))
    .bind(sha)
    .bind(parent_id)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct maillon");
    id
}

/// INSERT direct d'un type avec domaine métier (miroir test_domain_scope).
async fn insert_type(ctx: &Ctx, code: &str, domain: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO document_types (id, code, libelle, applies_to, sort_order, domain) \
         VALUES ($1, $2, $2, 'both', 50, $3)",
    )
    .bind(&id)
    .bind(code)
    .bind(domain)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct type");
    id
}

// ---------------------------------------------------------------------------
// Chaînage nominal : avenant → contrat, /versions ordonné + root_id
// ---------------------------------------------------------------------------

#[tokio::test]
async fn avenant_chained_to_contrat() {
    let Some(ctx) = mount().await else { return };

    // 1. Upload du contrat (racine, sans parent) → 201.
    let (status, body) = upload_doc(
        &ctx,
        &ctx.manager,
        SEED_CONTRAT,
        "contrat.pdf",
        b"contrat-v1",
        None,
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let contrat_id = body["items"][0]["id"]
        .as_str()
        .expect("id contrat")
        .to_string();

    // Timestamps DISTINCTS garantis (tri created_at ASC déterministe).
    tokio::time::sleep(Duration::from_millis(5)).await;

    // 2. Upload de l'avenant chaîné (parent_document_id = contrat) → 201.
    let (status, body) = upload_doc(
        &ctx,
        &ctx.manager,
        SEED_AVENANT,
        "avenant.pdf",
        b"avenant-v2",
        Some(&contrat_id),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let avenant_id = body["items"][0]["id"]
        .as_str()
        .expect("id avenant")
        .to_string();
    assert!(
        body[0].get("stored_path").is_none(),
        "stored_path jamais exposé : {body}"
    );

    // 3. GET /versions sur le contrat → 2 items par created_at ASC,
    //    root_id = contrat. Layer USER (token user alice).
    let (status, body) = versions_of(&ctx, &ctx.user, &contrat_id).await;
    assert_eq!(status, 200, "{body}");
    let items = body["items"].as_array().expect("items tableau");
    assert_eq!(items.len(), 2, "{body}");
    assert_eq!(body["root_id"], json!(contrat_id), "{body}");
    assert_eq!(
        items[0]["id"],
        json!(contrat_id),
        "item 1 = contrat : {body}"
    );
    assert_eq!(
        items[1]["id"],
        json!(avenant_id),
        "item 2 = avenant : {body}"
    );
    assert!(
        items[0]["created_at"].as_str().unwrap_or_default()
            <= items[1]["created_at"].as_str().unwrap_or_default(),
        "items par created_at ASC : {body}"
    );

    // 4. Même chaîne vue depuis l'avenant (remontée au root) — même réponse.
    let (status, body) = versions_of(&ctx, &ctx.user, &avenant_id).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["root_id"], json!(contrat_id), "{body}");
    assert_eq!(body["items"].as_array().expect("items").len(), 2, "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Validations parent → 422
// ---------------------------------------------------------------------------

#[tokio::test]
async fn parent_not_found_422() {
    let Some(ctx) = mount().await else { return };

    let ghost = uuid::Uuid::new_v4().to_string();
    let (status, body) = upload_doc(
        &ctx,
        &ctx.manager,
        SEED_CONTRAT,
        "orphan.pdf",
        b"orphan",
        Some(&ghost),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    // G15 : message unifié « indisponible » — pas d'oracle d'existence
    // (le 422 ne révèle PAS si l'id existe soft-deleté ou pas du tout).
    assert_eq!(
        body["detail"],
        json!("Document parent indisponible"),
        "{body}"
    );

    // Rien écrit : la liste est vide (shape keyset — plus de `total`).
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.manager), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["items"].as_array().expect("items présents").len(),
        0,
        "aucun document écrit : {body}"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn parent_deleted_422() {
    let Some(ctx) = mount().await else { return };

    // Upload d'un contrat puis soft delete.
    let (status, body) =
        upload_doc(&ctx, &ctx.manager, SEED_CONTRAT, "gone.pdf", b"gone", None).await;
    assert_eq!(status, 201, "{body}");
    let gone_id = body["items"][0]["id"].as_str().expect("id").to_string();
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{gone_id}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    // Chaînage vers un parent soft-deleted → 422 (pas 404 : la ligne
    // existe mais est supprimée).
    let (status, body) = upload_doc(
        &ctx,
        &ctx.manager,
        SEED_AVENANT,
        "avenant.pdf",
        b"avenant",
        Some(&gone_id),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    // G15 : même message que le parent inexistant — oracle fermé.
    assert_eq!(
        body["detail"],
        json!("Document parent indisponible"),
        "{body}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Garde anti-cycle défensive + cap de profondeur (jamais de hang)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn versions_no_hang_capped() {
    let Some(ctx) = mount().await else { return };

    // 1. Chaîne nominale de 3 docs (contrat ← avenant ← avenant) → 3 items.
    let (status, body) = upload_doc(&ctx, &ctx.manager, SEED_CONTRAT, "a.pdf", b"a1", None).await;
    assert_eq!(status, 201, "{body}");
    let root = body["items"][0]["id"].as_str().expect("id").to_string();
    tokio::time::sleep(Duration::from_millis(5)).await;
    let (status, body) = upload_doc(
        &ctx,
        &ctx.manager,
        SEED_AVENANT,
        "b.pdf",
        b"b1",
        Some(&root),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    tokio::time::sleep(Duration::from_millis(5)).await;
    let (status, body) = upload_doc(
        &ctx,
        &ctx.manager,
        SEED_AVENANT,
        "c.pdf",
        b"c1",
        Some(body["items"][0]["id"].as_str().expect("id")),
    )
    .await;
    assert_eq!(status, 201, "{body}");

    let (status, body) = versions_of(&ctx, &ctx.user, &root).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["items"].as_array().expect("items").len(),
        3,
        "chaîne complète : {body}"
    );
    assert_eq!(body["root_id"], json!(root), "{body}");

    // 2. Chaîne ALTERÉE de 105 maillons (INSERT direct, > cap 100) : la
    //    remontée s'arrête au cap — réponse IMMÉDIATE (timeout de garde
    //    ci-dessus), root = maillon à la profondeur 100, items = sa
    //    sous-chaîne (100 docs visibles).
    let mut prev: Option<String> = None;
    let mut nodes = Vec::new();
    for _ in 0..105 {
        let id = insert_chain_doc(&ctx, prev.as_deref(), SEED_CONTRAT).await;
        nodes.push(id.clone());
        prev = Some(id);
    }
    let tail = &nodes[104]; // N105
    let capped_root = &nodes[5]; // N6 = profondeur 100 depuis la queue
    let (status, body) = versions_of(&ctx, &ctx.admin, tail).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["root_id"], json!(capped_root), "{body}");
    assert_eq!(
        body["items"].as_array().expect("items").len(),
        100,
        "cap 100 appliqué sans hang : {body}"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn cycle_guard_422() {
    let Some(ctx) = mount().await else { return };

    // Contrat + avenant chaîné (nominal), puis altération SQL en cycle
    // A→B→A (impossible via l'API insert-only — garde défensive spec §8).
    let (status, body) =
        upload_doc(&ctx, &ctx.manager, SEED_CONTRAT, "a.pdf", b"cycle-a", None).await;
    assert_eq!(status, 201, "{body}");
    let a = body["items"][0]["id"].as_str().expect("id").to_string();
    let (status, body) = upload_doc(
        &ctx,
        &ctx.manager,
        SEED_AVENANT,
        "b.pdf",
        b"cycle-b",
        Some(&a),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let b = body["items"][0]["id"].as_str().expect("id").to_string();
    sqlx::query("UPDATE documents SET parent_document_id = $2 WHERE id = $1")
        .bind(&a)
        .bind(&b)
        .execute(&ctx.state.pool)
        .await
        .expect("altération cycle");

    // Dépôt chaîné vers le doc cyclé → 422 prompt (la remontée plafonnée à
    // 100 détecte le « cap atteint »), RIEN écrit.
    let (status, body) = upload_doc(
        &ctx,
        &ctx.manager,
        SEED_AVENANT,
        "c.pdf",
        b"cycle-c",
        Some(&a),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["detail"], json!("Cycle de versions détecté"), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Cloisonnement : /versions filtré par habilitations (clause canonique)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn versions_filtered_by_domain() {
    let Some(ctx) = mount().await else { return };

    // Chaîne mixte : contrat (both) ← document Social (type dédié).
    let medico_type = insert_type(&ctx, "dossier-med", "medicosocial").await;
    let (status, body) = upload_doc(
        &ctx,
        &ctx.admin,
        SEED_CONTRAT,
        "contrat.pdf",
        b"mix-1",
        None,
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let contrat = body["items"][0]["id"].as_str().expect("id").to_string();
    tokio::time::sleep(Duration::from_millis(5)).await;
    let (status, body) = upload_doc(
        &ctx,
        &ctx.admin,
        &medico_type,
        "medical.pdf",
        b"mix-2",
        Some(&contrat),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let medical = body["items"][0]["id"].as_str().expect("id").to_string();

    // User habilité rh UNIQUEMENT : depuis le contrat (both, visible), le
    // maillon medicosocial est FILTRÉ (clause canonique) → 1 item.
    let rh_user = ctx.token_for("u-rh", "user");
    grant_domains(&ctx.state.pool, "u-rh", &["rh"]).await;
    let (status, body) = versions_of(&ctx, &rh_user, &contrat).await;
    assert_eq!(status, 200, "{body}");
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "maillon medico filtré : {body}");
    assert_eq!(items[0]["id"], json!(contrat), "{body}");
    assert_eq!(body["root_id"], json!(contrat), "{body}");

    // Le même user vise DIRECTEMENT le maillon medico → 403 (garde
    // ensure_document_allowed, miroir download).
    let (status, body) = versions_of(&ctx, &rh_user, &medical).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["detail"], json!("Domaine non habilité"), "{body}");

    // Admin (bypass) : la chaîne complète, 2 items.
    let (status, body) = versions_of(&ctx, &ctx.admin, &contrat).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["items"].as_array().expect("items").len(), 2, "{body}");
    assert_eq!(body["root_id"], json!(contrat), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// G11 — root_id VISIBLE-ONLY (anti-fuite d'uuid hors domaine)
// ---------------------------------------------------------------------------

/// Le root d'une chaîne n'est renvoyé (`root_id`) QUE s'il figure parmi les
/// items visibles (filtrés domaine) — sinon `null`. Sinon un user habilité
/// rh remontant depuis un maillon visible apprendrait l'uuid du root
/// Social (fuite d'identifiant hors domaine). La remontée elle-même
/// est `fetch_optional` → 404 propre si la chaîne est introuvable.
#[tokio::test]
async fn versions_root_id_visible_only() {
    let Some(ctx) = mount().await else { return };

    // Chaîne : root Social ← enfant contrat (both). L'utilisateur
    // rh-only vise l'ENFANT (visible) : l'ascension traverse le root
    // invisible, filtré des items — root_id doit être null, jamais l'uuid
    // du maillon hors domaine.
    let medico_type = insert_type(&ctx, "dossier-med-root", "medicosocial").await;
    let (status, body) = upload_doc(
        &ctx,
        &ctx.admin,
        &medico_type,
        "root-med.pdf",
        b"root-med",
        None,
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let root_med = body["items"][0]["id"]
        .as_str()
        .expect("id root")
        .to_string();
    tokio::time::sleep(Duration::from_millis(5)).await;
    let (status, body) = upload_doc(
        &ctx,
        &ctx.admin,
        SEED_CONTRAT,
        "enfant-contrat.pdf",
        b"enfant-contrat",
        Some(&root_med),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let enfant = body["items"][0]["id"]
        .as_str()
        .expect("id enfant")
        .to_string();

    // User rh (habilité rh uniquement) : depuis l'enfant (both, visible).
    let rh_user = ctx.token_for("u-rh", "user");
    grant_domains(&ctx.state.pool, "u-rh", &["rh"]).await;
    let (status, body) = versions_of(&ctx, &rh_user, &enfant).await;
    assert_eq!(status, 200, "{body}");
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "root Social filtré : {body}");
    assert_eq!(items[0]["id"], json!(enfant), "{body}");
    assert!(
        body["root_id"].is_null(),
        "root_id null : le root (Social) n'est pas un item visible — {body}"
    );

    // Admin (bypass) : la chaîne complète, root_id = le root Social.
    let (status, body) = versions_of(&ctx, &ctx.admin, &enfant).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["items"].as_array().expect("items").len(), 2, "{body}");
    assert_eq!(body["root_id"], json!(root_med), "{body}");

    // Doc introuvable → 404 propre (fetch_optional de la remontée).
    let (status, body) =
        versions_of(&ctx, &ctx.admin, "00000000-0000-0000-0000-000000000000").await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["detail"], json!("Document introuvable"), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Garde de domaine sur le PARENT (review finale minor 8)
// ---------------------------------------------------------------------------

/// Un manager habilité rh ne peut PAS chaîner un avenant sur un document
/// Social (invisible pour lui) — 403 « Domaine non habilité » AVANT
/// toute écriture, rien créé (miroir des autres écritures). Le nouveau
/// document vise un type « both » (avenant) pour que le 403 ne puisse venir
/// que de la garde PARENT, pas du cloisonnement du type cible.
#[tokio::test]
async fn parent_outside_domain_403() {
    let Some(ctx) = mount().await else { return };

    // Parent actif sur un type Social (invisible pour un rh).
    let med_type = insert_type(&ctx, "dossier-med", "medicosocial").await;
    let parent = insert_chain_doc(&ctx, None, &med_type).await;

    // Manager rh : habilitations EN BASE (aucune ligne medicosocial).
    grant_domains(&ctx.state.pool, "chef-rh", &["rh"]).await;
    let manager_rh = ctx.token_for("chef-rh", "manager");

    let (status, body) = upload_doc(
        &ctx,
        &manager_rh,
        SEED_AVENANT,
        "avenant-rh.pdf",
        b"avenant-rh-bytes",
        Some(&parent),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["detail"], "Domaine non habilité", "{body}");

    // Rien écrit : aucun document chaîné au parent.
    let (count,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM documents WHERE parent_document_id = $1")
            .bind(&parent)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("count chaînés");
    assert_eq!(count, 0, "aucun avenant créé : {count}");

    ctx.teardown().await;
}
