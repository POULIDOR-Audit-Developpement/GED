// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests du cloisonnement RH / médico-social (Task 3, plan
//! 2026-11-22-ged-am-v2) — spec v2, fail-closed systématique.
//!
//! Pinés (Review Focus 5 du plan) :
//! - routes admin `/api/admin/domains` (gated ADMIN) : POST 201, doublon PK
//!   → 409, sub vide / domain hors {rh, medicosocial} → 422, GET liste
//!   ordonnée, DELETE 200/404 ;
//! - utilisateur SANS habilitation → listes 200 VIDES (jamais 500) ;
//! - `u-rh` (habilité rh) ne voit PAS un document médico-social : ni dans la
//!   liste, ni en GET direct download (**403**, pas 404), ni dans
//!   /api/deadlines ; les types `both` restent visibles ;
//! - upload vers un type hors habilitation → 403 « Domaine non habilité »,
//!   RIEN écrit ;
//! - bypass : token admin (rôle app admin) et token `type=service` voient
//!   tout, sans ligne `user_domains`.
//!
//! Les habilitations vivent en BASE (`user_domains`), pas dans le JWT —
//! helper [`common::grant_domains`]. PostgreSQL réel jetable, skip gracieux
//! sans `HUB_TEST_DATABASE_URL`.

mod common;

use std::sync::Arc;

use common::{
    app_router, apply_app_migrations, encode_token, file_part, fresh_pool, grant_domains,
    multipart_request, request, serve, setup_test_db, state_with_jwks, teardown_db, test_config,
    text_part,
};
use rsa::RsaPrivateKey;
use serde_json::{json, Value};
use wiremock::MockServer;

use hub_client::state::AppState;

/// id du type seedé `contrat` (both) — migration 001 + seed 002
/// (domain='both', retention 5).
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

/// Contexte de test : router + state + tokens (dont custom service) + DB.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    key: RsaPrivateKey,
    admin: String,
    manager: String,
    service: String,
    db_name: String,
}

impl Ctx {
    /// Token d'un sub/rôle arbitraire (les habilitations vivent en BASE :
    /// `grant_domains(pool, sub, …)`).
    fn token_for(&self, sub: &str, role: &str) -> String {
        common::token_for(&self.key, sub, role)
    }

    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }
}

/// Nombre d'items d'une réponse de liste — la shape keyset (vague 2
/// Task 6) n'a plus de `total` ni de `page`.
fn list_len(list: &Value) -> usize {
    list["items"].as_array().expect("items présents").len()
}

/// Montage complet : DB jetable + JWKS wiremock + UPLOADS_DIR tempdir +
/// router de l'app. `None` → DB absente (skip gracieux).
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
    // Token type=service (claim `type`) avec rôle app manager : le bypass
    // des habilitations vient de `is_service_account` (PAS du rôle, qui
    // reste < admin) — et passe la gate MANAGER des écritures.
    let service = encode_token(
        &key,
        "kid-test",
        json!({
            "sub": "svc",
            "apps": {"mon-app": "manager"},
            "type": "service",
            "exp": chrono::Utc::now().timestamp() + 600,
            "iat": chrono::Utc::now().timestamp(),
            "jti": "t-svc",
            "roles": [],
        }),
    );
    Some(Ctx {
        router: app_router(state.clone()),
        state,
        key,
        admin,
        manager,
        service,
        db_name: db.name,
    })
}

/// INSERT direct d'un type avec domaine métier (les routes admin de domaines
/// gèrent les habilitations USER, pas les domaines des types) — retourne id.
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

/// Upload d'un fichier unique (manager) — retourne (status, body).
async fn upload_one(
    ctx: &Ctx,
    token: &str,
    type_id: &str,
    filename: &str,
    bytes: &[u8],
) -> (axum::http::StatusCode, Value) {
    let parts: Vec<common::MpPart> = vec![
        file_part(
            "files",
            filename,
            "application/pdf",
            bytes.to_vec(),
        ),
        text_part("type_id", type_id),
    ];
    serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(token), &parts),
    )
    .await
}

