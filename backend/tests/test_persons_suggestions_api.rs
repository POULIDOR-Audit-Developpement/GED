// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests API des suggestions IA d'un document (design
//! 2026-12-02-ged-identites-locales §5.2, Task 4) — la carte UI identité
//! lit `ai_suggestions` (aucune route ne le faisait) :
//! - `GET /api/documents/{id}/suggestions` (USER) : tableau nu de TOUTES
//!   les suggestions du document (tous kinds), `created_at DESC`,
//!   `[{kind, result, createdAt(RFC3339)}]` — RGPD : `result` ne contient
//!   que des identités détectées, jamais de contenu du document ; 404
//!   document inconnu/supprimé, 403 hors habilitations (miroir
//!   `document_detail` + `ensure_document_allowed`) ;
//! - `DELETE /api/documents/{id}/suggestions/{kind}` (MANAGER ; kind ∈
//!   `classify|meta|identity` sinon 422) : « Ignorer » une suggestion →
//!   204 ; 404 si aucune suggestion de ce kind ;
//! - `PUT /api/documents/{id}` : tout rattachement qui POSE une identité
//!   (ext_id NULL→Some ou changement) purge la suggestion `identity` du
//!   document (Review Focus 4 : jamais de suggestion fantôme après
//!   rattachement manuel) — best-effort, les autres kinds intacts.
//!
//! Skip gracieux sans `DATABASE_URL` (parité harness common).

mod common;

use std::sync::Arc;

use common::{
    app_router, apply_app_migrations, fresh_pool, grant_domains, request, serve, setup_test_db,
    state_with_jwks_isolated, teardown_db, test_config,
};
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::MockServer;

/// Contexte de test : router + state + tokens + DB jetable.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    manager: String,
    user: String,
    db_name: String,
}

impl Ctx {
    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// Montage complet : DB jetable + HUB simulé (JWKS) + router de l'app.
/// Aucun service M2M requis : les suggestions sont lues en base locale.
/// `None` → DB absente (skip).
async fn mount() -> Option<Ctx> {
    let db = setup_test_db().await?;
    let hub = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let cfg = test_config(&hub);
    let registry_storage = tempfile::tempdir().expect("tempdir registry").keep();
    let state = state_with_jwks_isolated(&hub, pool, &key, cfg, registry_storage).await;
    // Cloisonnement (miroir test_persons_local) : habilitations en base pour
    // les subs manager/user — les documents SANS type restent visibles par
    // tous, les tests ne dépendent pas du garde domaine.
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

/// INSERT direct d'un document vivant SANS type (visible par tous — design
/// 2026-11-29) : ni fichier ni extraction requis pour ces tests.
async fn insert_doc(ctx: &Ctx) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, search_status) \
         VALUES ($1, 'Doc suggestions', 'doc.pdf', $2, 'application/pdf', 10, $3, \
         'chef', 'indexed')",
    )
    .bind(&id)
    .bind(format!("sugg/{id}.pdf"))
    .bind("0".repeat(64))
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT document");
    id
}

