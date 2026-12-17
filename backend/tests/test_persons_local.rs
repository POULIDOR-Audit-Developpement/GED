// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests identités LOCALES clients/salariés (design
//! 2026-12-02-ged-identites-locales, Task 1) — sortie de proxy-metier :
//! - lookup local (`GET /api/persons/lookup`) : ILIKE nom/prénom/
//!   dossier_ref sur `persons` ACTIVES, `degraded:false` toujours (plus de
//!   repli réseau), clés épinglées camelCase + `dossierRef` (les clés
//!   Philia ville/dateNaissance/telephone/agencyId/cachedAt à null) ;
//! - CRUD (`POST`/`PUT`/`DELETE /api/persons*`, MANAGER) : création,
//!   renommage propagé aux documents rattachés (+ job `sync` Meili par
//!   document touché), suppression dure refusée (409) si des documents
//!   sont rattachés ;
//! - migration 017 : table `persons` restaurée, `person_cache` supprimée,
//!   CHECK `ai_suggestions_kind_check` élargi à 'identity', CHECK
//!   `ai_events_event_check` élargi à 'identity_auto'.
//!
//! Skip gracieux sans `DATABASE_URL` (parité harness common).

mod common;

use std::sync::Arc;

use common::{
    app_router, apply_app_migrations, file_part, fresh_pool, grant_domains, multipart_request,
    request, serve, setup_test_db, state_with_jwks_isolated, teardown_db, test_config, text_part,
};
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::MockServer;

/// id du type seedé `contrat` (both) — migration 001 (miroir test_documents).
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

/// Contexte de test : router + state + tokens + DB jetable.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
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

/// Montage complet : DB jetable + HUB simulé (JWKS) + router de l'app.
/// Aucun service M2M requis : la recherche et la résolution d'identités
/// sont 100 % locales (design 2026-12-02). `None` → DB absente (skip).
async fn mount() -> Option<Ctx> {
    let db = setup_test_db().await?;
    let hub = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let cfg = test_config(&hub);
    let registry_storage = tempfile::tempdir().expect("tempdir registry").keep();
    let state = state_with_jwks_isolated(&hub, pool, &key, cfg, registry_storage).await;
    // Cloisonnement v2 (miroir test_documents) : habilitations en BASE pour
    // les subs manager/user — les uploads rattachés traversent le garde
    // domaine (contrôle positif).
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    let viewer = common::token_for(&key, "obs", "viewer");
    Some(Ctx {
        router: app_router(state.clone()),
        state,
        manager,
        user,
        viewer,
        db_name: db.name,
    })
}

/// POST /api/persons → (status, body).
async fn create_person(
    ctx: &Ctx,
    token: Option<&str>,
    body: Value,
) -> (axum::http::StatusCode, Value) {
    serve(
        ctx.router.clone(),
        request("POST", "/api/persons", token, Some(body)),
    )
    .await
}

/// Dépose UN document rattaché à (ext_kind, ext_id) — miroir test_documents.
/// UPLOADS_DIR par défaut du harness (/tmp/ged-am-tests) : suffisant pour
/// ces tests (le fichier est écrit, jamais relu ici).
async fn upload_attached(ctx: &Ctx, ext_kind: &str, ext_id: &str) -> String {
    let parts = [
        file_part(
            "files",
            "contrat.pdf",
            "application/pdf",
            b"contrat".to_vec(),
        ),
        text_part("ext_kind", ext_kind),
        text_part("ext_id", ext_id),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "prérequis upload rattaché : {body}");
    body["items"][0]["id"]
        .as_str()
        .expect("id du document créé")
        .to_string()
}