// ---------------------------------------------------------------------------
// Routes admin /api/admin/domains — CRUD habilitations (ADMIN)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_manages_domains() {
    let Some(ctx) = mount().await else { return };

    // 401 sans token (byte-exact hub-client).
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/admin/domains", None, None),
    )
    .await;
    assert_eq!(status, 401, "{body}");
    assert_eq!(body["detail"], "Token d'authentification requis", "{body}");

    // 403 manager (admin-only, byte-exact hub-client).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            "/api/admin/domains",
            Some(&ctx.manager),
            Some(json!({"sub": "u-rh", "domain": "rh"})),
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: admin, Actuel: manager"}),
        "{body}"
    );

    // POST → 201 {sub, domain}.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            "/api/admin/domains",
            Some(&ctx.admin),
            Some(json!({"sub": "u-rh", "domain": "rh"})),
        ),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body, json!({"sub": "u-rh", "domain": "rh"}), "{body}");

    // Doublon PK (sub, domain) → 409.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            "/api/admin/domains",
            Some(&ctx.admin),
            Some(json!({"sub": "u-rh", "domain": "rh"})),
        ),
    )
    .await;
    assert_eq!(status, 409, "{body}");

    // Domaine hors {rh, medicosocial} → 422 (même « both » : les
    // habilitations ne portent QUE rh / medicosocial).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            "/api/admin/domains",
            Some(&ctx.admin),
            Some(json!({"sub": "u-rh", "domain": "both"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");

    // Sub vide → 422.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            "/api/admin/domains",
            Some(&ctx.admin),
            Some(json!({"sub": "", "domain": "rh"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");

    // Second sub → medicosocial : la liste GET est ordonnée (sub, domain).
    let (status, _) = serve(
        ctx.router.clone(),
        request(
            "POST",
            "/api/admin/domains",
            Some(&ctx.admin),
            Some(json!({"sub": "u-med", "domain": "medicosocial"})),
        ),
    )
    .await;
    assert_eq!(status, 201);
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/admin/domains", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        json!([
            {"sub": "u-med", "domain": "medicosocial"},
            {"sub": "u-rh", "domain": "rh"},
        ]),
        "liste ordonnée par sub puis domain : {body}"
    );

    // DELETE → 200 {message}, ligne retirée ; répété → 404.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            "/api/admin/domains/u-med/medicosocial",
            Some(&ctx.admin),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["message"].is_string(), "{body}");
    let (status, _) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            "/api/admin/domains/u-med/medicosocial",
            Some(&ctx.admin),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404);
    let (_, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/admin/domains", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(body, json!([{"sub": "u-rh", "domain": "rh"}]), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Fail-closed : aucun domaine → aucune visibilité (listes 200 VIDES)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn user_without_domains_sees_nothing() {
    let Some(ctx) = mount().await else { return };
    let med_id = insert_type(&ctx, "dossier-med", "medicosocial").await;

    // Deux documents existent, créés par l'admin (bypass) : un medicosocial
    // ET un type « both » (contrat) — le fail-closed strict doit masquer les
    // DEUX sémantiques (review B : Some([]) = ne voit RIEN, même « both »).
    let (status, body) = upload_one(&ctx, &ctx.admin, &med_id, "med.pdf", b"m").await;
    assert_eq!(status, 201, "{body}");
    let med_doc_id = body["items"].as_array().unwrap()[0]["id"].as_str().unwrap().to_string();
    let (status, body) =
        upload_one(&ctx, &ctx.admin, SEED_CONTRAT, "contrat.pdf", b"c").await;
    assert_eq!(status, 201, "{body}");
    let contrat_doc_id =
        body["items"].as_array().unwrap()[0]["id"].as_str().unwrap().to_string();

    let nobody = ctx.token_for("u-x", "user");
    let (status, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&nobody), None),
    )
    .await;
    assert_eq!(status, 200, "pas 500 : {list}");
    assert_eq!(list_len(&list), 0, "fail-closed : {list}");
    assert_eq!(list["items"], json!([]), "{list}");
    assert_eq!(list["has_more"], false, "fail-closed : {list}");
    assert!(list["next_cursor"].is_null(), "{list}");

    // Échéances : 200 vide aussi.
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/deadlines", Some(&nobody), None),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!([]), "{body}");

    // Types listés : filtrés pareil (habilitations vides → liste vide).
    let (status, types) = serve(
        ctx.router.clone(),
        request("GET", "/api/document-types", Some(&nobody), None),
    )
    .await;
    assert_eq!(status, 200, "{types}");
    assert_eq!(types, json!([]), "types fail-closed : {types}");

    // Download du doc MEDICOSOCIAL dont l'UUID serait connu (URL/log) → 403.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{med_doc_id}/download"),
            Some(&nobody),
            None,
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body, json!({"detail": "Domaine non habilité"}), "{body}");

    // Review B (fail-closed strict) : MÊME un doc de type « both » est
    // inaccessible sans habilitation — download → 403 (pas les octets).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{contrat_doc_id}/download"),
            Some(&nobody),
            None,
        ),
    )
    .await;
    assert_eq!(status, 403, "type both : Some([]) ne voit rien : {body}");
    assert_eq!(body, json!({"detail": "Domaine non habilité"}), "{body}");

    // Review B : upload d'un MANAGER sans habilitation vers un type « both »
    // → 403 « Domaine non habilité » (les listes vides ne donnent pas le
    // droit de dépôt).
    let nobody_manager = ctx.token_for("u-x-mgr", "manager");
    let (status, body) =
        upload_one(&ctx, &nobody_manager, SEED_CONTRAT, "refuse-both.pdf", b"r").await;
    assert_eq!(status, 403, "upload both sans habilitation : {body}");
    assert_eq!(body, json!({"detail": "Domaine non habilité"}), "{body}");
    // Toujours rien écrit côté base (les 403 n'écrivent pas).
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(list_len(&list), 2, "rien d'écrit par les 403 : {list}");

    // Dépôt par un USER aux habilitations VIDES (défaut seuil
    // documents_upload=user : le seuil de rôle est PASSÉ, mais le
    // cloisonnement fail-closed coupe AVANT le streaming) → 403 « Domaine
    // non habilité » — Some([]) ne voit rien, ne dépose rien.
    let (status, body) = upload_one(&ctx, &nobody, &med_id, "refuse.pdf", b"r").await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body, json!({"detail": "Domaine non habilité"}), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// u-rh ne voit PAS le médico-social : liste, GET direct (403), échéances
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rh_cannot_see_medicosocial() {
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "u-rh", &["rh"]).await;
    let med_id = insert_type(&ctx, "dossier-med", "medicosocial").await;

    // Seed : un doc contrat (type both, visible) et un doc médico-social,
    // tous deux créés par l'ADMIN (bypass), sans date_fin (hors échéances)
    // puis un troisième médico-social AVEC date_fin proche pour la vue
    // /api/deadlines.
    // Doc contrat DANS la fenêtre échéances aussi (date_fin < today+30) :
    // il doit remonter seul dans /api/deadlines pour u-rh (type both).
    let parts = [
        file_part("files", "contrat.pdf", "application/pdf", b"c".to_vec()),
        text_part("type_id", SEED_CONTRAT),
        text_part(
            "date_fin",
            &(chrono::Utc::now().date_naive() + chrono::Duration::days(20)).to_string(),
        ),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.admin), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let contrat_id = body["items"].as_array().unwrap()[0]["id"].as_str().unwrap().to_string();
    let (status, body) = upload_one(&ctx, &ctx.admin, &med_id, "med.pdf", b"m").await;
    assert_eq!(status, 201, "{body}");
    let med_doc_id = body["items"].as_array().unwrap()[0]["id"].as_str().unwrap().to_string();

    // Doc médico-social DANS la fenêtre échéances (date_fin < today+30) :
    // sans cloisonnement il remonterait dans /api/deadlines pour u-rh.
    let parts = [
        file_part("files", "med-echeance.pdf", "application/pdf", b"me".to_vec()),
        text_part("type_id", &med_id),
        text_part("date_fin", &(chrono::Utc::now().date_naive() + chrono::Duration::days(10)).to_string()),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.admin), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");

    let rh = ctx.token_for("u-rh", "user");

    // Admin voit tout (bypass) : preuve que le seed contient bien 3 docs.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(list_len(&list), 3, "{list}");

    // Liste u-rh : le contrat (both) oui, les médico-social NON.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&rh), None),
    )
    .await;
    assert_eq!(list_len(&list), 1, "u-rh ne voit pas le médico-social : {list}");
    assert_eq!(list["items"][0]["id"], contrat_id, "{list}");

    // GET direct (download) du doc hors domaine → 403, PAS 404.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{med_doc_id}/download"),
            Some(&rh),
            None,
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body, json!({"detail": "Domaine non habilité"}), "{body}");

    // Contrôle : un id INCONNU reste 404 (le 403 ne masque pas les absents).
    let (status, _) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/00000000-0000-0000-0000-000000000000/download",
            Some(&rh),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404);

    // Échéances : aucun doc médico-social (même à échéance proche), le
    // contrat (both) remonte seul.
    let (_, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/deadlines", Some(&rh), None),
    )
    .await;
    let items = body.as_array().expect("tableau deadlines : {body}");
    assert_eq!(items.len(), 1, "seulement le contrat : {body}");
    assert_eq!(items[0]["id"], contrat_id, "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Upload vers un type hors habilitation → 403, RIEN écrit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_type_outside_domain_403() {
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "u-rh", &["rh"]).await;
    let med_id = insert_type(&ctx, "dossier-med", "medicosocial").await;

    // Manager habilité rh uniquement : upload vers le type medicosocial →
    // 403 « Domaine non habilité » (après check_coherence, RIEN écrit).
    let rh_manager = ctx.token_for("u-rh", "manager");
    let (status, body) = upload_one(&ctx, &rh_manager, &med_id, "refuse.pdf", b"r").await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body, json!({"detail": "Domaine non habilité"}), "{body}");

    // Rien écrit : ni ligne, ni fichier sur le volume.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(list_len(&list), 0, "rien écrit : {list}");

    // Le MÊME manager vers un type rh → 201 (habilitation suffisante).
    let rh_id = insert_type(&ctx, "prise-service", "rh").await;
    let (status, body) = upload_one(&ctx, &rh_manager, &rh_id, "ok-rh.pdf", b"o").await;
    assert_eq!(status, 201, "{body}");

    // Type « both » : déposable par tout habilité (u-rh compris).
    let (status, body) = upload_one(&ctx, &rh_manager, SEED_CONTRAT, "ok-both.pdf", b"b").await;
    assert_eq!(status, 201, "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Bypass : admin (rôle app) et service (type=service) voient tout
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_and_service_bypass() {
    let Some(ctx) = mount().await else { return };
    let med_id = insert_type(&ctx, "dossier-med", "medicosocial").await;
    // Doc médico-social AVEC date_fin dans la fenêtre échéances : visible
    // des bypass (admin/service), filtré pour u-rh.
    let parts = [
        file_part("files", "med.pdf", "application/pdf", b"m".to_vec()),
        text_part("type_id", &med_id),
        text_part(
            "date_fin",
            &(chrono::Utc::now().date_naive() + chrono::Duration::days(10)).to_string(),
        ),
    ];
    let (status, _) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.admin), &parts),
    )
    .await;
    assert_eq!(status, 201);

    // Admin SANS aucune ligne user_domains → voit tout (bypass rôle).
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.admin), None),
    )
    .await;
    assert_eq!(list_len(&list), 1, "admin bypass : {list}");

    // Service (type=service) SANS ligne user_domains → voit tout aussi.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.service), None),
    )
    .await;
    assert_eq!(list_len(&list), 1, "service bypass : {list}");

    // Types listés : bypass → TOUS les types (y compris medicosocial).
    let (_, types) = serve(
        ctx.router.clone(),
        request("GET", "/api/document-types", Some(&ctx.service), None),
    )
    .await;
    let codes: Vec<&str> = types
        .as_array()
        .expect("tableau types")
        .iter()
        .map(|t| t["code"].as_str().expect("code"))
        .collect();
    assert!(codes.contains(&"dossier-med"), "bypass types : {types}");
    assert!(codes.contains(&"contrat"), "{types}");

    // Échéances : bypass identique (aucun filtrage).
    let (_, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/deadlines", Some(&ctx.service), None),
    )
    .await;
    assert_eq!(body.as_array().unwrap().len(), 1, "{body}");

    // Upload service vers le type medicosocial → 201 (bypass au dépôt).
    let (status, body) = upload_one(&ctx, &ctx.service, &med_id, "svc.pdf", b"s").await;
    assert_eq!(status, 201, "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// G3 (spec §10) — filtres liste `domain=` / `ext_kind=` (intersection
// habilitation : un user rh demandant domain=medicosocial → vide).
// Task 5 : le filtre kind cible l'identité externe (fixtures : rattachement
// ext posé en SQL direct — l'upload typé arrive Task 6).
// ---------------------------------------------------------------------------

/// Rattache un document (déjà uploadé) à une identité externe Philia.
async fn attach_ext(ctx: &Ctx, doc_id: &str, ext_kind: &str, ext_id: &str) {
    sqlx::query(
        "UPDATE documents SET ext_source = 'philia', ext_kind = $2, ext_id = $3, \
         ext_nom = $4, ext_prenom = 'Test' WHERE id = $1",
    )
    .bind(doc_id)
    .bind(ext_kind)
    .bind(ext_id)
    .bind(format!("Nom{ext_id}"))
    .execute(&ctx.state.pool)
    .await
    .expect("UPDATE identité externe");
}

#[tokio::test]
async fn list_filters_domain_and_ext_kind() {
    let Some(ctx) = mount().await else { return };
    grant_domains(&ctx.state.pool, "u-rh", &["rh"]).await;
    let med_id = insert_type(&ctx, "dossier-med", "medicosocial").await;
    let rh_id = insert_type(&ctx, "dossier-rh", "rh").await;

    // Seed : contrat (both) sur identité client, rh sur identité salarié,
    // médico sur identité client — tous déposés par l'ADMIN (bypass
    // cloisonnement au dépôt, le test cible la LECTURE).
    let (status, body) = upload_one(&ctx, &ctx.admin, SEED_CONTRAT, "both.pdf", b"a").await;
    assert_eq!(status, 201, "{body}");
    let both_id = body["items"].as_array().unwrap()[0]["id"].as_str().unwrap().to_string();
    attach_ext(&ctx, &both_id, "client", "101").await;
    let (status, body) = upload_one(&ctx, &ctx.admin, &rh_id, "rh.pdf", b"b").await;
    assert_eq!(status, 201, "{body}");
    let rh_doc_id = body["items"].as_array().unwrap()[0]["id"].as_str().unwrap().to_string();
    attach_ext(&ctx, &rh_doc_id, "salarie", "202").await;
    let (status, body) = upload_one(&ctx, &ctx.admin, &med_id, "med.pdf", b"c").await;
    assert_eq!(status, 201, "{body}");
    let med_doc_id = body["items"].as_array().unwrap()[0]["id"].as_str().unwrap().to_string();
    attach_ext(&ctx, &med_doc_id, "client", "103").await;

    let rh = ctx.token_for("u-rh", "user");

    // u-rh sans filtre : contrat (both) + rh — le médico reste invisible.
    let (_, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&rh), None),
    )
    .await;
    assert_eq!(list_len(&body), 2, "{body}");

    // domain=rh → le doc rh seul ; domain=both → le contrat seul.
    let (_, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents?domain=rh", Some(&rh), None),
    )
    .await;
    assert_eq!(list_len(&body), 1, "{body}");
    assert_eq!(body["items"][0]["id"], rh_doc_id, "{body}");
    let (_, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents?domain=both", Some(&rh), None),
    )
    .await;
    assert_eq!(list_len(&body), 1, "{body}");
    assert_eq!(body["items"][0]["id"], both_id, "{body}");

    // domain=medicosocial en user rh → VIDE (habilitation intersectée,
    // fail-closed) ; en admin (bypass) → le doc médico seul.
    let (_, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents?domain=medicosocial",
            Some(&rh),
            None,
        ),
    )
    .await;
    assert_eq!(list_len(&body), 0, "intersection habilitation : {body}");
    let (_, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents?domain=medicosocial",
            Some(&ctx.admin),
            None,
        ),
    )
    .await;
    assert_eq!(list_len(&body), 1, "{body}");
    assert_eq!(body["items"][0]["id"], med_doc_id, "{body}");

    // ext_kind=salarie → le doc de l'identité salarié seul ;
    // ext_kind=client en u-rh → le contrat (le médico est masqué).
    let (_, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents?ext_kind=salarie",
            Some(&rh),
            None,
        ),
    )
    .await;
    assert_eq!(list_len(&body), 1, "{body}");
    assert_eq!(body["items"][0]["id"], rh_doc_id, "{body}");
    let (_, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents?ext_kind=client",
            Some(&rh),
            None,
        ),
    )
    .await;
    assert_eq!(list_len(&body), 1, "{body}");
    assert_eq!(body["items"][0]["id"], both_id, "{body}");
    let (_, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents?ext_kind=client&domain=medicosocial",
            Some(&ctx.admin),
            None,
        ),
    )
    .await;
    assert_eq!(list_len(&body), 1, "filtres combinés : {body}");
    assert_eq!(body["items"][0]["id"], med_doc_id, "{body}");

    // Valeurs hors enum → 422 (pas de 500 ni de filtre ignoré).
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents?domain=bogus", Some(&rh), None),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert!(body["detail"].is_string(), "{body}");
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents?ext_kind=bogus",
            Some(&rh),
            None,
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert!(body["detail"].is_string(), "{body}");

    ctx.teardown().await;
}