/// INSERT direct d'une suggestion (semer l'état que le job identity/classify
/// laisse — le job lui-même est couvert par test_identity_job / test_worker).
/// `age_seconds` : ancienneté (created_at = NOW() - age) pour épingler le tri.
async fn seed_suggestion(ctx: &Ctx, doc_id: &str, kind: &str, result: Value, age_seconds: i64) {
    sqlx::query(
        "INSERT INTO ai_suggestions (id, document_id, kind, result, created_at) \
         VALUES ($1, $2, $3, $4, NOW() - ($5 * interval '1 second'))",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(doc_id)
    .bind(kind)
    .bind(result)
    .bind(age_seconds)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT ai_suggestions");
}

/// Nombre de lignes ai_suggestions d'un document pour un kind donné.
async fn suggestions_count(ctx: &Ctx, doc_id: &str, kind: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM ai_suggestions WHERE document_id = $1 AND kind = $2")
        .bind(doc_id)
        .bind(kind)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("count ai_suggestions")
}

/// Fiche locale à id FIXE (miroir test_identity_job::seed_person).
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

// ---------------------------------------------------------------------------
// GET — lecture USER, tous kinds, created_at DESC
// ---------------------------------------------------------------------------

#[tokio::test]
async fn suggestions_read_user_ok() {
    let Some(ctx) = mount().await else { return };
    let doc = insert_doc(&ctx).await;
    // Deux kinds : identity (la PLUS RÉCENTE, -5 s) et classify (-60 s) —
    // le tri DESC attendu met identity en tête.
    seed_suggestion(
        &ctx,
        &doc,
        "identity",
        json!({"matches": [{"id": "h1", "kind": "client", "nom": "Dupont", "prenom": "Marie", "dossierRef": null}]}),
        5,
    )
    .await;
    seed_suggestion(
        &ctx,
        &doc,
        "classify",
        json!({"classification": [{"code": "facture", "confidence": 0.9}]}),
        60,
    )
    .await;

    // Lecture par un simple USER (consultation — design §5.2).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{doc}/suggestions"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let items = body.as_array().expect("tableau nu de suggestions : {body}");
    assert_eq!(items.len(), 2, "tous kinds confondus : {body}");
    // Tri created_at DESC : la plus récente d'abord.
    assert_eq!(items[0]["kind"], json!("identity"), "{body}");
    assert_eq!(items[1]["kind"], json!("classify"), "{body}");
    // Shape épinglée : kind + result INTACT + createdAt RFC3339 parsable.
    assert_eq!(
        items[0]["result"]["matches"][0]["nom"],
        json!("Dupont"),
        "result transmis tel quel : {body}"
    );
    for item in items {
        let created = item["createdAt"].as_str().expect("createdAt string");
        chrono::DateTime::parse_from_rfc3339(created)
            .unwrap_or_else(|err| panic!("createdAt RFC3339 ({created}) : {err}"));
    }

    // Document sans aucune suggestion → tableau vide (jamais 404).
    let vide = insert_doc(&ctx).await;
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{vide}/suggestions"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!([]), "aucune suggestion → tableau vide : {body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// DELETE — MANAGER only, 204 puis 404 ; kind borné
// ---------------------------------------------------------------------------

#[tokio::test]
async fn suggestions_delete_manager_only() {
    let Some(ctx) = mount().await else { return };
    let doc = insert_doc(&ctx).await;
    seed_suggestion(
        &ctx,
        &doc,
        "identity",
        json!({"candidate": {"nom": "Lefevre", "prenom": "Julien"}}),
        5,
    )
    .await;

    // USER (< manager) → 403 byte-exact hub-client (jamais réécrit).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{doc}/suggestions/identity"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: manager, Actuel: user"}),
        "message byte-exact hub-client : {body}"
    );
    assert_eq!(
        suggestions_count(&ctx, &doc, "identity").await,
        1,
        "rien supprimé"
    );

    // MANAGER → 204 (corps vide) + ligne absente en base.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{doc}/suggestions/identity"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 204, "{body}");
    assert_eq!(body, Value::Null, "204 sans corps : {body}");
    assert_eq!(
        suggestions_count(&ctx, &doc, "identity").await,
        0,
        "ligne supprimée"
    );

    // Deuxième DELETE → 404 (aucune suggestion de ce kind).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{doc}/suggestions/identity"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404, "{body}");

    ctx.teardown().await;
}

#[tokio::test]
async fn delete_unknown_kind_422() {
    let Some(ctx) = mount().await else { return };
    let doc = insert_doc(&ctx).await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{doc}/suggestions/inconnu"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"],
        json!("Kind invalide : classify, meta ou identity attendu"),
        "message épinglé : {body}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// PUT rattachement → purge de la suggestion identity (Review Focus 4)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn attach_clears_identity_suggestion() {
    let Some(ctx) = mount().await else { return };
    seed_person(&ctx, "p1", "client", "DUPONT", "Eve").await;
    let doc = insert_doc(&ctx).await;
    // Suggestion identity (fantôme potentielle) + classify (doit SURVIVRE).
    seed_suggestion(
        &ctx,
        &doc,
        "identity",
        json!({"candidate": {"nom": "DUPONT", "prenom": "Eve"}}),
        5,
    )
    .await;
    seed_suggestion(
        &ctx,
        &doc,
        "classify",
        json!({"classification": [{"code": "contrat"}]}),
        60,
    )
    .await;
    assert_eq!(
        suggestions_count(&ctx, &doc, "identity").await,
        1,
        "prérequis"
    );

    // Rattachement manuel : PUT ext_kind+ext_id (résolution locale Task 1).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc}"),
            Some(&ctx.manager),
            Some(json!({"ext_kind": "client", "ext_id": "p1"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "rattachement réussi : {body}");
    assert_eq!(body["extId"], json!("p1"), "identité posée : {body}");
    assert_eq!(
        body["extNom"],
        json!("DUPONT"),
        "snapshot de la fiche : {body}"
    );

    // La suggestion identity est PURGÉE (jamais de fantôme après
    // rattachement manuel) ; les autres kinds restent intacts.
    assert_eq!(
        suggestions_count(&ctx, &doc, "identity").await,
        0,
        "suggestion identity purgée au rattachement"
    );
    assert_eq!(
        suggestions_count(&ctx, &doc, "classify").await,
        1,
        "les autres kinds ne sont pas touchés"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// 404 — document inconnu / supprimé (miroir document_detail)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn suggestions_404_unknown_document() {
    let Some(ctx) = mount().await else { return };
    let fantome = "00000000-0000-0000-0000-00000000000a";

    // GET (USER) → 404 message épinglé.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{fantome}/suggestions"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["detail"], json!("Document introuvable"), "{body}");

    // DELETE (MANAGER, kind valide) → 404 aussi (le document d'abord).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{fantome}/suggestions/identity"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["detail"], json!("Document introuvable"), "{body}");

    // Document soft-deleté → 404 aussi (miroir document_detail).
    let doc = insert_doc(&ctx).await;
    sqlx::query("UPDATE documents SET deleted_at = NOW() WHERE id = $1")
        .bind(&doc)
        .execute(&ctx.state.pool)
        .await
        .expect("soft delete");
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{doc}/suggestions"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404, "document supprimé → 404 : {body}");

    ctx.teardown().await;
}