// ---------------------------------------------------------------------------
// Lookup local : recherche, filtre kind, validations, rôles
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lookup_searches_local_persons() {
    let Some(ctx) = mount().await else { return };

    // Création : 1 client + 1 salarié homonyme (désambiguïsation par kind).
    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({
            "kind": "client",
            "nom": "MARTIN",
            "prenom": "Claire",
            "dossierRef": "D-2026-042",
            "notes": "Cliente depuis 2024",
        }),
    )
    .await;
    assert_eq!(status, 201, "création client : {body}");
    let client_id = body["id"].as_str().expect("id fiche créée").to_string();
    assert_eq!(client_id.len(), 36, "id VARCHAR(36) uuid4 : {client_id}");
    assert_eq!(body["kind"], "client");
    assert_eq!(body["nom"], "MARTIN");
    assert_eq!(body["prenom"], "Claire");
    assert_eq!(body["dossierRef"], "D-2026-042");
    assert_eq!(body["notes"], "Cliente depuis 2024");
    assert_eq!(body["actif"], json!(true), "actif par défaut");

    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "salarie", "nom": "MARTIN", "prenom": "Claire"}),
    )
    .await;
    assert_eq!(status, 201, "création salarié : {body}");
    let salarie_id = body["id"].as_str().expect("id").to_string();

    // Lookup SANS kind : les DEUX homonymes (tri par nom, prenom).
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
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["degraded"], json!(false), "jamais dégradé en local");
    let results = body["results"].as_array().expect("results array");
    assert_eq!(results.len(), 2, "homonymes des deux kinds : {body}");

    // Item : clés épinglées (9 Philia + dossierRef) — les clés sans colonne
    // locale sont NULL, dossierRef présent.
    let item = results
        .iter()
        .find(|i| i["extId"] == json!(client_id))
        .expect("fiche cliente dans les résultats");
    for key in [
        "kind",
        "extId",
        "nom",
        "prenom",
        "ville",
        "dateNaissance",
        "telephone",
        "agencyId",
        "cachedAt",
        "dossierRef",
    ] {
        assert!(
            item.get(key).is_some(),
            "clé épinglée '{key}' absente : {item}"
        );
    }
    assert_eq!(
        item.as_object().unwrap().len(),
        10,
        "aucune clé extra : {item}"
    );
    assert_eq!(item["extId"], client_id, "extId = id de la fiche locale");
    assert_eq!(item["nom"], "MARTIN");
    assert_eq!(item["prenom"], "Claire");
    assert_eq!(item["dossierRef"], "D-2026-042", "dossierRef ajouté");
    for key in [
        "ville",
        "dateNaissance",
        "telephone",
        "agencyId",
        "cachedAt",
    ] {
        assert_eq!(item[key], Value::Null, "clé Philia '{key}' à null : {item}");
    }

    // Filtre kind : salarie → SEULEMENT la fiche salariée.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/persons/lookup?q=martin&kind=salarie",
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let results = body["results"].as_array().expect("results");
    assert_eq!(results.len(), 1, "filtre kind : {body}");
    assert_eq!(results[0]["extId"], salarie_id);
    assert_eq!(results[0]["kind"], "salarie");

    // Recherche par dossier_ref (ILIKE) : la fiche cliente remonte.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/persons/lookup?q=2026-04",
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let results = body["results"].as_array().expect("results");
    assert_eq!(results.len(), 1, "recherche par dossierRef : {body}");
    assert_eq!(results[0]["extId"], client_id);

    // q 1 caractère → 422 message épinglé (validation conservée byte-exact).
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/persons/lookup?q=m", Some(&ctx.manager), None),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"],
        json!("Recherche trop courte (2 caractères minimum)"),
        "message épinglé : {body}"
    );

    // Défaut seuil persons_lookup=user (design 2026-12-02-fiche-personne,
    // gate DYNAMIQUE au-dessus du route_layer VIEWER) : le user passe.
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/persons/lookup?q=martin", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 200, "lookup ouvert au user (défaut) : {body}");
    let results = body["results"].as_array().expect("results");
    assert_eq!(
        results.len(),
        2,
        "le user voit les mêmes résultats : {body}"
    );

    // viewer (< seuil user) → 403 dynamique byte-exact (format auth.rs:1119
    // répliqué : « Requis: user » = le seuil, « Actuel: viewer » = le rôle).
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
        "message byte-exact hub-client"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Suppression : 409 si des documents rattachés, 204 sinon
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delete_person_with_documents_is_409() {
    let Some(ctx) = mount().await else { return };

    // Fiche A : rattachée à un document → suppression dure REFUSÉE (409).
    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "client", "nom": "DUPONT", "prenom": "Eve"}),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let attached_id = body["id"].as_str().expect("id").to_string();
    let doc_id = upload_attached(&ctx, "client", &attached_id).await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/persons/{attached_id}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(
        body["detail"],
        json!("Impossible : 1 document(s) rattaché(s) à cette personne"),
        "message 409 épinglé : {body}"
    );
    // La fiche existe toujours.
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM persons WHERE id = $1")
        .bind(&attached_id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("lecture persons");
    assert_eq!(count, 1, "fiche rattachée : jamais supprimée");
    let _ = doc_id;

    // Fiche B : sans document → suppression dure OK (204, corps vide).
    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "salarie", "nom": "LEMOINE", "prenom": "Ada"}),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let free_id = body["id"].as_str().expect("id").to_string();
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/persons/{free_id}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 204, "{body}");
    assert_eq!(body, Value::Null, "204 sans corps : {body}");
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM persons WHERE id = $1")
        .bind(&free_id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("lecture persons");
    assert_eq!(count, 0, "fiche libre : supprimée");

    // Fiche inconnue → 404.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            "/api/persons/00000000-0000-0000-0000-00000000000a",
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404, "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Renommage : propagation ext_nom/ext_prenom + job sync Meili par document
// ---------------------------------------------------------------------------

#[tokio::test]
async fn renaming_person_propagates_and_schedules_sync() {
    let Some(ctx) = mount().await else { return };

    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "client", "nom": "DUPONT", "prenom": "Eve"}),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let person_id = body["id"].as_str().expect("id").to_string();
    let doc_id = upload_attached(&ctx, "client", &person_id).await;

    // Snapshot AVANT renommage : ext_nom=DUPONT.
    let (ext_nom, ext_prenom): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT ext_nom, ext_prenom FROM documents WHERE id = $1")
            .bind(&doc_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture document");
    assert_eq!(
        (ext_nom.as_deref(), ext_prenom.as_deref()),
        (Some("DUPONT"), Some("Eve")),
        "snapshot initial à l'upload"
    );

    // PUT : renommage (nom modifié, prénom inchangé) + notes + actif true.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/persons/{person_id}"),
            Some(&ctx.manager),
            Some(json!({
                "kind": "client",
                "nom": "DUPONT-Roche",
                "prenom": "Eve",
                "notes": "Mariage — nom d'usage",
                "actif": true,
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["nom"], "DUPONT-Roche", "{body}");
    assert_eq!(body["id"], json!(person_id));

    // Le document rattaché suit (ext_nom/ext_prenom mis à jour).
    let (ext_nom, ext_prenom): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT ext_nom, ext_prenom FROM documents WHERE id = $1")
            .bind(&doc_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture document");
    assert_eq!(
        (ext_nom.as_deref(), ext_prenom.as_deref()),
        (Some("DUPONT-Roche"), Some("Eve")),
        "propagation du renommage au snapshot du document"
    );

    // ≥ 1 job `sync` Meili enfilé pour ce document (l'index doit suivre).
    let (sync_jobs,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'")
            .bind(&doc_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture jobs");
    assert!(
        sync_jobs >= 1,
        "job sync Meili par document touché : {sync_jobs}"
    );

    // PUT fiche inconnue → 404.
    let (status, _) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            "/api/persons/00000000-0000-0000-0000-00000000000b",
            Some(&ctx.manager),
            Some(json!({"kind": "client", "nom": "X", "prenom": "Y"})),
        ),
    )
    .await;
    assert_eq!(status, 404, "PUT inconnu : 404");

    // 422 kind invalide à la création.
    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "inconnu", "nom": "X", "prenom": "Y"}),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert!(
        body["detail"].is_string(),
        "422 forme {{\"detail\": …}} : {body}"
    );

    // 422 nom/prénom vides.
    let (status, _) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "client", "nom": "   ", "prenom": "Y"}),
    )
    .await;
    assert_eq!(status, 422, "nom vide : 422");

    ctx.teardown().await;
}

