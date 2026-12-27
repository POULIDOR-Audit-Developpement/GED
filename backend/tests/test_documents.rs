// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests API des documents (Task 7, plan 2026-11-20-ged-am) — spec GED §4/§5/§8.
//!
//! Pinés (Review Focus 1 et 2 du plan) :
//! - upload multipart manager → 201 tableau nu de `DocumentItem`,
//!   `stored_path` JAMAIS exposé, sha256 64 car., fichier réellement sous
//!   `{UPLOADS_DIR}/{ext_kind|general}/{ext_id|none}/{type_code}/` (chemin
//!   serveur) ;
//! - Task 6 (upload typé) : ext_kind+ext_id ENSEMBLE, résolution SERVEUR
//!   LOCALE de l'identité (lecture `persons` par id — design
//!   2026-12-02-ged-identites-locales, sortie de proxy-metier ; id inconnu
//!   → 422 fail-closed), snapshot jamais pris chez le client, cohérence
//!   applies_to/kind → 422, 409 sha256 global + intra-batch inchangés ;
//! - limites config : oversize (GED_MAX_FILE_SIZE_BYTES=10) → 422, 11
//!   fichiers → 422 « Trop de fichiers » ;
//! - filtres combinables, `q` ILIKE sur titre/filename/NOM DE L'IDENTITÉ ;
//! - download roundtrip octets (Content-Type + Content-Disposition), 404
//!   (absent OU deleted OU fichier manquant) ;
//! - soft delete masque des listes, fichier conservé ;
//! - PUT re-valide la cohérence type/kind (kind effectif = identité ext).
//!
//! UPLOADS_DIR surchargé par tempdir PAR test (config map du harness).
//! PostgreSQL réel jetable via `HUB_TEST_DATABASE_URL` (skip gracieux sans).

mod common;

use std::sync::Arc;

use common::{
    app_router_with_ged, apply_app_migrations, file_part, fresh_pool, grant_domains,
    multipart_request, request, serve, serve_raw, setup_test_db, state_with_jwks_isolated,
    teardown_db, test_config, text_part, MpPart,
};
use ged_am::settings::GedSettings;
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::MockServer;

/// id du type seedé `contrat` (both) / `diplome` (salarie) — migration 001.
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";
/// id du type seedé `facture` (both) — migration 006.
const SEED_FACTURE: &str = "85b08343-8246-4b7a-a371-a4559e5b5e82";
const SEED_DIPLOME: &str = "f10f8d85-f5d7-4ff8-bb65-057ccd9e04cf";

/// DocumentItem : 29 clés exactes (colonnes documents exposées +
/// search_status/retention_until/metadata v2 Task 4 + identité externe
/// Task 5 : extKind/extId/extNom/extPrenom/personName — camelCase, miroir
/// du lookup persons — + type_* du type + aiSuggested IA v1 migration 007
/// + aiMetaSuggested IA v2 migration 009, design 2026-11-29 Task 3
/// + aiMetaKeys suivi d'origine par champ, migration 010, design
///   2026-11-30 + aiOptOut opt-out IA au dépôt, migration 021, design
///   2026-12-17-ged-ia-depot-phase1 + sourceApp app déposante, migration 022,
///   design 2026-12-20-ged-phase2) — `stored_path` JAMAIS exposé,
///   `person_id`/`person_*` du JOIN persons disparus (shape unique).
fn assert_document_item_shape(item: &Value) {
    let obj = item.as_object().expect("objet DocumentItem");
    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "aiMetaKeys",
            "aiMetaSuggested",
            "aiOptOut",
            "aiSuggested",
            "created_at",
            "date_debut",
            "date_fin",
            "extId",
            "extKind",
            "extNom",
            "extPrenom",
            "filename",
            "id",
            "metadata",
            "mime_type",
            "notes",
            "personName",
            "retention_until",
            "search_status",
            "sha256",
            "size_bytes",
            "sourceApp",
            "status",
            "titre",
            "type_code",
            "type_id",
            "type_libelle",
            "updated_at",
            "uploaded_by",
        ],
        "shape DocumentItem exacte : {item}"
    );
    assert_eq!(obj.len(), 29, "set de clés épinglé (aucune extra) : {item}");
    assert!(
        obj.get("stored_path").is_none(),
        "stored_path jamais exposé : {item}"
    );
}

/// Nombre d'items d'une réponse de liste — la shape keyset (vague 2
/// Task 6) n'a plus de `total` ni de `page` : les comptes d'items se lisent
/// sur `items` (fenêtres ≤ 100 items, le COUNT a disparu).
fn list_len(list: &Value) -> usize {
    list["items"].as_array().expect("items présents").len()
}

/// Contexte de test : router + state + tokens + tempdir uploads + DB jetable.
/// `hub` sert JWKS (+ endpoints M2M conservés à la parité harness) — la
/// résolution d'identité est LOCALE : aucun faux proxy-metier nécessaire.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    key: rsa::RsaPrivateKey,
    manager: String,
    user: String,
    uploads: tempfile::TempDir,
    db_name: String,
    /// Serveur HUB simulé — conservé vivant pour la parité harness ;
    /// les échanges M2M passent par state.
    #[allow(dead_code)]
    hub: MockServer,
}

/// Montage complet : DB jetable + HUB simulé (JWKS + register + token +
/// discovery sans service — plus aucun service requis pour rattacher) +
/// UPLOADS_DIR en tempdir (surcharge config map) + router de l'app. `None`
/// → DB absente (skip gracieux).
async fn mount(overrides: &[(&str, String)]) -> Option<Ctx> {
    let db = setup_test_db().await?;
    let hub = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let uploads = tempfile::tempdir().expect("tempdir uploads");
    let mut cfg = test_config(&hub);
    cfg.insert(
        "UPLOADS_DIR".to_string(),
        uploads.path().to_string_lossy().to_string(),
    );
    for (key, value) in overrides {
        cfg.insert(key.to_string(), value.clone());
    }
    let registry_storage = tempfile::tempdir().expect("tempdir registry").keep();
    common::mount_hub_m2m(&hub, None, None).await;
    // Settings AVANT le move de cfg (Task 7b) : les overrides GED_*
    // (ex. GED_MAX_FILE_SIZE_BYTES du test oversize) doivent atteindre les
    // handlers via Extension, pas rester dans state.cfg (champ supprimé).
    let ged = Arc::new(GedSettings::from_map(&cfg));
    let state = state_with_jwks_isolated(&hub, pool, &key, cfg, registry_storage).await;
    // Cloisonnement v2 (Task 3) : les fixtures v1 attendent une visibilité
    // complète (habilitations en BASE) — grants rh + medicosocial pour les
    // subs manager/user ; tokens admin/service inchangés (bypass).
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    Some(Ctx {
        router: app_router_with_ged(state.clone(), ged),
        state,
        key,
        manager,
        user,
        uploads,
        db_name: db.name,
        hub,
    })
}

impl Ctx {
    async fn teardown(self) {
        self.state.pool.close().await;
        teardown_db(&self.db_name).await;
    }

    /// Token d'un sub/rôle arbitraire (fixtures de cloisonnement par sub).
    fn token_for(&self, sub: &str, role: &str) -> String {
        common::token_for(&self.key, sub, role)
    }
}

// ---------------------------------------------------------------------------
// Fiches `persons` locales (design 2026-12-02 — sortie de proxy-metier)
// ---------------------------------------------------------------------------

/// Seed direct d'une fiche locale avec id FIXE (l'id devient l'`ext_id`
/// des uploads/PUT) — miroir des anciens helpers mock_pm/seed_cache.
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

/// Upload un fichier unique (contrat par défaut) et retourne (status, body).
/// `ext` = (kind, id) de l'identité externe (Task 6) — fournis ENSEMBLE ou
/// absents ENSEMBLE ; plus aucun champ de fiche interne côté client.
async fn upload_one(
    ctx: &Ctx,
    ext: Option<(&str, &str)>,
    type_id: &str,
    filename: &str,
    bytes: &[u8],
) -> (axum::http::StatusCode, Value) {
    let mut parts: Vec<MpPart> = vec![file_part(
        "files",
        filename,
        "application/pdf",
        bytes.to_vec(),
    )];
    if let Some((kind, id)) = ext {
        parts.push(text_part("ext_kind", kind));
        parts.push(text_part("ext_id", id));
    }
    parts.push(text_part("type_id", type_id));
    serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await
}

/// sha256 hex recalculé localement (indépendance au handler, spec §8).
fn expected_sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// INSERT direct d'un document rattaché à une identité locale (fixtures
/// lecture Task 5 / design 2026-12-02) : retourne l'id.
async fn insert_ext_document(
    ctx: &Ctx,
    type_id: &str,
    ext_kind: &str,
    ext_id: &str,
    nom: &str,
    prenom: Option<&str>,
) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, ext_source, ext_kind, ext_id, ext_nom, ext_prenom) \
         VALUES ($1, $2, $3, $3, $4, 'application/pdf', 10, $5, 'tester', \
         'local', $6, $7, $8, $9)",
    )
    .bind(&id)
    .bind(type_id)
    .bind(format!("Doc {ext_id}"))
    .bind(format!("bulk/{id}.pdf"))
    .bind("0".repeat(64))
    .bind(ext_kind)
    .bind(ext_id)
    .bind(nom)
    .bind(prenom)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct document ext");
    id
}

