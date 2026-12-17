// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests des seuils de rôles RUNTIME (design 2026-12-02-fiche-personne,
//! Task 1) — table `role_thresholds` (migration 018) + gates dynamiques :
//! - 4 défauts seedés (`persons_lookup=user`, `documents_upload=user`,
//!   `documents_edit=manager`, `persons_crud=manager`) visibles via
//!   `GET /api/thresholds` (authentifiée VIEWER — tout token valide,
//!   lecture seule pour le front, lisible même sous seuils abaissés) et
//!   `GET /api/admin/thresholds` (ADMIN, avec `default` + `description`) ;
//! - `PUT /api/admin/thresholds/{key}` applique IMMÉDIATEMENT (sans
//!   redémarrage — lecture DB par requête, sans cache) ;
//! - 403 dynamique byte-exact hub-client (« Rôle insuffisant. Requis:
//!   {seuil}, Actuel: {rôle} » — format auth.rs:1119 répliqué) ;
//! - garde vide-habilitation (fail-closed) : un déposant non-bypass aux
//!   habilitations VIDES ne dépose RIEN — 403 « Domaine non habilité »
//!   même sans type ;
//! - DELETE document / analyze / reindex restent MANAGER FIXES (hors
//!   périmètre — un abaissement de `documents_edit` ne les ouvre pas) ;
//! - validations admin : 404 clé inconnue, 422 rôle inconnu, 403
//!   non-admin byte-exact.
//!
//! Skip gracieux sans `DATABASE_URL` (parité harness common).

mod common;

use std::sync::Arc;

use common::{
    app_router, apply_app_migrations, file_part, fresh_pool, grant_domains, multipart_request,
    request, serve, setup_test_db, state_with_jwks, teardown_db, test_config, text_part,
};
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::MockServer;

/// id du type seedé `contrat` (both) — migration 001 (miroir test_documents).
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

/// Shape EXACTE des 4 défauts seedés (GET /api/thresholds, valeurs
/// effectives = gate_name des rôles).
fn defaults_json() -> Value {
    json!({
        "persons_lookup": "user",
        "documents_upload": "user",
        "documents_edit": "manager",
        "persons_crud": "manager",
    })
}

/// Contexte de test : router + state + tokens 4 rôles + DB jetable.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    key: rsa::RsaPrivateKey,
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

    /// Token d'un sub/rôle arbitraire (fixtures d'habilitations par sub —
    /// miroir test_documents/test_domain_scope).
    fn token_for(&self, sub: &str, role: &str) -> String {
        common::token_for(&self.key, sub, role)
    }
}

/// Montage : DB jetable + HUB simulé (JWKS) + router de l'app + habilitations
/// complètes pour `chef` (manager) et `alice` (user) — les 403 attendus ne
/// doivent jamais venir du cloisonnement domaine, uniquement des seuils.
/// `u-vide` (user SANS habilitation) est le déposant du test fail-closed.
async fn mount() -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let admin = common::token_for(&key, "root", "admin");
    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    let viewer = common::token_for(&key, "obs", "viewer");
    Some(Ctx {
        router: app_router(state.clone()),
        state,
        key,
        admin,
        manager,
        user,
        viewer,
        db_name: db.name,
    })
}

/// Seed direct d'un document ACTIF (miroir insert_ext_document de
/// test_documents) — retourne l'id. Type contrat (« both ») : visible à
/// tout habilité (alice a rh+medicosocial), le gate testé reste le rôle.
async fn seed_document(ctx: &Ctx) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by) \
         VALUES ($1, $2, 'Doc seuil', 'seuil.pdf', $3, 'application/pdf', 10, $4, 'tester')",
    )
    .bind(&id)
    .bind(SEED_CONTRAT)
    .bind(format!("bulk/{id}.pdf"))
    .bind("0".repeat(64))
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct document");
    id
}

/// PUT /api/admin/thresholds/{key} par l'ADMIN — abaisse/élève le seuil.
async fn set_threshold(ctx: &Ctx, key: &str, min_role: &str) -> (axum::http::StatusCode, Value) {
    serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/admin/thresholds/{key}"),
            Some(&ctx.admin),
            Some(json!({"min_role": min_role})),
        ),
    )
    .await
}