/// Review fix 1 (round 1) : un PUT qui change LE KIND ET le nom doit
/// quand même propager le renommage aux documents rattachés. Les documents
/// gardent leur `ext_kind` d'origine (le kind n'est PAS propagé) — une
/// propagation filtrée sur `ext_kind` muetterait : le filtre correct est
/// `ext_id` seul (id uuid4, PK de persons : unique à travers les kinds).
#[tokio::test]
async fn renaming_with_kind_change_still_propagates() {
    let Some(ctx) = mount().await else { return };

    // Fiche cliente + document rattaché SOUS LE KIND CLIENT.
    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "client", "nom": "MARTIN", "prenom": "Claire"}),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let person_id = body["id"].as_str().expect("id").to_string();
    let doc_id = upload_attached(&ctx, "client", &person_id).await;

    // PUT #1 : kind client→salarie ET correction du nom DANS LE MÊME PUT.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/persons/{person_id}"),
            Some(&ctx.manager),
            Some(json!({
                "kind": "salarie",
                "nom": "MARTIN-Laure",
                "prenom": "Claire",
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "PUT kind+nom : {body}");
    assert_eq!(body["kind"], "salarie", "{body}");

    // Le document suit (ext_nom/ext_prenom) même si son ext_kind reste
    // 'client' (le kind n'est pas propagé — sémantique assumée).
    let (ext_kind, ext_nom, ext_prenom): (Option<String>, Option<String>, Option<String>) =
        sqlx::query_as("SELECT ext_kind, ext_nom, ext_prenom FROM documents WHERE id = $1")
            .bind(&doc_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture document");
    assert_eq!(
        ext_kind.as_deref(),
        Some("client"),
        "kind du document inchangé"
    );
    assert_eq!(
        (ext_nom.as_deref(), ext_prenom.as_deref()),
        (Some("MARTIN-Laure"), Some("Claire")),
        "propagation du renommage malgré le changement de kind"
    );
    let (sync_jobs,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'")
            .bind(&doc_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture jobs");
    assert!(
        sync_jobs >= 1,
        "≥ 1 job sync après le PUT kind+nom : {sync_jobs}"
    );

    // PUT #2 (SUIVANT, sans changement de kind) : un second renommage
    // propage ENCORE — les documents portent toujours ext_kind='client'
    // alors que la fiche est désormais 'salarie' : un filtre ext_kind
    // muetterait aussi dans ce cas cross-PUT.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/persons/{person_id}"),
            Some(&ctx.manager),
            Some(json!({
                "kind": "salarie",
                "nom": "MARTIN-Roche",
                "prenom": "Claire",
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "PUT renommage suivant : {body}");
    let (ext_nom, ext_prenom): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT ext_nom, ext_prenom FROM documents WHERE id = $1")
            .bind(&doc_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture document");
    assert_eq!(
        (ext_nom.as_deref(), ext_prenom.as_deref()),
        (Some("MARTIN-Roche"), Some("Claire")),
        "propagation cross-PUT (ext_kind document ≠ kind fiche)"
    );
    let (sync_jobs,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'")
            .bind(&doc_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture jobs");
    assert!(
        sync_jobs >= 2,
        "≥ 2 jobs sync après les deux renommages : {sync_jobs}"
    );

    ctx.teardown().await;
}

/// Désactive une fiche (PUT actif=false) — pin du corps minimal accepté.
async fn deactivate_person(ctx: &Ctx, id: &str, kind: &str, nom: &str, prenom: &str) {
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/persons/{id}"),
            Some(&ctx.manager),
            Some(json!({"kind": kind, "nom": nom, "prenom": prenom, "actif": false})),
        ),
    )
    .await;
    assert_eq!(status, 200, "désactivation : {body}");
    assert_eq!(body["actif"], json!(false), "fiche désactivée : {body}");
}

/// Dépose UN document SANS identité rattachée (document général).
async fn upload_unattached(ctx: &Ctx) -> String {
    let parts = [
        file_part("files", "general.pdf", "application/pdf", b"g".to_vec()),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "prérequis upload général : {body}");
    body["items"][0]["id"]
        .as_str()
        .expect("id du document créé")
        .to_string()
}

// ---------------------------------------------------------------------------
// Réactivation (follow-ups reviews v0.24.0) — lookup `actif` + attach refusé
// ---------------------------------------------------------------------------

/// `?actif=false` → inactives UNIQUEMENT (défaut : actives seulement). La
/// réactivation (Task 3 front) passe par ce filtre pour lister les fiches
/// désactivées — une fiche désactivée disparaît du lookup par défaut mais
/// reste listable explicitement.
#[tokio::test]
async fn lookup_actif_false_lists_inactive_only() {
    let Some(ctx) = mount().await else { return };

    // 2 fiches homonymes : l'une reste active, l'autre est désactivée.
    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "client", "nom": "MARTIN", "prenom": "Eve"}),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let active_id = body["id"].as_str().expect("id").to_string();

    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "salarie", "nom": "MARTIN", "prenom": "Leo"}),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let inactive_id = body["id"].as_str().expect("id").to_string();
    deactivate_person(&ctx, &inactive_id, "salarie", "MARTIN", "Leo").await;

    // Défaut (pas de param) : actives SEULEMENT.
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
    assert_eq!(status, 200, "{body}");
    let results = body["results"].as_array().expect("results");
    assert_eq!(results.len(), 1, "défaut : actives seulement : {body}");
    assert_eq!(results[0]["extId"], active_id);

    // `actif=true` explicite : identique au défaut.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/persons/lookup?q=martin&actif=true",
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let results = body["results"].as_array().expect("results");
    assert_eq!(results.len(), 1, "actif=true explicite : {body}");
    assert_eq!(results[0]["extId"], active_id);

    // `actif=false` : inactives UNIQUEMENT (l'active disparaît).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/persons/lookup?q=martin&actif=false",
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let results = body["results"].as_array().expect("results");
    assert_eq!(
        results.len(),
        1,
        "actif=false : inactives seulement : {body}"
    );
    assert_eq!(results[0]["extId"], inactive_id, "{body}");
    assert_eq!(results[0]["nom"], "MARTIN");

    // La désactivation ne casse pas la recherche par dossier_ref : une
    // inactive est trouvée par `actif=false` sur son dossier aussi.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/persons/{inactive_id}"),
            Some(&ctx.manager),
            Some(json!({
                "kind": "salarie", "nom": "MARTIN", "prenom": "Leo",
                "dossierRef": "D-2026-099", "actif": false,
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/persons/lookup?q=2026-09&actif=false",
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let results = body["results"].as_array().expect("results");
    assert_eq!(results.len(), 1, "inactive trouvée par dossierRef : {body}");
    assert_eq!(results[0]["extId"], inactive_id);

    ctx.teardown().await;
}

/// Review follow-up : une fiche DÉSACTIVÉE ne peut plus recevoir de
/// rattachement — 422 « Fiche désactivée » à l'upload ET au PUT (les deux
/// passent par `resolve_identity_or_422`). Rien n'est écrit.
#[tokio::test]
async fn attach_refuses_deactivated_person() {
    let Some(ctx) = mount().await else { return };

    // Fiche désactivée.
    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "client", "nom": "DUPONT", "prenom": "Eve"}),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let person_id = body["id"].as_str().expect("id").to_string();
    deactivate_person(&ctx, &person_id, "client", "DUPONT", "Eve").await;

    // Upload rattaché → 422 « Fiche désactivée ».
    let parts = [
        file_part("files", "contrat.pdf", "application/pdf", b"c".to_vec()),
        text_part("ext_kind", "client"),
        text_part("ext_id", &person_id),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Fiche désactivée"}),
        "message épinglé : {body}"
    );

    // PUT d'un document existant vers la fiche désactivée → même 422.
    let doc_id = upload_unattached(&ctx).await;
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"ext_kind": "client", "ext_id": person_id})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Fiche désactivée"}),
        "PUT : message épinglé : {body}"
    );

    // Rien n'est écrit : aucun document rattaché à la fiche désactivée.
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM documents WHERE ext_id = $1")
        .bind(&person_id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("lecture documents");
    assert_eq!(count, 0, "aucun rattachement : {count}");

    ctx.teardown().await;
}

/// Sème une suggestion `identity` (état laissé par une analyse antérieure
/// — INSERT direct, miroir test_identity_job).
async fn seed_identity_suggestion(ctx: &Ctx, doc_id: &str, result: Value) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO ai_suggestions (id, document_id, kind, result) \
         VALUES ($1, $2, 'identity', $3)",
    )
    .bind(&id)
    .bind(doc_id)
    .bind(result)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT ai_suggestions identity");
    id
}