// ---------------------------------------------------------------------------
// Upload single — 201, shape DocumentItem, fichier sous UPLOADS_DIR (Review
// Focus 1 : chemin serveur, stored_path jamais exposé)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_single_document_201() {
    let Some(ctx) = mount(&[]).await else { return };
    // Fiche locale rattachable (ext_id '42' = id de la fiche, design
    // 2026-12-02 : la résolution est LOCALE, plus aucun appel proxy).
    seed_person(&ctx, "42", "client", "DUPONT", "Eve").await;

    // 401 sans header Authorization (byte-exact hub-client).
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request(
            "/api/documents",
            None,
            &[text_part("type_id", SEED_CONTRAT)],
        ),
    )
    .await;
    assert_eq!(status, 401);
    assert_eq!(body["detail"], "Token d'authentification requis", "{body}");

    // Dépôt ouvert au USER habilité (défaut seuil documents_upload=user,
    // design 2026-12-02-fiche-personne) : alice (rh+medicosocial) dépose un
    // lot typé → 201. Contenu distinct du lot manager (dédoublonnage sha256
    // global — jamais de skip silencieux ici).
    let user_content = b"%PDF-1.4 depot user alice".to_vec();
    let parts = [
        file_part("files", "depot-alice.pdf", "application/pdf", user_content),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.user), &parts),
    )
    .await;
    assert_eq!(status, 201, "dépôt user (seuil user) : {body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 1);

    // Upload manager TYPÉ (identité externe résolue serveur) : métadonnées
    // complètes.
    let content = b"%PDF-1.4 contrat dupont".to_vec();
    let parts = [
        file_part(
            "files",
            "contrat-dupont.pdf",
            "application/pdf",
            content.clone(),
        ),
        text_part("ext_kind", "client"),
        text_part("ext_id", "42"),
        text_part("type_id", SEED_CONTRAT),
        text_part("date_debut", "2026-01-01"),
        text_part("date_fin", "2027-01-01"),
        text_part("notes", "Contrat initial signé"),
        text_part("titre", "Contrat de Dupont"),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");

    // 201 = tableau nu des DocumentItem créés.
    let items = body["items"].as_array().expect("tableau nu : {body}");
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_document_item_shape(item);

    assert_eq!(item["extKind"], "client");
    assert_eq!(item["extId"], "42");
    assert_eq!(item["extNom"], "DUPONT", "snapshot de la fiche locale");
    assert_eq!(item["extPrenom"], "Eve");
    assert_eq!(item["personName"], "DUPONT Eve");
    assert_eq!(item["type_id"], SEED_CONTRAT);
    assert_eq!(item["titre"], "Contrat de Dupont");
    assert_eq!(item["filename"], "contrat-dupont.pdf");
    assert_eq!(item["mime_type"], "application/pdf");
    assert_eq!(item["size_bytes"], content.len() as i64);
    assert_eq!(item["status"], "actif");
    assert_eq!(item["date_debut"], "2026-01-01");
    assert_eq!(item["date_fin"], "2027-01-01");
    assert_eq!(item["notes"], "Contrat initial signé");
    assert_eq!(item["uploaded_by"], "chef", "username Hub du token");
    assert_eq!(item["type_code"], "contrat");
    assert_eq!(item["type_libelle"], "Contrat");

    let sha = item["sha256"].as_str().unwrap();
    assert_eq!(sha.len(), 64, "sha256 CHAR(64) : {sha}");
    assert_eq!(sha, expected_sha256(&content), "empreinte à l'upload");
    let doc_id = item["id"].as_str().unwrap().to_string();
    chrono::DateTime::parse_from_rfc3339(item["created_at"].as_str().unwrap())
        .expect("created_at rfc3339");

    // Source épinglée en base : le rattachement vient de la fiche LOCALE.
    let (ext_source, ext_kind, ext_id): (String, String, String) =
        sqlx::query_as("SELECT ext_source, ext_kind, ext_id FROM documents WHERE id = $1")
            .bind(&doc_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture document");
    assert_eq!(ext_source, "local", "source serveur, jamais le client");
    assert_eq!((ext_kind.as_str(), ext_id.as_str()), ("client", "42"));

    // Fichier réellement sous {UPLOADS_DIR}/client/{ext_id}/contrat/
    // {YYYY}/{MM}/ (arbo UUID pure spec v2 §4), nom {doc_id}.pdf.
    let ym = chrono::Utc::now().date_naive().format("%Y/%m").to_string();
    let expected_file = ctx
        .uploads
        .path()
        .join("client")
        .join("42")
        .join("contrat")
        .join(&ym)
        .join(format!("{doc_id}.pdf"));
    assert!(
        expected_file.exists(),
        "fichier présent : {}",
        expected_file.display()
    );
    let stored = std::fs::read(&expected_file).expect("octets stockés");
    assert_eq!(stored, content, "roundtrip disque");

    // Second upload SANS titre → titre = nom de fichier (défaut du plan).
    let (status, body) = upload_one(
        &ctx,
        Some(("client", "42")),
        SEED_CONTRAT,
        "avenant.pdf",
        b"av",
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let item = &body["items"].as_array().unwrap()[0];
    assert_eq!(
        item["titre"], "avenant.pdf",
        "titre défaut = filename : {item}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 6 — upload typé : résolution SERVEUR LOCALE de l'identité (design
// 2026-12-02-ged-identites-locales : lecture `persons`, sortie proxy-metier)
// ---------------------------------------------------------------------------

/// Upload typé : le snapshot nom/prénom vient de la fiche `persons` LOCALE —
/// les champs client ext_nom/ext_prenom sont IGNORÉS (jamais de confiance au
/// client).
#[tokio::test]
async fn upload_typed_resolves_snapshot_from_persons() {
    let Some(ctx) = mount(&[]).await else { return };
    seed_person(&ctx, "42", "client", "DUPONT", "Eve").await;

    // Le client envoie ext_nom/ext_prenom=FAUX : la réponse porte le nom du
    // MOCK (résolution serveur, snapshot jamais pris chez le client).
    let parts = [
        file_part("files", "contrat.pdf", "application/pdf", b"c".to_vec()),
        text_part("ext_kind", "client"),
        text_part("ext_id", "42"),
        text_part("ext_nom", "FAUX"),
        text_part("ext_prenom", "FAUX"),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let item = &body["items"].as_array().unwrap()[0];
    assert_eq!(
        item["extNom"], "DUPONT",
        "nom du mock, pas du client : {body}"
    );
    assert_eq!(item["extPrenom"], "Eve", "{body}");
    assert_eq!(item["personName"], "DUPONT Eve", "{body}");
    assert_eq!(item["extKind"], "client", "{body}");
    assert_eq!(item["extId"], "42", "{body}");

    // ext_source épinglé en base + snapshot persisté.
    let (ext_source, ext_nom, ext_prenom): (String, String, Option<String>) =
        sqlx::query_as("SELECT ext_source, ext_nom, ext_prenom FROM documents WHERE id = $1")
            .bind(item["id"].as_str().expect("id"))
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture document");
    assert_eq!(ext_source, "local");
    assert_eq!(
        (ext_nom.as_str(), ext_prenom.as_deref()),
        ("DUPONT", Some("Eve"))
    );

    // Id inconnu → 422 fail-closed, RIEN écrit (plus de repli réseau : la
    // résolution est une simple lecture locale).
    let parts = [
        file_part("files", "inconnu.pdf", "application/pdf", b"i".to_vec()),
        text_part("ext_kind", "client"),
        text_part("ext_id", "9999"),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["detail"], json!("Identité inconnue"), "{body}");
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 1, "rien écrit pour l'id inconnu : {list}");

    ctx.teardown().await;
}

/// Identité inconnue (aucune fiche locale pour cet id) → 422 dédié, RIEN
/// écrit (fail-closed : jamais de doc sans identité vérifiée).
#[tokio::test]
async fn upload_typed_unknown_id_is_422() {
    let Some(ctx) = mount(&[]).await else { return };

    let (status, body) = upload_one(
        &ctx,
        Some(("client", "9999")),
        SEED_CONTRAT,
        "unknown.pdf",
        b"n",
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body, json!({"detail": "Identité inconnue"}), "{body}");

    // Rien écrit.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 0, "rien écrit : {list}");
    let entries = std::fs::read_dir(ctx.uploads.path()).expect("volume uploads");
    assert_eq!(entries.count(), 0, "aucun fichier écrit");

    ctx.teardown().await;
}

/// ext_kind et ext_id sont fournis ENSEMBLE ou absents ENSEMBLE — un seul
/// des deux → 422 message exact, sans AUCUNE résolution d'identité.
#[tokio::test]
async fn upload_partial_ext_fields_is_422() {
    let Some(ctx) = mount(&[]).await else { return };

    // ext_kind sans ext_id.
    let parts = [
        file_part("files", "partiel.pdf", "application/pdf", b"p".to_vec()),
        text_part("ext_kind", "client"),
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
        json!({"detail": "ext_kind et ext_id doivent être fournis ensemble"}),
        "{body}"
    );

    // ext_id sans ext_kind → même 422.
    let parts = [
        file_part("files", "partiel.pdf", "application/pdf", b"p".to_vec()),
        text_part("ext_id", "42"),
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
        json!({"detail": "ext_kind et ext_id doivent être fournis ensemble"}),
        "{body}"
    );

    // Requêtes invalides : aucune résolution d'identité (l'upload est
    // refusé AVANT la lecture persons — le 422 de la paire prime).
    let (_, list) = serve(
        ctx.router,
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 0, "rien écrit : {list}");
}

/// Cohérence applies_to du type vs kind de l'identité externe (422, miroir
/// historique fiche) — rien écrit.
#[tokio::test]
async fn upload_applies_to_vs_ext_kind_is_422() {
    let Some(ctx) = mount(&[]).await else { return };
    seed_person(&ctx, "42", "client", "DUPONT", "Eve").await;

    // Type « diplome » (applies_to salarie) sur identité client → 422
    // explicite (la résolution identité a réussi, la cohérence échoue).
    let (status, body) = upload_one(
        &ctx,
        Some(("client", "42")),
        SEED_DIPLOME,
        "diplome.pdf",
        b"diplome bytes",
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Type incohérent : « diplome » ne s'applique pas aux fiches client"}),
        "{body}"
    );

    // Rien écrit : ni ligne (liste vide), ni fichier sur le volume.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 0, "rien écrit : {list}");
    let entries = std::fs::read_dir(ctx.uploads.path()).expect("volume uploads");
    assert_eq!(entries.count(), 0, "aucun fichier écrit");

    ctx.teardown().await;
}

/// Doublons ignorés (design 2026-11-29-ged-upload-bulk) : un contenu
/// identique (SHA-256 global, vivants) n'est plus un 409 — le fichier est
/// IGNORÉ et rapporté dans `skipped`, le reste du dépôt part normalement.
#[tokio::test]
async fn sha256_duplicate_skipped_not_blocking() {
    let Some(ctx) = mount(&[]).await else { return };
    seed_person(&ctx, "42", "client", "DUPONT", "Eve").await;
    let content = b"%PDF-1.4 contrat mixte".to_vec();

    // Premier dépôt TYPÉ → 201.
    let (status, body) = upload_one(
        &ctx,
        Some(("client", "42")),
        SEED_CONTRAT,
        "type.pdf",
        &content,
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let typed_id = body["items"][0]["id"].as_str().unwrap().to_string();
    let typed_titre = body["items"][0]["titre"].as_str().unwrap().to_string();

    // Mêmes octets en dépôt GÉNÉRAL + un fichier NOUVEAU → 201 : le doublon
    // est ignoré (global, typé↔général), le nouveau est créé.
    let parts = [
        file_part("files", "general.pdf", "application/pdf", content.clone()),
        file_part(
            "files",
            "nouveau.pdf",
            "application/pdf",
            b"%PDF-1.4 nouveau".to_vec(),
        ),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["items"].as_array().map(Vec::len), Some(1), "{body}");
    assert_eq!(body["items"][0]["filename"], json!("nouveau.pdf"));
    let skipped = body["skipped"].as_array().expect("skipped : {body}");
    assert_eq!(skipped.len(), 1, "{body}");
    assert_eq!(skipped[0]["filename"], json!("general.pdf"));
    assert_eq!(skipped[0]["reason"], json!("duplicate_existing"));
    assert_eq!(skipped[0]["existing_document_id"], json!(typed_id));
    assert_eq!(skipped[0]["existing_titre"], json!(typed_titre));

    ctx.teardown().await;
}

/// Doublon INTRA-lot : le premier est gardé, les suivants ignorés
/// (`duplicate_in_batch`, existing_* null).
#[tokio::test]
async fn intra_batch_duplicate_first_kept() {
    let Some(ctx) = mount(&[]).await else { return };
    let parts = [
        file_part("files", "a.pdf", "application/pdf", b"same".to_vec()),
        file_part("files", "b.pdf", "application/pdf", b"same".to_vec()),
        file_part("files", "c.pdf", "application/pdf", b"different".to_vec()),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let items = body["items"].as_array().expect("items : {body}");
    assert_eq!(items.len(), 2, "{body}");
    assert_eq!(items[0]["filename"], json!("a.pdf"));
    assert_eq!(items[1]["filename"], json!("c.pdf"));
    let skipped = body["skipped"].as_array().expect("skipped : {body}");
    assert_eq!(skipped.len(), 1, "{body}");
    assert_eq!(skipped[0]["filename"], json!("b.pdf"));
    assert_eq!(skipped[0]["reason"], json!("duplicate_in_batch"));
    assert!(skipped[0]["existing_document_id"].is_null());
    assert!(skipped[0]["existing_titre"].is_null());

    ctx.teardown().await;
}

/// Lot 100 % doublon → 201 `items: []` + skipped renseigné (pas d'erreur),
/// et la liste ne grossit pas.
#[tokio::test]
async fn all_duplicates_skipped_201() {
    let Some(ctx) = mount(&[]).await else { return };
    let content = b"%PDF-1.4 uniquement doublon".to_vec();
    let (status, body) = upload_one(&ctx, None, SEED_CONTRAT, "premier.pdf", &content).await;
    assert_eq!(status, 201, "{body}");

    let parts = [file_part(
        "files",
        "copie.pdf",
        "application/pdf",
        content.clone(),
    )];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["items"], json!([]), "{body}");
    assert_eq!(body["skipped"].as_array().map(Vec::len), Some(1), "{body}");

    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 1, "rien de créé : {list}");

    ctx.teardown().await;
}

/// Alignement `type_ids` après retrait des ignorés : le type des fichiers
/// conservés n'est pas décalé (Review Focus 2).
#[tokio::test]
async fn type_ids_aligned_after_skip() {
    let Some(ctx) = mount(&[]).await else { return };
    // Existant : le contenu du fichier du milieu (doublon à détecter).
    let content_dup = b"%PDF-1.4 doublon centre".to_vec();
    let (status, body) = upload_one(&ctx, None, SEED_CONTRAT, "centre.pdf", &content_dup).await;
    assert_eq!(status, 201, "{body}");

    // Lot [nouveau A, doublon, nouveau C] — type_ids DISTINCTS
    // [facture, contrat, facture] : un décalage d'indices ferait ressortir
    // `contrat` sur A/C (le test ne peut pas passer par accident).
    let parts = [
        file_part("files", "a.pdf", "application/pdf", b"%PDF-1.4 A".to_vec()),
        file_part("files", "b.pdf", "application/pdf", content_dup.clone()),
        file_part("files", "c.pdf", "application/pdf", b"%PDF-1.4 C".to_vec()),
        text_part(
            "type_ids",
            &format!("[\"{SEED_FACTURE}\", \"{SEED_CONTRAT}\", \"{SEED_FACTURE}\"]"),
        ),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let items = body["items"].as_array().expect("items : {body}");
    assert_eq!(items.len(), 2, "{body}");
    assert_eq!(items[0]["filename"], json!("a.pdf"));
    assert_eq!(
        items[0]["type_code"],
        json!("facture"),
        "pas de décalage : {body}"
    );
    assert_eq!(items[1]["filename"], json!("c.pdf"));
    assert_eq!(items[1]["type_code"], json!("facture"), "{body}");
    assert_eq!(body["skipped"].as_array().map(Vec::len), Some(1), "{body}");

    ctx.teardown().await;
}

/// Un fichier ignoré ne passe JAMAIS par la validation de type : son entrée
/// `type_ids` peut être invalide sans 422 (Review Focus 3).
#[tokio::test]
async fn skipped_file_invalid_type_no_422() {
    let Some(ctx) = mount(&[]).await else { return };
    let content_dup = b"%PDF-1.4 doublon".to_vec();
    let (status, body) = upload_one(&ctx, None, SEED_CONTRAT, "centre.pdf", &content_dup).await;
    assert_eq!(status, 201, "{body}");

    let parts = [
        file_part("files", "doublon.pdf", "application/pdf", content_dup),
        file_part(
            "files",
            "nouveau.pdf",
            "application/pdf",
            b"%PDF-1.4 n".to_vec(),
        ),
        text_part(
            "type_ids",
            &format!("[\"00000000-0000-4000-8000-000000000000\", \"{SEED_CONTRAT}\"]"),
        ),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["items"][0]["type_code"], json!("contrat"), "{body}");
    assert_eq!(body["skipped"].as_array().map(Vec::len), Some(1), "{body}");

    ctx.teardown().await;
}

/// Un contenu dont la copie a été soft-deletée (purge RGPD) se redépose
/// normalement (le contrôle ne porte que sur les vivants).
#[tokio::test]
async fn soft_deleted_does_not_skip() {
    let Some(ctx) = mount(&[]).await else { return };
    let content = b"%PDF-1.4 re-deposable".to_vec();
    let (status, body) = upload_one(&ctx, None, SEED_CONTRAT, "v1.pdf", &content).await;
    assert_eq!(status, 201, "{body}");

    sqlx::query("UPDATE documents SET deleted_at = NOW()")
        .execute(&ctx.state.pool)
        .await
        .expect("soft-delete");

    let (status, body) = upload_one(&ctx, None, SEED_CONTRAT, "v2.pdf", &content).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["items"].as_array().map(Vec::len), Some(1), "{body}");
    assert_eq!(body["skipped"], json!([]), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Limites config — oversize (GED_MAX_FILE_SIZE_BYTES) et nb fichiers
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_oversize_422() {
    let Some(ctx) = mount(&[("GED_MAX_FILE_SIZE_BYTES", "10".to_string())]).await else {
        return;
    };

    // 11 octets > limite 10 octets → 422 « Fichier trop volumineux »
    // (détecté PENDANT le streaming, avant tout accès DB/résolution).
    let (status, body) = upload_one(&ctx, None, SEED_CONTRAT, "gros.bin", &[0u8; 11]).await;
    assert_eq!(status, 422, "{body}");
    let detail = body["detail"].as_str().expect("détail string");
    assert!(
        detail.starts_with("Fichier trop volumineux") && detail.contains("gros.bin"),
        "{body}"
    );

    // Rien écrit.
    let (_, list) = serve(
        ctx.router,
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 0, "rien écrit : {list}");
}

#[tokio::test]
async fn upload_too_many_files_422() {
    // Limite épinglée à 10 : le DÉFAUT est 1000 (dépôt en masse), la
    // mécanique du 422 au 11e fichier reste la même (env explicite).
    let Some(ctx) = mount(&[("GED_MAX_FILES_PER_UPLOAD", "10".to_string())]).await else {
        return;
    };

    // 11 parties `files` (GED_MAX_FILES_PER_UPLOAD=10) → 422.
    let mut parts: Vec<MpPart> = (0..11)
        .map(|i| file_part("files", &format!("f{i}.txt"), "text/plain", b"x".to_vec()))
        .collect();
    parts.push(text_part("type_id", SEED_CONTRAT));
    let (status, body) = serve(
        ctx.router,
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Trop de fichiers : 11 (maximum 10)"}),
        "comptage AVANT tout accès DB/écriture : {body}"
    );
}

// ---------------------------------------------------------------------------
// Upload streaming — abort early au fil des parts (FIX I-1, mémoire) :
// la part excédentaire est détectée PENDANT la lecture (le compteur s'arrête
// à maximum+1, le handler ne lit PAS la suite) et aucun fichier temporaire
// ne subsiste sur le volume.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_too_many_files_aborts_early() {
    // Limite épinglée à 10 (le défaut est 1000) : le streaming abandonne
    // dès la part excédentaire (n° 11), sans lire la suite.
    let Some(ctx) = mount(&[("GED_MAX_FILES_PER_UPLOAD", "10".to_string())]).await else {
        return;
    };

    // 12 parties `files` → l'abort part au 11e (la part excédentaire) : le
    // compteur rapporte 11 (maximum 10), pas le total déclaré (12) — preuve
    // que la lecture s'arrête dès la détection (streaming, pas de collecte).
    let mut parts: Vec<MpPart> = (0..12)
        .map(|i| file_part("files", &format!("a{i}.txt"), "text/plain", b"x".to_vec()))
        .collect();
    parts.push(text_part("type_id", SEED_CONTRAT));
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Trop de fichiers : 11 (maximum 10)"}),
        "abort à la part excédentaire : {body}"
    );

    // Rien écrit : ni document, ni fichier temporaire résiduel sur le volume.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 0, "rien écrit : {list}");
    let entries = std::fs::read_dir(ctx.uploads.path()).expect("volume uploads");
    assert_eq!(entries.count(), 0, "aucun fichier temporaire résiduel");
}

/// Roundtrip streaming : upload multi-fichiers puis comparaison octets du
/// fichier stocké (contenu > un chunk multer) — le refactor streaming doit
/// produire EXACTEMENT les mêmes octets, sha256 et size_bytes que la
/// collecte en RAM qu'il remplace.
#[tokio::test]
async fn streamed_upload_roundtrip() {
    let Some(ctx) = mount(&[]).await else { return };

    // Contenus > 64 Ko (plusieurs chunks multer) : séquences déterministes,
    // sha256 attendus recalculés localement (indépendance au handler).
    let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let small: Vec<u8> = (0..70_000u32).map(|i| (i % 249) as u8).collect();
    let parts = [
        file_part("files", "gros.bin", "application/octet-stream", big.clone()),
        file_part(
            "files",
            "moyen.bin",
            "application/octet-stream",
            small.clone(),
        ),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let items = body["items"].as_array().expect("tableau nu : {body}");
    assert_eq!(items.len(), 2, "{body}");

    for (item, filename, content) in [
        (&items[0], "gros.bin", &big),
        (&items[1], "moyen.bin", &small),
    ] {
        assert_eq!(item["filename"], filename, "{item}");
        assert_eq!(item["size_bytes"], content.len() as i64, "{item}");
        assert_eq!(item["sha256"], expected_sha256(content), "{item}");

        // Octets du fichier stocké IDENTIQUES (roundtrip disque, streaming).
        // Arbo UUID pure (spec v2 §4) : {doc_id}.{ext}, ext = safe_extension
        // (dépôt général → arbo general/none/).
        let doc_id = item["id"].as_str().unwrap();
        let ext = filename.rsplit_once('.').map(|(_, e)| e).unwrap_or("bin");
        let ym = chrono::Utc::now().date_naive().format("%Y/%m").to_string();
        let stored_path = ctx
            .uploads
            .path()
            .join("general")
            .join("none")
            .join("contrat")
            .join(&ym)
            .join(format!("{doc_id}.{ext}"));
        let stored = std::fs::read(&stored_path)
            .unwrap_or_else(|err| panic!("fichier stocké {} : {err}", stored_path.display()));
        assert_eq!(
            stored.as_slice(),
            content.as_slice(),
            "roundtrip {filename}"
        );

        // Et le download renvoie les mêmes octets (roundtrip complet).
        let (status, _, bytes) = serve_raw(
            ctx.router.clone(),
            request(
                "GET",
                &format!("/api/documents/{doc_id}/download"),
                Some(&ctx.user),
                None,
            ),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(bytes.as_ref(), content.as_slice(), "download {filename}");
    }

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Liste — filtres combinables, q ILIKE sur le nom de l'identité externe,
// filtre ext_id (Task 5 : lecture ext-based, fixtures SQL)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_filters_q_ext_name_and_ext_id() {
    let Some(ctx) = mount(&[]).await else { return };
    let dupont_id = insert_ext_document(
        &ctx,
        SEED_CONTRAT,
        "client",
        "101",
        "Dupont",
        Some("Bernard"),
    )
    .await;
    let diplome_martin = insert_ext_document(
        &ctx,
        SEED_DIPLOME,
        "salarie",
        "202",
        "Martin",
        Some("Claire"),
    )
    .await;

    // Shape keyset : première page complète (2 items ≤ défaut 20), pas de
    // fenêtrage (has_more=false, cursor absent).
    let (status, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(list["has_more"], false);
    assert!(list["next_cursor"].is_null());
    assert_eq!(list_len(&list), 2);
    for item in list["items"].as_array().unwrap() {
        assert_document_item_shape(item);
    }

    // q sur le nom de l'identité (ILIKE, fragment, casse).
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents?q=dupont", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 1, "q ILIKE nom ext : {list}");
    assert_eq!(list["items"][0]["extNom"], "Dupont");

    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents?q=berna", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 1, "q fragment prenom : {list}");

    // q sur filename.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents?q=Doc%20202", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 1, "q titre : {list}");

    // Filtres exacts combinables : ext_id + type_id.
    let (_, list) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents?ext_id=101&type_id={SEED_CONTRAT}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(list_len(&list), 1, "ext_id+type_id : {list}");
    assert_eq!(list["items"][0]["id"], dupont_id);

    let (_, list) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents?type_id={SEED_DIPLOME}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(list_len(&list), 1);
    assert_eq!(list["items"][0]["id"], diplome_martin);

    // Tri created_at DESC : le plus récent d'abord (Martin déposé en second).
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(
        list["items"][0]["extNom"], "Martin",
        "tri created_at DESC : {list}"
    );

    // Filtrée à vide quand rien ne correspond.
    let (_, list) = serve(
        ctx.router,
        request("GET", "/api/documents?q=introuvable", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 0);
}

// ---------------------------------------------------------------------------
// Task 5 — filtre de liste ext_kind : seuls les documents de CE kind sortent
// (les documents généraux, sans identité, sortent du filtre)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_filters_by_ext_kind() {
    let Some(ctx) = mount(&[]).await else { return };
    let _client =
        insert_ext_document(&ctx, SEED_CONTRAT, "client", "101", "Dupont", Some("Eve")).await;
    let salarie = insert_ext_document(
        &ctx,
        SEED_CONTRAT,
        "salarie",
        "202",
        "Martin",
        Some("Claire"),
    )
    .await;
    // Document général (sans identité) : hors filtre ext_kind.
    let (_, body) = upload_one(&ctx, None, SEED_CONTRAT, "general.pdf", b"g").await;
    assert_eq!(body["items"].as_array().unwrap().len(), 1, "{body}");

    // ext_kind=salarie → le 2e document seul.
    let (_, list) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents?ext_kind=salarie",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(list_len(&list), 1, "filtre ext_kind=salarie : {list}");
    assert_eq!(list["items"][0]["id"], salarie);
    assert_eq!(list["items"][0]["extKind"], "salarie");

    // ext_kind=client → le 1er seul (le général sort).
    let (_, list) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents?ext_kind=client",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(list_len(&list), 1, "filtre ext_kind=client : {list}");
    assert_eq!(list["items"][0]["extKind"], "client");

    // Hors enum → 422 (jamais de filtre ignoré silencieusement).
    let (status, body) = serve(
        ctx.router,
        request(
            "GET",
            "/api/documents?ext_kind=bogus",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Kind invalide : client ou salarie attendu"}),
        "{body}"
    );
}

// ---------------------------------------------------------------------------
// Task 5 — DocumentItem expose l'identité externe : personName = ext_nom +
// ext_prenom (trim), null si aucune identité (clés épinglées camelCase)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn item_exposes_person_name_from_ext() {
    let Some(ctx) = mount(&[]).await else { return };
    let doc_id =
        insert_ext_document(&ctx, SEED_CONTRAT, "client", "201", "DUPONT", Some("Eve")).await;

    // DocumentItem NU (liste — le détail ajoute text_content par-dessus).
    let (status, list) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents?ext_id=201",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(list_len(&list), 1, "{list}");
    let body = &list["items"][0];
    assert_eq!(body["id"], doc_id, "{list}");
    assert_document_item_shape(body);
    assert_eq!(body["extKind"], "client", "{body}");
    assert_eq!(body["extId"], "201");
    assert_eq!(body["extNom"], "DUPONT");
    assert_eq!(body["extPrenom"], "Eve");
    assert_eq!(
        body["personName"], "DUPONT Eve",
        "nom concaténé trim : {body}"
    );

    // Prénom absent → personName = ext_nom seul (trim, pas d'espace fin).
    let doc2 = insert_ext_document(&ctx, SEED_CONTRAT, "salarie", "202", "MARTIN", None).await;
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents?ext_id=202", Some(&ctx.user), None),
    )
    .await;
    let body = &list["items"][0];
    assert_eq!(body["id"], doc2, "{list}");
    assert_eq!(
        body["personName"], "MARTIN",
        "prenom NULL → nom seul : {body}"
    );
    assert!(body["extPrenom"].is_null(), "{body}");

    // Document général (upload sans identité) → personName null.
    let (_, body) = upload_one(&ctx, None, SEED_CONTRAT, "gen.pdf", b"g").await;
    let gen_id = body["items"].as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, list) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents?ext_id={gen_id}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(
        list_len(&list),
        0,
        "un général ne matche jamais ext_id : {list}"
    );
    let (_, list) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents?type_id={SEED_CONTRAT}&q=gen"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    let body = &list["items"][0];
    assert_eq!(body["id"], gen_id, "{list}");
    assert!(body["personName"].is_null(), "sans ext → null : {body}");
    assert!(body["extKind"].is_null(), "{body}");
    assert!(body["extId"].is_null(), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 5 — régression fail-closed domaines : un doc salarié (type rh) reste
// invisible pour un user medicosocial-only (clause domaine inchangée)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn salarie_doc_hidden_without_rh_domain() {
    let Some(ctx) = mount(&[]).await else { return };
    // Type rh + document salarié ; un sub « med-only » n'a QUE medicosocial
    // (mount attribue rh+medicosocial à alice/chef, pas à ce sub).
    let rh_type = {
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO document_types (id, code, libelle, applies_to, sort_order, domain) \
             VALUES ($1, 'dossier-rh', 'Dossier RH', 'both', 60, 'rh')",
        )
        .bind(&id)
        .execute(&ctx.state.pool)
        .await
        .expect("INSERT type rh");
        id
    };
    let doc_id =
        insert_ext_document(&ctx, &rh_type, "salarie", "202", "Martin", Some("Claire")).await;
    common::grant_domains(&ctx.state.pool, "med-only", &["medicosocial"]).await;
    let med_only = ctx.token_for("med-only", "user");

    // Liste (user medicosocial-only) → VIDE (fail-closed, sans le domaine rh).
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&med_only), None),
    )
    .await;
    assert_eq!(list_len(&list), 0, "doc salarié invisible sans rh : {list}");

    // Détail direct → 403 « Domaine non habilité » (garde miroir download).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{doc_id}"),
            Some(&med_only),
            None,
        ),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["detail"], "Domaine non habilité", "{body}");

    // Téléchargement → 403 aussi.
    let (status, _, _) = serve_raw(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{doc_id}/download"),
            Some(&med_only),
            None,
        ),
    )
    .await;
    assert_eq!(status, 403, "download hors domaine → 403");

    // Habilité (alice, rh+medicosocial) → visible (le type est rh, pas both :
    // la clause domaine est inchangée, seul l'habillage ext est neuf).
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 1, "visible pour un user rh : {list}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Download — roundtrip octets, headers, 404 (absent OU fichier manquant)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn download_roundtrip_bytes() {
    let Some(ctx) = mount(&[]).await else { return };

    let content: Vec<u8> = (0..=255u8).collect();
    let (_, body) = upload_one(&ctx, None, SEED_CONTRAT, "blob.pdf", &content).await;
    let doc_id = body["items"].as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // user (lecture) → stream du fichier stocké.
    let (status, headers, bytes) = serve_raw(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{doc_id}/download"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "download user");
    assert_eq!(bytes.as_ref(), content.as_slice(), "roundtrip octets");
    assert_eq!(headers["content-type"], "application/pdf", "mime stocké");
    assert_eq!(
        headers["content-disposition"], "attachment; filename=\"blob.pdf\"",
        "Content-Disposition attachment"
    );

    // 404 sur id inconnu (pas 500).
    let (status, _headers, raw) = serve_raw(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/00000000-0000-0000-0000-000000000000/download",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404);
    assert_eq!(
        serde_json::from_slice::<Value>(&raw).unwrap(),
        json!({"detail": "Document introuvable"}),
        "{raw:?}"
    );

    // Fichier disparu du volume (perte disque) → 404 aussi, JAMAIS 500.
    std::fs::remove_dir_all(ctx.uploads.path().join("general")).expect("purge volume");
    let (status, _headers, raw) = serve_raw(
        ctx.router,
        request(
            "GET",
            &format!("/api/documents/{doc_id}/download"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404, "fichier manquant → 404 : {status}");
    assert_eq!(
        serde_json::from_slice::<Value>(&raw).unwrap(),
        json!({"detail": "Document introuvable"}),
    );
}

// ---------------------------------------------------------------------------
// Soft delete — masque des listes, fichier conservé, second DELETE → 404
// ---------------------------------------------------------------------------

#[tokio::test]
async fn soft_delete_hides_from_lists() {
    let Some(ctx) = mount(&[]).await else { return };
    seed_person(&ctx, "42", "client", "DUPONT", "Eve").await;

    let (_, body) = upload_one(&ctx, Some(("client", "42")), SEED_CONTRAT, "keep.pdf", b"k").await;
    let keep_id = body["items"].as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, body) = upload_one(&ctx, Some(("client", "42")), SEED_CONTRAT, "gone.pdf", b"g").await;
    let gone_item = body["items"].as_array().unwrap()[0].clone();
    let gone_id = gone_item["id"].as_str().unwrap().to_string();

    // DELETE (manager) → soft : deleted_at=NOW(), fichier CONSERVÉ.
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
    assert_eq!(body, json!({"message": "Document supprimé"}), "{body}");

    // Masqué de la liste globale.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(
        list_len(&list),
        1,
        "soft delete masque de la liste : {list}"
    );
    assert_eq!(list["items"][0]["id"], keep_id);

    // download du deleted → 404.
    let (status, _headers, _raw) = serve_raw(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{gone_id}/download"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 404, "deleted → download 404");

    // Fichier toujours sur le volume (soft delete conserve, spec §5) —
    // arbo UUID pure (spec v2 §4) : client/{ext_id}/contrat/{YYYY}/{MM}/.
    let ym = chrono::Utc::now().date_naive().format("%Y/%m").to_string();
    let stored = ctx
        .uploads
        .path()
        .join("client")
        .join("42")
        .join("contrat")
        .join(&ym)
        .join(format!("{gone_id}.pdf"));
    assert!(stored.exists(), "fichier conservé : {}", stored.display());

    // Second DELETE → 404 « Document introuvable ».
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
    assert_eq!(status, 404, "{body}");
    assert_eq!(body, json!({"detail": "Document introuvable"}), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Document général — person_id absent exige un type « both »
// ---------------------------------------------------------------------------

#[tokio::test]
async fn general_document_requires_both_type_422() {
    let Some(ctx) = mount(&[]).await else { return };

    // Type « diplome » (salarie) sans fiche → 422 « Type requis ».
    let (status, body) = upload_one(&ctx, None, SEED_DIPLOME, "gen.pdf", b"gen").await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Type requis : les documents généraux exigent un type « both »"}),
        "{body}"
    );

    // Type « both » sans fiche → 201, ext_*/personName null, arbo general/none/.
    let (status, body) = upload_one(&ctx, None, SEED_CONTRAT, "info-pratique.pdf", b"i").await;
    assert_eq!(status, 201, "{body}");
    let item = &body["items"].as_array().unwrap()[0];
    assert_document_item_shape(item);
    assert!(item["personName"].is_null(), "document général : {item}");
    assert!(item["extKind"].is_null());
    assert!(item["extId"].is_null());
    assert!(item["extNom"].is_null());
    assert!(item["extPrenom"].is_null());
    assert_eq!(item["type_code"], "contrat");
    let doc_id = item["id"].as_str().unwrap();
    let ym = chrono::Utc::now().date_naive().format("%Y/%m").to_string();
    let stored = ctx
        .uploads
        .path()
        .join("general")
        .join("none")
        .join("contrat")
        .join(&ym)
        .join(format!("{doc_id}.pdf"));
    assert!(
        stored.exists(),
        "arbo general/none/<type_code>/{ym}/ (cohérence fixée) : {}",
        stored.display()
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// PUT — métadonnées + re-validation cohérence type/kind
// ---------------------------------------------------------------------------

#[tokio::test]
async fn put_updates_metadata_and_revalidates_kind() {
    let Some(ctx) = mount(&[]).await else { return };
    seed_person(&ctx, "42", "client", "DUPONT", "Eve").await;

    let (_, body) = upload_one(&ctx, Some(("client", "42")), SEED_CONTRAT, "doc.pdf", b"d").await;
    let doc_id = body["items"].as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // PUT métadonnées → 200 DocumentItem à jour.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({
                "titre": "Doc renommé",
                "date_debut": "2026-02-01",
                "date_fin": "2027-02-01",
                "notes": "mise à jour",
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_document_item_shape(&body);
    assert_eq!(body["titre"], "Doc renommé");
    assert_eq!(body["date_debut"], "2026-02-01");
    assert_eq!(body["date_fin"], "2027-02-01");
    assert_eq!(body["notes"], "mise à jour");
    assert_eq!(
        body["extKind"], "client",
        "identité inchangée par défaut : {body}"
    );

    // Date invalide au PUT → 422 « Date invalide : date_fin ».
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"date_fin": "31/02/2027"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Date invalide : date_fin"}),
        "{body}"
    );

    // Re-validation : type salarie sur identité client (inchangée) → 422
    // (le kind effectif du PUT = kind de l'identité externe du document).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"type_id": SEED_DIPLOME})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Type incohérent : « diplome » ne s'applique pas aux fiches client"}),
        "re-validation type/kind : {body}"
    );

    // type_id inconnu au PUT → 404 « Type introuvable ».
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"type_id": "00000000-0000-0000-0000-000000000000"})),
        ),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body, json!({"detail": "Type introuvable"}), "{body}");

    // 404 sur document soft-deleted.
    let (status, _) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200);
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"titre": "fantôme"})),
        ),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body, json!({"detail": "Document introuvable"}), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// PATCH status — actif ↔ archive, invalide → 422
