// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests de la FICHE API `GET /api/persons/{id}` (design
//! 2026-12-02-fiche-personne, Task 2) :
//! - consultation ouverte au seuil `persons_lookup` (défaut user — même
//!   gate que le lookup) : payload fiche complet `{"id","kind","nom",
//!   "prenom","dossierRef","notes"?,"actif","createdAt","updatedAt"}` ;
//! - `notes` OMISES (clé ABSENTE, pas null) si le rôle de l'appelant est
//!   < seuil `persons_crud` (défaut manager) — texte libre potentiellement
//!   sensible, ruling 02/12 ;
//! - 404 « Personne introuvable » sur id inconnu ;
//! - le gate suit le seuil runtime (viewer → 403 byte-exact ; seuil
//!   abaissé → viewer 200, sans redémarrage).
//!
//! Skip gracieux sans `DATABASE_URL` (parité harness common).

mod common;

use std::sync::Arc;

use common::{
    app_router, apply_app_migrations, fresh_pool, grant_domains, request, serve, setup_test_db,
    state_with_jwks, teardown_db, test_config,
};
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::MockServer;

/// Contexte de test : router + state + tokens 4 rôles + DB jetable.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    admin: String,
    manager: String,
    user: String,
    viewer: String,
    db_name: String,
}

impl Ctx {
    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// Montage : DB jetable + HUB simulé (JWKS) + router de l'app + habilitations
/// complètes pour `chef`/`alice` (les 403 attendus ne doivent jamais venir
/// du cloisonnement).
async fn mount() -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    Some(Ctx {
        router: app_router(state.clone()),
        state,
        admin: common::token_for(&key, "root", "admin"),
        manager: common::token_for(&key, "chef", "manager"),
        user: common::token_for(&key, "alice", "user"),
        viewer: common::token_for(&key, "obs", "viewer"),
        db_name: db.name,
    })
}

/// POST /api/persons par le manager → (status, body).
async fn create_person(ctx: &Ctx, body: Value) -> (axum::http::StatusCode, Value) {
    serve(
        ctx.router.clone(),
        request("POST", "/api/persons", Some(&ctx.manager), Some(body)),
    )
    .await
}

/// GET /api/persons/{id} par le token fourni → (status, body).
async fn get_detail(ctx: &Ctx, token: &str, id: &str) -> (axum::http::StatusCode, Value) {
    serve(
        ctx.router.clone(),
        request("GET", &format!("/api/persons/{id}"), Some(token), None),
    )
    .await
}

// ---------------------------------------------------------------------------
// detail_visible_to_authorized_user — user 200 SANS notes, manager AVEC
// ---------------------------------------------------------------------------

#[tokio::test]
async fn detail_visible_to_authorized_user() {
    let Some(ctx) = mount().await else { return };

    // Création manager : fiche complète AVEC notes (texte libre).
    let (status, created) = create_person(
        &ctx,
        json!({
            "kind": "client",
            "nom": "DUPONT",
            "prenom": "Eve",
            "dossierRef": "D-2026-042",
            "notes": "Note sensible : bilan social interne"
        }),
    )
    .await;
    assert_eq!(status, 201, "{created}");
    let id = created["id"].as_str().expect("id").to_string();

    // USER (≥ seuil lookup user) → 200 payload complet HORS notes : la clé
    // `notes` est ABSENTE du payload (pas null — ruling 02/12).
    let (status, body) = get_detail(&ctx, &ctx.user, &id).await;
    assert_eq!(status, 200, "{body}");
    let obj = body.as_object().expect("objet fiche");
    assert!(
        !obj.contains_key("notes"),
        "notes absentes du payload sous le seuil CRUD : {body}"
    );
    // Shape épinglée : 8 clés exactes (camelCase, miroir POST/PUT).
    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "actif",
            "createdAt",
            "dossierRef",
            "id",
            "kind",
            "nom",
            "prenom",
            "updatedAt"
        ],
        "shape fiche sans notes : {body}"
    );
    assert_eq!(body["id"], id);
    assert_eq!(body["kind"], "client");
    assert_eq!(body["nom"], "DUPONT");
    assert_eq!(body["prenom"], "Eve");
    assert_eq!(body["dossierRef"], "D-2026-042");
    assert_eq!(body["actif"], true);

    // MANAGER (≥ seuil persons_crud manager) → 200 AVEC notes.
    let (status, body) = get_detail(&ctx, &ctx.manager, &id).await;
    assert_eq!(status, 200, "{body}");
    let obj = body.as_object().expect("objet fiche");
    assert!(obj.contains_key("notes"), "manager voit notes : {body}");
    assert_eq!(
        body["notes"], "Note sensible : bilan social interne",
        "notes visibles au manager : {body}"
    );
    assert_eq!(obj.len(), 9, "shape fiche complète : {body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// detail_404_unknown — id inconnu → 404 « Personne introuvable »
// ---------------------------------------------------------------------------

#[tokio::test]
async fn detail_404_unknown() {
    let Some(ctx) = mount().await else { return };
    let (status, body) =
        get_detail(&ctx, &ctx.manager, "00000000-0000-0000-0000-000000000000").await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body, json!({"detail": "Personne introuvable"}), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// detail_gate_follows_lookup_threshold — même gate que le lookup, seuil
// runtime (viewer 403 byte-exact → seuil abaissé → viewer 200)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn detail_gate_follows_lookup_threshold() {
    let Some(ctx) = mount().await else { return };
    let (status, created) = create_person(
        &ctx,
        json!({"kind": "salarie", "nom": "MARTIN", "prenom": "Claire"}),
    )
    .await;
    assert_eq!(status, 201, "{created}");
    let id = created["id"].as_str().expect("id").to_string();

    // Défaut seuil persons_lookup=user : viewer → 403 dynamique byte-exact
    // (format auth.rs:1119 répliqué, épinglé).
    let (status, body) = get_detail(&ctx, &ctx.viewer, &id).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: user, Actuel: viewer"}),
        "403 dynamique byte-exact : {body}"
    );

    // L'admin abaisse persons_lookup=viewer → le viewer ouvre la fiche
    // SANS redémarrage (lecture 1-ligne par requête), notes toujours
    // absentes (viewer < seuil CRUD manager).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            "/api/admin/thresholds/persons_lookup",
            Some(&ctx.admin),
            Some(json!({"min_role": "viewer"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    let (status, body) = get_detail(&ctx, &ctx.viewer, &id).await;
    assert_eq!(status, 200, "viewer après abaissement : {body}");
    assert_eq!(body["nom"], "MARTIN", "{body}");
    assert!(
        !body.as_object().expect("objet").contains_key("notes"),
        "viewer < seuil CRUD : notes jamais exposées : {body}"
    );

    ctx.teardown().await;
}