/// Review follow-up (round v0.23) : supprimer une fiche PURGE les
/// suggestions `identity` dont les `matches` contiennent son id — jamais de
/// suggestion orpheline pointant vers une fiche disparue (l'humain ne doit
/// pas « choisir » une identité qui n'existe plus). Les suggestions SANS
/// l'id restent intactes.
#[tokio::test]
async fn delete_person_purges_identity_suggestions() {
    let Some(ctx) = mount().await else { return };

    // p1 rattachée au doc (donc non supprimable), p2 homonyme libre.
    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "client", "nom": "DUPONT", "prenom": "Eve"}),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let p1 = body["id"].as_str().expect("id").to_string();
    let doc_id = upload_attached(&ctx, "client", &p1).await;

    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "client", "nom": "DUPONT", "prenom": "Marie"}),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let p2 = body["id"].as_str().expect("id").to_string();

    // Suggestion {matches} contenant p1 ET p2 (homonymes d'une analyse
    // antérieure) + une suggestion SANS p2 sur un autre document.
    let tainted = seed_identity_suggestion(
        &ctx,
        &doc_id,
        json!({"matches": [
            {"id": p1, "kind": "client", "nom": "DUPONT", "prenom": "Eve", "dossierRef": null},
            {"id": p2, "kind": "client", "nom": "DUPONT", "prenom": "Marie", "dossierRef": null}
        ]}),
    )
    .await;
    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "salarie", "nom": "MARTIN", "prenom": "Leo"}),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let p3 = body["id"].as_str().expect("id").to_string();
    let other_doc = upload_unattached(&ctx).await;
    let untouched = seed_identity_suggestion(
        &ctx,
        &other_doc,
        json!({"matches": [
            {"id": p1, "kind": "client", "nom": "DUPONT", "prenom": "Eve", "dossierRef": null},
            {"id": p3, "kind": "salarie", "nom": "MARTIN", "prenom": "Leo", "dossierRef": null}
        ]}),
    )
    .await;

    // DELETE p2 (aucun document rattaché) → 204 + purge de la suggestion
    // « entachée ».
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/persons/{p2}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 204, "{body}");

    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM ai_suggestions WHERE id = $1")
        .bind(&tainted)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("lecture ai_suggestions");
    assert_eq!(count, 0, "suggestion contenant p2 : purgée");

    // La suggestion SANS p2 reste intacte (p1 ET p3 toujours présents).
    let (result,): (Value,) = sqlx::query_as("SELECT result FROM ai_suggestions WHERE id = $1")
        .bind(&untouched)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("lecture suggestion intacte");
    let matches = result["matches"].as_array().expect("matches");
    assert_eq!(matches.len(), 2, "suggestion sans p2 : intacte : {result}");
    assert_eq!(matches[0]["id"], json!(p1));
    assert_eq!(matches[1]["id"], json!(p3));

    // p1 reste non supprimable (documents rattachés) : 409 inchangé.
    let (status, _) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/persons/{p1}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 409, "p1 rattachée : 409 inchangé");

    ctx.teardown().await;
}