// ---------------------------------------------------------------------------

#[tokio::test]
async fn patch_status_lifecycle() {
    let Some(ctx) = mount(&[]).await else { return };
    let (_, body) = upload_one(&ctx, None, SEED_CONTRAT, "s.pdf", b"s").await;
    let doc_id = body["items"].as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // archive → 200 status=archive.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PATCH",
            &format!("/api/documents/{doc_id}/status"),
            Some(&ctx.manager),
            Some(json!({"status": "archive"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_document_item_shape(&body);
    assert_eq!(body["status"], "archive");

    // Filtre explicite status=archive.
    let (_, list) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents?status=archive",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(list_len(&list), 1, "filtre status : {list}");

    // Retour actif.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PATCH",
            &format!("/api/documents/{doc_id}/status"),
            Some(&ctx.manager),
            Some(json!({"status": "actif"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["status"], "actif");

    // status invalide → 422 shape pydantic enum.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PATCH",
            &format!("/api/documents/{doc_id}/status"),
            Some(&ctx.manager),
            Some(json!({"status": "bogus"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["detail"][0]["type"], "enum", "{body}");
    assert_eq!(
        body["detail"][0]["loc"],
        json!(["body", "status"]),
        "{body}"
    );

    // user → 403 manager (écriture).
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

    // 404 sur inconnu.
    let (status, body) = serve(
        ctx.router,
        request(
            "PATCH",
            "/api/documents/00000000-0000-0000-0000-000000000000/status",
            Some(&ctx.manager),
            Some(json!({"status": "actif"})),
        ),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body, json!({"detail": "Document introuvable"}), "{body}");
}

// ---------------------------------------------------------------------------
// Upload — dates invalides, type/person inconnus (ordre du plan : type AVANT
// person), type_id absent → 201 sans type (design 2026-11-29)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_validation_errors() {
    let Some(ctx) = mount(&[]).await else { return };

    // date_fin invalide → 422 « Date invalide : date_fin ».
    let parts = [
        file_part("files", "d.pdf", "application/pdf", b"d".to_vec()),
        text_part("type_id", SEED_CONTRAT),
        text_part("date_fin", "31/02/2027"),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Date invalide : date_fin"}),
        "{body}"
    );

    // date_debut invalide → « Date invalide : date_debut ».
    let parts = [
        file_part("files", "d.pdf", "application/pdf", b"d".to_vec()),
        text_part("type_id", SEED_CONTRAT),
        text_part("date_debut", "2026-13-40"),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Date invalide : date_debut"}),
        "{body}"
    );

    // type inconnu → 404 « Type introuvable » (contrôlé AVANT la résolution
    // identité — aucune lecture persons).
    let parts = [
        file_part("files", "d.pdf", "application/pdf", b"d".to_vec()),
        text_part("ext_kind", "client"),
        text_part("ext_id", "42"),
        text_part("type_id", "00000000-0000-0000-0000-000000000001"),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body, json!({"detail": "Type introuvable"}), "{body}");
    // Aucune fiche locale semée : un ordre de validation inversé (résolution
    // AVANT type) donnerait ici un 422 « Identité inconnue » au lieu du 404.
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM documents")
        .fetch_one(&ctx.state.pool)
        .await
        .expect("lecture documents");
    assert_eq!(count, 0, "rien écrit pour un type inconnu");

    // type_id absent → 201 SANS type (design 2026-11-29-ged-generalisation :
    // `documents.type_id` est nullable, la shape pydantic « Field required »
    // a disparu — contract piné aussi dans
    // test_type_optional::upload_without_type_201_null).
    let parts = [file_part(
        "files",
        "d.pdf",
        "application/pdf",
        b"d".to_vec(),
    )];
    let (status, body) = serve(
        ctx.router,
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let item = &body["items"].as_array().expect("tableau nu : {body}")[0];
    assert!(item["type_id"].is_null(), "type_id null : {body}");
    assert!(item["type_code"].is_null(), "type_code null : {body}");
}

// ---------------------------------------------------------------------------
// Multi-fichiers — un dépôt → N documents (parties files 1..n)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_multiple_files_201() {
    let Some(ctx) = mount(&[]).await else { return };

    let parts = [
        file_part("files", "a.pdf", "application/pdf", b"aaa".to_vec()),
        file_part("files", "b.pdf", "application/pdf", b"bbbb".to_vec()),
        text_part("type_id", SEED_CONTRAT),
        text_part("titre", "Lot de deux"),
    ];
    let (status, body) = serve(
        ctx.router,
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let items = body["items"].as_array().expect("tableau nu");
    assert_eq!(items.len(), 2, "un dépôt → N DocumentItem : {body}");
    assert_eq!(items[0]["size_bytes"], 3);
    assert_eq!(items[1]["size_bytes"], 4);
    assert_eq!(items[0]["titre"], "Lot de deux", "titre partagé du dépôt");
}

// ---------------------------------------------------------------------------
// G13 — message PathEscape exact à l'upload : « Chemin hors du répertoire
// de stockage » (l'anachronisme « Nom de fichier invalide » n'a plus de
// sens — le nom original n'entre plus dans le chemin)
// ---------------------------------------------------------------------------

/// Un composant métier invalide (type_code provenant de la base) fait
/// échouer [`build_stored_path`] (PathEscape) → 422 avec le message de
/// confinement EXACT, avant toute écriture.
#[tokio::test]
async fn upload_path_escape_message() {
    let Some(ctx) = mount(&[]).await else { return };
    // Type avec un code NON confinable (composant de chemin invalide) —
    // inséré directement (l'API ne valide pas le format du code).
    let evil_type = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO document_types (id, code, libelle, applies_to, sort_order, domain) \
         VALUES ($1, '../escape', 'Code piégé', 'both', 90, 'both')",
    )
    .bind(&evil_type)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT type au code piégé");

    let (status, body) = upload_one(&ctx, None, &evil_type, "piege.pdf", b"p").await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Chemin hors du répertoire de stockage"}),
        "message PathEscape exact : {body}"
    );

    // Rien d'écrit (422 avant tout déplacement de temporaire).
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 0, "rien d'écrit : {list}");

    ctx.teardown().await;
}

/// GET /api/documents/stats — compteur SQL du dashboard (retour utilisateur
/// 28/11/2026 : la carte « Documents actifs » lisait `total` sur la liste
/// keyset, champ DISPARU du contrat vague 2 → `?? 0` permanent). Le compteur
/// vit sur une route dédiée : reflète les filtres (`status`), respecte le
/// soft delete, et la liste keyset ne ré-embarque AUCUN `total` (contrat
/// §3.2 intact).
#[tokio::test]
async fn stats_counts_documents_by_status() {
    let Some(ctx) = mount(&[]).await else { return };

    // Base vide → 0 (jamais d'erreur, jamais de champ absent).
    let (_, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/stats?status=actif",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(body["total"], 0, "{body}");

    // Un document actif (statut par défaut à l'upload).
    let (status, created) = upload_one(&ctx, None, SEED_CONTRAT, "stats.pdf", b"s").await;
    assert_eq!(status, 201, "{created}");
    let doc_id = created["items"][0]["id"]
        .as_str()
        .expect("id créé")
        .to_string();

    let (_, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/stats?status=actif",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(body["total"], 1, "le compteur voit le document : {body}");

    // Filtre status : un archive → 0 sur actif.
    let (_, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/stats?status=archive",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(body["total"], 0, "{body}");

    // La liste keyset ne porte TOUJOURS pas de total (contrat §3.2) : c'est
    // bien /stats qui compte — régression « dashboard lit la liste » impossible.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert!(
        list.get("total").is_none(),
        "la liste ne doit pas re-embarquer un total : {list}"
    );

    // Soft delete → le compteur suit (WHERE deleted_at IS NULL du filtre).
    let (del_status, del_body) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(del_status, 200, "{del_body}");
    let (_, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            "/api/documents/stats?status=actif",
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(body["total"], 0, "soft delete exclu du compteur : {body}");

    ctx.teardown().await;
}

/// Revue I1 — cloisonnement : le titre/id d'un doublon INVISIBLE (domaine
/// non habilité du déposant) n'est PAS divulgué dans `skipped` (le fichier
/// reste ignoré — le skip est global) ; pour un utilisateur habilité, ils
/// le sont (contrôle positif).
#[tokio::test]
async fn skipped_invisible_doc_redacted() {
    let Some(ctx) = mount(&[]).await else { return };
    // Type dédié domaine rh + doc confidentiel rattaché (déposé par le
    // manager habilité rh).
    let rh_id = "11111111-1111-4111-8111-111111111111";
    sqlx::query(
        "INSERT INTO document_types (id, code, libelle, applies_to, domain)          VALUES ($1, 'teste-rh', 'Teste RH', 'both', 'rh')",
    )
    .bind(rh_id)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT type rh");
    let content = b"%PDF-1.4 confidentiel rh".to_vec();
    let (status, body) = upload_one(&ctx, None, rh_id, "conf.pdf", &content).await;
    assert_eq!(status, 201, "{body}");
    let conf_titre = body["items"][0]["titre"].as_str().unwrap().to_string();

    // bob (manager habilité medicosocial (code) seulement — design
    // 2026-12-02-fiche-personne : un déposant aux habilitations VIDES est
    // désormais 403 « Domaine non habilité » avant tout traitement, cf.
    // test_role_thresholds) dépose le même contenu SANS type → 201, ignoré
    // — mais l'entrée ne révèle NI l'id NI le titre (le doublon est de
    // domaine rh, invisible pour lui).
    grant_domains(&ctx.state.pool, "bob", &["medicosocial"]).await;
    let bob = common::token_for(&ctx.key, "bob", "manager");
    let parts = [file_part(
        "files",
        "fuite.pdf",
        "application/pdf",
        content.clone(),
    )];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&bob), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let skipped = body["skipped"].as_array().expect("skipped : {body}");
    assert_eq!(skipped.len(), 1, "{body}");
    assert_eq!(skipped[0]["reason"], json!("duplicate_existing"));
    assert!(
        skipped[0]["existing_document_id"].is_null(),
        "id non divulgué hors habilitation : {body}"
    );
    assert!(
        skipped[0]["existing_titre"].is_null(),
        "titre non divulgué hors habilitation : {body}"
    );

    // Contrôle positif : chef (habilité rh) voit l'id + le titre.
    let parts = [file_part(
        "files",
        "chef.pdf",
        "application/pdf",
        content.clone(),
    )];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let skipped = body["skipped"].as_array().expect("skipped chef : {body}");
    assert_eq!(skipped.len(), 1, "{body}");
    assert_eq!(
        skipped[0]["existing_titre"],
        json!(conf_titre),
        "habilité : titre divulgué (contrôle positif)"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 2 (design 2026-11-29-ged-corrections-ia-liste) — PUT ext_kind/ext_id
// : rattachement identité modifiable après dépôt (dual_option pair —
// absents = inchangés, les deux null = détachement, les deux fournis =
// rattachement/changement), résolution SERVEUR LOCALE fail-closed (miroir
// upload, design 2026-12-02), cohérence type/kind re-validée sur le kind
// EFFECTIF, réindexation Meili sur tout changement d'identité
// (ext_id/ext_kind indexés).
// ---------------------------------------------------------------------------

async fn seed_bulletin_id(pool: &sqlx::PgPool) -> String {
    sqlx::query_scalar("SELECT id FROM document_types WHERE code = 'bulletin_salaire'")
        .fetch_one(pool)
        .await
        .expect("seed bulletin_salaire présent")
}

#[tokio::test]
async fn put_attach_identity_and_reserved_type() {
    let Some(ctx) = mount(&[]).await else { return };
    // Fiche locale salariée S1 (id fixe = ext_id, design 2026-12-02).
    seed_person(&ctx, "S1", "salarie", "MARTIN", "Jean").await;
    let bulletin = seed_bulletin_id(&ctx.state.pool).await;

    // Doc GÉNÉRAL (type facture « both ») déposé sans identité.
    let (status, body) = upload_one(&ctx, None, SEED_FACTURE, "gen.pdf", b"g").await;
    assert_eq!(status, 201, "{body}");
    let doc_id = body["items"][0]["id"].as_str().expect("id").to_string();

    // PUT : rattacher le salarié + passer au type réservé DANS LE MÊME PUT
    // (le flux nominal de correction du design).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({
                "ext_kind": "salarie",
                "ext_id": "S1",
                "type_id": bulletin,
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["extKind"], "salarie", "{body}");
    assert_eq!(body["extId"], "S1", "{body}");
    assert_eq!(body["extNom"], "MARTIN", "snapshot de la fiche : {body}");
    assert_eq!(body["personName"], "MARTIN Jean", "{body}");

    // ext_source épinglé en base + snapshot persisté (résolution locale).
    let (ext_source, ext_nom, ext_prenom): (String, String, Option<String>) =
        sqlx::query_as("SELECT ext_source, ext_nom, ext_prenom FROM documents WHERE id = $1")
            .bind(&doc_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture document");
    assert_eq!(ext_source, "local");
    assert_eq!(
        (ext_nom.as_str(), ext_prenom.as_deref()),
        ("MARTIN", Some("Jean"))
    );

    // Réindexation : le changement d'identité (type compris) enfile la
    // passe Meili (search_status='pending' + job extract).
    let (pending, extract_jobs): (String, i64) = sqlx::query_as(
        "SELECT search_status, (SELECT count(*) FROM jobs WHERE document_id = $1) \
         FROM documents WHERE id = $1",
    )
    .bind(&doc_id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("lecture jobs");
    assert_eq!(pending, "pending", "réindexation enfile : {pending}");
    assert!(extract_jobs >= 1, "au moins un job enfile : {extract_jobs}");

    ctx.teardown().await;
}

#[tokio::test]
async fn put_detach_identity_with_reserved_type_422() {
    let Some(ctx) = mount(&[]).await else { return };
    let bulletin = seed_bulletin_id(&ctx.state.pool).await;

    // Doc rattaché à un salarié avec le type réservé (cohérent).
    let doc_id =
        insert_ext_document(&ctx, &bulletin, "salarie", "S1", "MARTIN", Some("Jean")).await;

    // Détachement SANS changement de type → le type existant (salarie)
    // deviendrait incohérent sur un doc général → 422 explicite.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"ext_kind": serde_json::Value::Null, "ext_id": serde_json::Value::Null})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"], "Type incohérent avec la nouvelle identité — changez aussi le type",
        "{body}"
    );

    // Rien n'a bougé (écriture refusée avant UPDATE).
    let (ext_kind, ext_id): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT ext_kind, ext_id FROM documents WHERE id = $1")
            .bind(&doc_id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("lecture document");
    assert_eq!(
        (ext_kind.as_deref(), ext_id.as_deref()),
        (Some("salarie"), Some("S1")),
        "identité intacte"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn put_detach_identity_with_both_type_200() {
    let Some(ctx) = mount(&[]).await else { return };
    let bulletin = seed_bulletin_id(&ctx.state.pool).await;
    let doc_id =
        insert_ext_document(&ctx, &bulletin, "salarie", "S1", "MARTIN", Some("Jean")).await;

    // Détachement + passage au type « both » DANS LE MÊME PUT → 200.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({
                "ext_kind": serde_json::Value::Null,
                "ext_id": serde_json::Value::Null,
                "type_id": SEED_FACTURE,
            })),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["extKind"], Value::Null, "{body}");
    assert_eq!(body["type_id"], SEED_FACTURE, "{body}");

    // Les 5 colonnes ext_* NULL (CHECK tout-ou-rien 003).
    // Alias de type : tuple 5 colonnes trop complexe pour clippy
    // (type_complexity) — lecture SQL brute, aucun autre usage.
    type ExtCols = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let (ext_source, ext_kind, ext_id, ext_nom, ext_prenom): ExtCols = sqlx::query_as(
        "SELECT ext_source, ext_kind, ext_id, ext_nom, ext_prenom FROM documents WHERE id = $1",
    )
    .bind(&doc_id)
    .fetch_one(&ctx.state.pool)
    .await
    .expect("lecture document");
    assert!(
        ext_source.is_none()
            && ext_kind.is_none()
            && ext_id.is_none()
            && ext_nom.is_none()
            && ext_prenom.is_none(),
        "tout-ou-rien : {ext_source:?} {ext_kind:?} {ext_id:?} {ext_nom:?} {ext_prenom:?}"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn put_identity_unknown_fail_closed() {
    let Some(ctx) = mount(&[]).await else { return };
    // AUCUNE fiche locale pour l'id visé → 422 « Identité inconnue ».

    let doc_id =
        insert_ext_document(&ctx, SEED_FACTURE, "client", "42", "DUPONT", Some("Eve")).await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"ext_kind": "client", "ext_id": "999"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["detail"], "Identité inconnue", "{body}");

    // Fail-closed : l'ancienne identité est intacte.
    let ext_id: Option<String> = sqlx::query_scalar("SELECT ext_id FROM documents WHERE id = $1")
        .bind(&doc_id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("lecture document");
    assert_eq!(ext_id.as_deref(), Some("42"), "identité inchangée");

    ctx.teardown().await;
}

#[tokio::test]
async fn put_attach_identity_reads_local_persons() {
    let Some(ctx) = mount(&[]).await else { return };
    // Fiche locale salariée S2 (id fixe = ext_id, design 2026-12-02).
    seed_person(&ctx, "S2", "salarie", "LEMOINE", "Ada").await;

    let doc_id =
        insert_ext_document(&ctx, SEED_FACTURE, "client", "42", "DUPONT", Some("Eve")).await;

    // PUT → snapshot LEMOINE Ada lu dans `persons` (miroir upload).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"ext_kind": "salarie", "ext_id": "S2"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["extNom"], "LEMOINE", "snapshot de la fiche : {body}");
    assert_eq!(body["personName"], "LEMOINE Ada", "{body}");

    ctx.teardown().await;
}

#[tokio::test]
async fn put_identity_partial_422() {
    let Some(ctx) = mount(&[]).await else { return };
    let doc_id =
        insert_ext_document(&ctx, SEED_FACTURE, "client", "42", "DUPONT", Some("Eve")).await;

    // ext_kind seul → 422 (miroir upload, pair).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"ext_kind": "client"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"], "ext_kind et ext_id doivent être fournis ensemble",
        "{body}"
    );

    // ext_id seul → 422.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"ext_id": "42"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");

    // Identité inchangée après les refus.
    let ext_id: Option<String> = sqlx::query_scalar("SELECT ext_id FROM documents WHERE id = $1")
        .bind(&doc_id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("lecture document");
    assert_eq!(ext_id.as_deref(), Some("42"));

    ctx.teardown().await;
}

#[tokio::test]
async fn put_identity_unchanged_when_absent() {
    let Some(ctx) = mount(&[]).await else { return };
    let doc_id =
        insert_ext_document(&ctx, SEED_FACTURE, "client", "42", "DUPONT", Some("Eve")).await;

    // PUT sans ext_* : identité strictement inchangée (pin existant étendu
    // aux nouveaux champs dual_option).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"notes": "sans rattachement"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["extKind"], "client", "{body}");
    assert_eq!(body["extId"], "42", "{body}");
    assert_eq!(body["personName"], "DUPONT Eve", "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 3 (design 2026-11-29-ged-corrections-ia-liste) — ai_meta_suggested :
// exposé dans DocumentItem (aiMetaSuggested) ; chute sur PUT quand le champ
// concerné CHANGE VRAIMENT — titre/dates présents = voulus (dual_option,
// le front ne renvoie que les champs modifiés) ; metadata présente ET
// ≠ stockée (le front renvoie TOUJOURS metadata : sans comparaison JSONB,
// toute sauvegarde ferait tomber le flag).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ai_meta_flag_exposed_and_drop_semantics() {
    let Some(ctx) = mount(&[]).await else { return };
    let doc_id =
        insert_ext_document(&ctx, SEED_FACTURE, "client", "42", "DUPONT", Some("Eve")).await;

    // Prérequis : état laissé par le job `meta` (Task 5) — flag TRUE +
    // métadonnées suggérées.
    sqlx::query("UPDATE documents SET ai_meta_suggested = TRUE, metadata = $2 WHERE id = $1")
        .bind(&doc_id)
        .bind(json!({"mois": "janvier"}))
        .execute(&ctx.state.pool)
        .await
        .expect("setup flag");

    // GET expose le flag.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["aiMetaSuggested"], true, "{body}");

    // PUT metadata IDENTIQUE → flag reste TRUE (aucun champ changé).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"metadata": {"mois": "janvier"}})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["aiMetaSuggested"], true, "metadata identique : {body}");

    // PUT metadata DIFFÉRENTE → flag FALSE.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"metadata": {"mois": "février"}})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["aiMetaSuggested"], false, "metadata changée : {body}");

    // Reset flag → PUT titre PRÉSENT (même contenu) → flag FALSE
    // (présence = intention, dual_option).
    sqlx::query("UPDATE documents SET ai_meta_suggested = TRUE WHERE id = $1")
        .bind(&doc_id)
        .execute(&ctx.state.pool)
        .await
        .expect("reset flag");
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"titre": "Doc 42"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["aiMetaSuggested"], false, "titre présent : {body}");

    // Reset flag → PUT date PRÉSENTE (null = remise à NULL) → flag FALSE.
    sqlx::query("UPDATE documents SET ai_meta_suggested = TRUE WHERE id = $1")
        .bind(&doc_id)
        .execute(&ctx.state.pool)
        .await
        .expect("reset flag");
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"date_debut": serde_json::Value::Null})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["aiMetaSuggested"], false, "date présente : {body}");

    // Reset flag → PUT notes seule → flag INCHANGÉ (TRUE).
    sqlx::query("UPDATE documents SET ai_meta_suggested = TRUE WHERE id = $1")
        .bind(&doc_id)
        .execute(&ctx.state.pool)
        .await
        .expect("reset flag");
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"notes": "rien à voir avec le titre"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["aiMetaSuggested"], true,
        "notes seules : flag inchangé : {body}"
    );

    ctx.teardown().await;
}