// ---------------------------------------------------------------------------
// defaults_seeded — 4 seuils visibles (lecture user + admin avec défauts)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn defaults_seeded() {
    let Some(ctx) = mount().await else { return };

    // GET /api/thresholds (authentifiée VIEWER — tout token valide, lecture
    // seule pour le front ; route_layer VIEWER, pas USER : lisible même
    // sous seuils abaissés à viewer, review G1f-2) : les 4 valeurs
    // effectives = défauts seedés.
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/thresholds", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, defaults_json(), "défauts seedés : {body}");

    // Pin route_layer VIEWER : le token le plus faible lit aussi les
    // seuils (le front en a besoin pour afficher les bonnes actions).
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/thresholds", Some(&ctx.viewer), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, defaults_json(), "seuils lisibles au viewer : {body}");

    // Shape exacte : 4 clés, aucune extra.
    let obj = body.as_object().expect("objet");
    assert_eq!(obj.len(), 4, "4 seuils exactement : {body}");

    // GET admin : 4 entrées {key, min_role, default, description}, la valeur
    // seedée EST le défaut au premier boot.
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/admin/thresholds", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let entries = body.as_array().expect("tableau");
    assert_eq!(entries.len(), 4, "4 entrées : {body}");
    for entry in entries {
        assert!(
            entry.get("key").is_some()
                && entry.get("min_role").is_some()
                && entry.get("default").is_some()
                && entry.get("description").is_some(),
            "entrée {key:?} incomplète : {entry}",
            key = entry.get("key")
        );
        assert_eq!(
            entry["min_role"], entry["default"],
            "au premier boot la valeur effective EST le défaut : {entry}"
        );
        assert!(
            !entry["description"].as_str().unwrap_or("").is_empty(),
            "description présente : {entry}"
        );
    }
    let keys: Vec<&str> = entries
        .iter()
        .map(|e| e["key"].as_str().expect("key"))
        .collect();
    assert_eq!(
        keys,
        vec![
            "persons_lookup",
            "documents_upload",
            "documents_edit",
            "persons_crud"
        ],
        "les 4 clés épinglées : {keys:?}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Bypass service account (follow-ups reviews v0.24 — miroir `allowed_domains`
// de routes/domain.rs : un token service (M2M) ou un rôle app admin traverse
// AVANT la comparaison de rôle — les seuils gouvernent les humains, pas les
// services)
// ---------------------------------------------------------------------------

/// JWT Hub de test TYPE SERVICE (M2M) — `type: "service"` + rôle app
/// « service » (les deux signaux `is_service_account` hub-client ; miroir
/// `token_for` harness sinon).
fn service_token_for(ctx: &Ctx, sub: &str) -> String {
    let now = chrono::Utc::now().timestamp();
    common::encode_token(
        &ctx.key,
        "kid-test",
        json!({
            "sub": sub,
            "apps": {"mon-app": "service"},
            "type": "service",
            "exp": now + 600,
            "iat": now,
            "jti": "svc1",
            "roles": [],
        }),
    )
}

/// Un token SERVICE traverse les seuils, même relevés au-dessus de son rôle
/// effectif : seuil `persons_lookup` relevé à `admin` → un manager humain
/// est 403, le service account passe (200 lookup + 201 création, seuil
/// `persons_crud`). SANS le bypass, le service (niveau 3) serait refusé par
/// le seuil admin (niveau 4) — le test est discriminant.
#[tokio::test]
async fn service_account_bypasses_thresholds() {
    let Some(ctx) = mount().await else { return };
    let service = service_token_for(&ctx, "svc-ged");

    // Seuil relevé à admin : les humains sous admin sont refusés.
    let (status, body) = set_threshold(&ctx, "persons_lookup", "admin").await;
    assert_eq!(status, 200, "{body}");

    // Manager humain → 403 (le seuil s'applique bien).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/persons/lookup?q=martin",
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 403, "manager sous seuil admin : {body}");

    // Service account → 200 (bypass AVANT la comparaison de rôle).
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/persons/lookup?q=martin", Some(&service), None),
    )
    .await;
    assert_eq!(status, 200, "service traverse le seuil admin : {body}");
    assert_eq!(body["degraded"], json!(false), "{body}");

    // Idem côté CRUD : création de fiche par le service (seuil persons_crud
    // manager > service niveau 3 en apparence — le bypass s'applique).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&service),
            Some(json!({"kind": "client", "nom": "SERVICE", "prenom": "Bot"})),
        ),
    )
    .await;
    assert_eq!(status, 201, "service traverse persons_crud : {body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// threshold_change_applies_immediately — PUT admin puis re-appel SANS
// redémarrage (lecture 1-ligne PK par requête, sans cache)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn threshold_change_applies_immediately() {
    let Some(ctx) = mount().await else { return };
    // Fiche pour que le lookup ait un résultat à renvoyer au viewer.
    sqlx::query(
        "INSERT INTO persons (id, kind, nom, prenom) VALUES ('p1', 'client', 'MARTIN', 'Claire')",
    )
    .execute(&ctx.state.pool)
    .await
    .expect("seed persons");

    // Défaut lookup=user : viewer → 403 dynamique byte-exact (format
    // auth.rs:1119 répliqué — « Requis: user » = le SEUIL, pas le
    // route_layer VIEWER).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/persons/lookup?q=martin",
            Some(&ctx.viewer),
            None,
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: user, Actuel: viewer"}),
        "403 dynamique byte-exact : {body}"
    );

    // PUT admin persons_lookup=viewer → 200, valeur appliquée.
    let (status, body) = set_threshold(&ctx, "persons_lookup", "viewer").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["key"], "persons_lookup", "{body}");
    assert_eq!(body["min_role"], "viewer", "{body}");

    // Re-appel viewer SANS redémarrage → 200 (effet immédiat).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/persons/lookup?q=martin",
            Some(&ctx.viewer),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "effet immédiat : {body}");
    assert_eq!(body["degraded"], false, "{body}");
    let results = body["results"].as_array().expect("results");
    assert_eq!(results.len(), 1, "le viewer voit la fiche : {body}");
    assert_eq!(results[0]["extId"], "p1");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// empty_habilitation_user_cannot_deposit_untyped — garde fail-closed AVANT