/// Review follow-up (round v0.23) : renommer une fiche RAFRAÎCHIT les
/// copies nom/prénom dans les suggestions `identity` existantes — la carte
/// de choix affiche le nom À JOUR (read-modify-write Rust ; dossierRef et
/// kind intacts ; les matches d'AUTRES fiches ne bougent pas).
#[tokio::test]
async fn rename_refreshes_identity_suggestion() {
    let Some(ctx) = mount().await else { return };

    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "client", "nom": "DUPONT", "prenom": "Eve", "dossierRef": "D-1"}),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let p1 = body["id"].as_str().expect("id").to_string();
    let doc_id = upload_attached(&ctx, "client", &p1).await;
    let (status, body) = create_person(
        &ctx,
        Some(&ctx.manager),
        json!({"kind": "salarie", "nom": "MARTIN", "prenom": "Leo"}),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let p3 = body["id"].as_str().expect("id").to_string();

    // Suggestion d'homonymes posée AVANT le renommage.
    let suggestion = seed_identity_suggestion(
        &ctx,
        &doc_id,
        json!({"matches": [
            {"id": p1, "kind": "client", "nom": "DUPONT", "prenom": "Eve", "dossierRef": "D-1"},
            {"id": p3, "kind": "salarie", "nom": "MARTIN", "prenom": "Leo", "dossierRef": null}
        ]}),
    )
    .await;

    // Renommage (nom ET prénom changés) → la suggestion suit.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/persons/{p1}"),
            Some(&ctx.manager),
            Some(json!({
                "kind": "client", "nom": "DUPONT-Roche", "prenom": "Hélène",
                "dossierRef": "D-1",
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    let (result,): (Value,) = sqlx::query_as("SELECT result FROM ai_suggestions WHERE id = $1")
        .bind(&suggestion)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("lecture suggestion rafraîchie");
    let matches = result["matches"].as_array().expect("matches");
    assert_eq!(matches.len(), 2, "aucun match ajouté/retiré : {result}");
    let (first, second) = (
        matches
            .iter()
            .find(|m| m["id"] == json!(p1))
            .expect("match p1"),
        matches
            .iter()
            .find(|m| m["id"] == json!(p3))
            .expect("match p3"),
    );
    assert_eq!(
        first["nom"],
        json!("DUPONT-Roche"),
        "copie nom rafraîchie : {result}"
    );
    assert_eq!(
        first["prenom"],
        json!("Hélène"),
        "copie prénom rafraîchie : {result}"
    );
    assert_eq!(first["kind"], json!("client"), "kind intact : {result}");
    assert_eq!(
        first["dossierRef"],
        json!("D-1"),
        "dossierRef intact : {result}"
    );
    assert_eq!(
        second["nom"],
        json!("MARTIN"),
        "match d'une autre fiche : intact : {result}"
    );
    assert_eq!(second["prenom"], json!("Leo"), "{result}");

    ctx.teardown().await;
}

/// Pin 401 byte-exact sur le sous-router persons (follow-ups reviews v0.24)
/// : sans token, la gate hub-client du `route_layer` répond 401
/// `{"detail":"Token d'authentification requis"}` — JAMAIS réécrit ici.
#[tokio::test]
async fn persons_router_pin_401_without_token() {
    let Some(ctx) = mount().await else { return };
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", "/api/persons/lookup?q=martin", None, None),
    )
    .await;
    assert_eq!(status, 401, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Token d'authentification requis"}),
        "401 byte-exact hub-client : {body}"
    );
    ctx.teardown().await;
}

/// Fix TOCTOU (follow-ups reviews v0.24) : `deactivate_delete` est passé
/// single-statement (`DELETE … WHERE NOT EXISTS (…)` — la garde documents
/// est évaluée DANS le DELETE, plus de fenêtre count-then-delete). Contrat
/// INCHANGÉ, épinglé en appel direct : `Blocked(n)` si des documents vivants
/// sont rattachés (rien supprimé), `Deleted` sinon (ligne supprimée).
#[tokio::test]
async fn deactivate_delete_outcomes_unchanged() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;

    sqlx::query(
        "INSERT INTO persons (id, kind, nom, prenom) VALUES ('p1', 'client', 'DUPONT', 'Eve')",
    )
    .execute(&pool)
    .await
    .expect("INSERT p1");
    sqlx::query(
        "INSERT INTO persons (id, kind, nom, prenom) VALUES ('p2', 'client', 'MARTIN', 'Leo')",
    )
    .execute(&pool)
    .await
    .expect("INSERT p2");
    // p1 rattachée à un document VIVANT ; un document SOFT-DELETED (p2) ne
    // bloque PAS (deleted_at IS NULL dans la garde).
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, \
         size_bytes, sha256, uploaded_by, ext_source, ext_kind, ext_id, ext_nom, ext_prenom) \
         VALUES ('d1', NULL, 't', 'f.pdf', '/tmp/f.pdf', 1, '00', 'tester', \
         'local', 'client', 'p1', 'DUPONT', 'Eve')",
    )
    .execute(&pool)
    .await
    .expect("INSERT document vivant rattaché à p1");
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, \
         size_bytes, sha256, uploaded_by, ext_source, ext_kind, ext_id, ext_nom, ext_prenom, \
         deleted_at) \
         VALUES ('d2', NULL, 't', 'g.pdf', '/tmp/g.pdf', 1, '01', 'tester', \
         'local', 'client', 'p2', 'MARTIN', 'Leo', NOW())",
    )
    .execute(&pool)
    .await
    .expect("INSERT document soft-deleted rattaché à p2");

    // p1 : documents vivants → Blocked(1), ligne INTACTE.
    use ged_am::persons::{deactivate_delete, DeleteOutcome};
    let outcome = deactivate_delete(&pool, "p1")
        .await
        .expect("deactivate_delete p1");
    assert_eq!(
        outcome,
        DeleteOutcome::Blocked(1),
        "vivants → Blocked(n) : {outcome:?}"
    );
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM persons WHERE id = 'p1'")
        .fetch_one(&pool)
        .await
        .expect("lecture persons");
    assert_eq!(count, 1, "Blocked : rien supprimé");

    // p2 : SEUL document soft-deleted → Deleted, ligne supprimée.
    let outcome = deactivate_delete(&pool, "p2")
        .await
        .expect("deactivate_delete p2");
    assert_eq!(
        outcome,
        DeleteOutcome::Deleted,
        "soft-deleted seul → Deleted : {outcome:?}"
    );
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM persons WHERE id = 'p2'")
        .fetch_one(&pool)
        .await
        .expect("lecture persons");
    assert_eq!(count, 0, "Deleted : ligne supprimée");

    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// Migration 017 — état FINAL après toutes les migrations
// ---------------------------------------------------------------------------

#[tokio::test]
async fn migration_017_drops_person_cache_and_adds_persons() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;

    // `persons` restaurée (schéma v0.3) : table présente + ligne insérable.
    let exists: (Option<String>,) = sqlx::query_as("SELECT to_regclass('persons')::text")
        .fetch_one(&pool)
        .await
        .expect("to_regclass persons");
    assert!(
        exists.0.is_some(),
        "table persons doit exister : {exists:?}"
    );
    sqlx::query(
        "INSERT INTO persons (id, kind, nom, prenom) VALUES ('p1', 'client', 'DUPONT', 'Eve')",
    )
    .execute(&pool)
    .await
    .expect("INSERT persons (kind client)");
    sqlx::query(
        "INSERT INTO persons (id, kind, nom, prenom) VALUES ('p2', 'salarie', 'MARTIN', 'Claire')",
    )
    .execute(&pool)
    .await
    .expect("INSERT persons (kind salarie)");
    let bad = sqlx::query(
        "INSERT INTO persons (id, kind, nom, prenom) VALUES ('p3', 'inconnu', 'X', 'Y')",
    )
    .execute(&pool)
    .await;
    assert!(
        bad.is_err(),
        "CHECK persons kind : 'inconnu' doit être rejeté"
    );

    // `person_cache` supprimée par la 017 (to_regclass NULL).
    let cache: (Option<String>,) = sqlx::query_as("SELECT to_regclass('person_cache')::text")
        .fetch_one(&pool)
        .await
        .expect("to_regclass person_cache");
    assert!(
        cache.0.is_none(),
        "table person_cache doit être supprimée : {cache:?}"
    );

    // Un document rattaché (pour les FK ai_*) + CHECK élargis.
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, \
         size_bytes, sha256, uploaded_by) \
         VALUES ('d1', NULL, 't', 'f.pdf', '/tmp/f.pdf', 1, '00', 'tester')",
    )
    .execute(&pool)
    .await
    .expect("INSERT document");

    // CHECK ai_suggestions_kind_check : kind 'identity' accepté.
    sqlx::query(
        "INSERT INTO ai_suggestions (id, document_id, kind, result) \
         VALUES ('s1', 'd1', 'identity', '{\"matches\":[]}'::jsonb)",
    )
    .execute(&pool)
    .await
    .expect("CHECK ai_suggestions kind : 'identity' doit être accepté");
    let bad_kind = sqlx::query(
        "INSERT INTO ai_suggestions (id, document_id, kind, result) \
         VALUES ('s2', 'd1', 'inconnu', '{}'::jsonb)",
    )
    .execute(&pool)
    .await;
    assert!(
        bad_kind.is_err(),
        "CHECK ai_suggestions kind : 'inconnu' rejeté"
    );

    // CHECK ai_events_event_check : event 'identity_auto' accepté.
    sqlx::query(
        "INSERT INTO ai_events (id, document_id, event) VALUES ('e1', 'd1', 'identity_auto')",
    )
    .execute(&pool)
    .await
    .expect("CHECK ai_events event : 'identity_auto' doit être accepté");
    let bad_event = sqlx::query(
        "INSERT INTO ai_events (id, document_id, event) VALUES ('e2', 'd1', 'inconnu')",
    )
    .execute(&pool)
    .await;
    assert!(
        bad_event.is_err(),
        "CHECK ai_events event : 'inconnu' rejeté"
    );

    // Le job 'identity' est enfilable (CHECK jobs_job_type_check élargi —
    // sinon tout l'enqueue du job serait rejeté en silence).
    sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ('j1', 'd1', 'identity')")
        .execute(&pool)
        .await
        .expect("CHECK jobs job_type : 'identity' doit être accepté");

    // Un document GÉNÉRAL reste insérable SANS ext_source (CHECK
    // documents_ext_complete inchangée — tout-ou-rien ; aucune colonne
    // documents n'a reçu de défaut qui casserait les INSERT omettant
    // ext_source).
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, \
         size_bytes, sha256, uploaded_by) \
         VALUES ('d2', NULL, 't', 'f2.pdf', '/tmp/f2.pdf', 1, '00', 'tester')",
    )
    .execute(&pool)
    .await
    .expect("INSERT document général sans ext_source");

    teardown_db(&db.name).await;
}