// le streaming : Some([]) ne dépose RIEN, même sans type (Review Focus 1)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn empty_habilitation_user_cannot_deposit_untyped() {
    let Some(ctx) = mount().await else { return };

    // Déposant user SANS AUCUNE habilitation (Some([]) en base).
    let depourvu = ctx.token_for("u-vide", "user");

    // Multipart SANS type (aucun champ type_id/type_ids) : le garde
    // vide-habilitation doit couper AVANT le streaming — 403 « Domaine non
    // habilité » (le seuil upload=user est PASSÉ : le refus vient du
    // cloisonnement fail-closed).
    let parts = [file_part("files", "sans-type.pdf", "application/pdf", b"x")];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&depourvu), &parts),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Domaine non habilité"}),
        "fail-closed : {body}"
    );

    // Même requête avec un type : même 403 (le garde est systématique).
    let parts = [
        file_part("files", "avec-type.pdf", "application/pdf", b"y"),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&depourvu), &parts),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body, json!({"detail": "Domaine non habilité"}), "{body}");

    // Contrôle : le manager (bypass des habilitations) dépose le même lot
    // sans type → 201 (le garde ne touche que les non-bypass vides).
    let parts = [file_part("files", "mgr.pdf", "application/pdf", b"z")];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "bypass manager : {body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 1);

    // Et l'user habilité (alice : rh+medicosocial) dépose aussi → 201
    // (nouveau défaut documents_upload=user, habilitation non vide).
    let parts = [file_part("files", "alice.pdf", "application/pdf", b"a")];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.user), &parts),
    )
    .await;
    assert_eq!(status, 201, "user habilité : {body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// edit_threshold_gates_put_and_patch — défaut manager (byte-exact hub-client
// conservé), abaissement → PUT + PATCH user 200 (effet immédiat)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn edit_threshold_gates_put_and_patch() {
    let Some(ctx) = mount().await else { return };
    let doc_id = seed_document(&ctx).await;

    // Défaut documents_edit=manager : PUT par user → 403 byte-exact
    // (format hub-client IDENTIQUE à l'ancien route_layer MANAGER — le
    // seuil manager reformule le même message).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.user),
            Some(json!({"titre": "Titre user"})),
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: manager, Actuel: user"}),
        "{body}"
    );

    // PATCH status par user → 403 aussi (miroir pin test_documents 1646).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PATCH",
            &format!("/api/documents/{doc_id}/status"),
            Some(&ctx.user),
            Some(json!({"status": "archive"})),
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: manager, Actuel: user"}),
        "{body}"
    );

    // Rien n'a changé.
    let (row_titre, row_status): (String, String) =
        sqlx::query_as("SELECT titre, status FROM documents WHERE id = $1")
            .bind(&doc_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture document");
    assert_eq!(row_titre, "Doc seuil");
    assert_eq!(row_status, "actif");

    // L'admin abaisse documents_edit=user → PUT user 200, PATCH user 200.
    let (status, _) = set_threshold(&ctx, "documents_edit", "user").await;
    assert_eq!(status, 200);

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.user),
            Some(json!({"titre": "Titre user"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "PUT user seuil abaissé : {body}");
    assert_eq!(body["titre"], "Titre user", "{body}");

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PATCH",
            &format!("/api/documents/{doc_id}/status"),
            Some(&ctx.user),
            Some(json!({"status": "archive"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "PATCH user seuil abaissé : {body}");
    assert_eq!(body["status"], "archive", "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// crud_threshold_gates_persons — défaut manager, abaissement → POST user 201
// ---------------------------------------------------------------------------

#[tokio::test]
async fn crud_threshold_gates_persons() {
    let Some(ctx) = mount().await else { return };

    // Défaut persons_crud=manager : POST /api/persons par user → 403
    // byte-exact (comportement actuel CONSERVÉ au défaut).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&ctx.user),
            Some(json!({"kind": "client", "nom": "DUPONT", "prenom": "Eve"})),
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: manager, Actuel: user"}),
        "{body}"
    );

    // L'admin abaisse persons_crud=user → POST user → 201.
    let (status, _) = set_threshold(&ctx, "persons_crud", "user").await;
    assert_eq!(status, 200);
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&ctx.user),
            Some(json!({"kind": "client", "nom": "DUPONT", "prenom": "Eve"})),
        ),
    )
    .await;
    assert_eq!(status, 201, "POST user seuil abaissé : {body}");
    assert_eq!(body["nom"], "DUPONT", "{body}");
    assert_eq!(body["kind"], "client", "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// delete_stays_manager_regardless — DELETE document reste MANAGER FIXE même
// documents_edit abaissé (hors périmètre, Review Focus 2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delete_stays_manager_regardless() {
    let Some(ctx) = mount().await else { return };
    let doc_id = seed_document(&ctx).await;

    // Abaissement documents_edit=user (ne touche QUE PUT/PATCH).
    let (status, _) = set_threshold(&ctx, "documents_edit", "user").await;
    assert_eq!(status, 200);

    // DELETE document par user → 403 FIXE manager (gate hub-client
    // inchangée, byte-exact).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: manager, Actuel: user"}),
        "DELETE reste MANAGER : {body}"
    );

    // POST analyze par user → 403 FIXE aussi.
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
    assert_eq!(status, 403, "analyze reste MANAGER");

    // POST reindex par user → 403 FIXE aussi.
    let (status, _) = serve(
        ctx.router.clone(),
        request(
            "POST",
            &format!("/api/documents/{doc_id}/reindex"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 403, "reindex reste MANAGER");

    // Le document n'a PAS été supprimé.
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM documents WHERE id = $1 AND deleted_at IS NULL")
            .bind(&doc_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture documents");
    assert_eq!(count, 1, "rien supprimé");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// admin_api_validation — 404 clé inconnue, 422 rôle inconnu, 403 non-admin
// byte-exact
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_api_validation() {
    let Some(ctx) = mount().await else { return };

    // Clé inconnue → 404.
    let (status, body) = set_threshold(&ctx, "cle_inconnue", "user").await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["detail"], "Seuil inconnu", "{body}");

    // Rôle inconnu → 422 (jamais d'élévation silencieuse).
    let (status, body) = set_threshold(&ctx, "persons_lookup", "bogus").await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"], "Rôle invalide : viewer, user, manager ou admin attendu",
        "{body}"
    );

    // Non-admin (user) sur PUT → 403 byte-exact hub-client (route_layer
    // ADMIN inchangée).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            "/api/admin/thresholds/persons_lookup",
            Some(&ctx.user),
            Some(json!({"min_role": "user"})),
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: admin, Actuel: user"}),
        "{body}"
    );

    // Non-admin (user) sur GET admin → 403 aussi.
    let (status, _) = serve(
        ctx.router.clone(),
        request("GET", "/api/admin/thresholds", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 403);

    // Après les refus, les défauts sont INTACTS.
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/thresholds", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, defaults_json(), "aucun refus n'a écrit : {body}");

    ctx.teardown().await;
}
