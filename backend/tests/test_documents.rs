// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests API des documents (Task 7, plan 2026-11-20-ged-am) — spec GED §4/§5/§8.
//!
//! Pinés (Review Focus 1 et 2 du plan) :
//! - upload multipart manager → 201 tableau nu de `DocumentItem`,
//!   `stored_path` JAMAIS exposé, sha256 64 car., fichier réellement sous
//!   `{UPLOADS_DIR}/{kind}/{person_id}/{type_code}/` (chemin serveur) ;
//! - cohérence type/kind → 422, RIEN écrit ; document général sans type
//!   « both » → 422 ;
//! - limites config : oversize (GED_MAX_FILE_SIZE_BYTES=10) → 422, 11
//!   fichiers → 422 « Trop de fichiers » ;
//! - filtres combinables, `q` ILIKE sur titre/filename/NOM DE PERSONNE ;
//! - download roundtrip octets (Content-Type + Content-Disposition), 404
//!   (absent OU deleted OU fichier manquant) ;
//! - soft delete masque des listes, fichier conservé ;
//! - PUT re-valide la cohérence type/kind après déplacement de fiche.
//!
//! UPLOADS_DIR surchargé par tempdir PAR test (config map du harness).
//! PostgreSQL réel jetable via `HUB_TEST_DATABASE_URL` (skip gracieux sans).

mod common;

use std::sync::Arc;

use common::{
    app_router, apply_app_migrations, file_part, fresh_pool, grant_domains, multipart_request,
    request, serve, serve_raw, setup_test_db, state_with_jwks, teardown_db, test_config,
    text_part, MpPart,
};
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::MockServer;

/// id du type seedé `contrat` (both) / `diplome` (salarie) — migration 001.
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";
const SEED_DIPLOME: &str = "f10f8d85-f5d7-4ff8-bb65-057ccd9e04cf";

/// DocumentItem : 24 clés exactes (colonnes documents exposées +
/// search_status/retention_until/metadata v2 Task 4 + identité externe
/// Task 5 : extKind/extId/extNom/extPrenom/personName — camelCase, miroir
/// du lookup persons — + type_* du type) — `stored_path` JAMAIS exposé,
/// `person_id`/`person_*` du JOIN persons disparus (shape unique, Tasks
/// 8/10/11/12).
fn assert_document_item_shape(item: &Value) {
    let obj = item.as_object().expect("objet DocumentItem");
    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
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
    assert_eq!(obj.len(), 24, "set de clés épinglé (aucune extra) : {item}");
    assert!(
        obj.get("stored_path").is_none(),
        "stored_path jamais exposé : {item}"
    );
}

/// Contexte de test : router + state + tokens + tempdir uploads + DB jetable.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    key: rsa::RsaPrivateKey,
    manager: String,
    user: String,
    uploads: tempfile::TempDir,
    db_name: String,
}

/// Montage complet : DB jetable + JWKS wiremock + UPLOADS_DIR en tempdir
/// (surcharge config map) + router de l'app. `None` → DB absente (skip).
async fn mount(overrides: &[(&str, String)]) -> Option<Ctx> {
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
    for (key, value) in overrides {
        cfg.insert(key.to_string(), value.clone());
    }
    let state = state_with_jwks(&server, pool, &key, cfg).await;
    // Cloisonnement v2 (Task 3) : les fixtures v1 attendent une visibilité
    // complète (habilitations en BASE) — grants rh + medicosocial pour les
    // subs manager/user ; tokens admin/service inchangés (bypass).
    grant_domains(&state.pool, "chef", &["rh", "medicosocial"]).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let manager = common::token_for(&key, "chef", "manager");
    let user = common::token_for(&key, "alice", "user");
    Some(Ctx {
        router: app_router(state.clone()),
        state,
        key,
        manager,
        user,
        uploads,
        db_name: db.name,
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

/// Crée une fiche via l'API (manager) et retourne son id.
async fn create_person(ctx: &Ctx, kind: &str, nom: &str, prenom: &str) -> String {
    let (_, body) = serve(
        ctx.router.clone(),
        request(
            "POST",
            "/api/persons",
            Some(&ctx.manager),
            Some(json!({"kind": kind, "nom": nom, "prenom": prenom})),
        ),
    )
    .await;
    body["id"].as_str().unwrap().to_string()
}

/// Upload un fichier unique (contrat par défaut) et retourne (status, body).
async fn upload_one(
    ctx: &Ctx,
    person_id: Option<&str>,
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
    if let Some(pid) = person_id {
        parts.push(text_part("person_id", pid));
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
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// INSERT direct d'un document rattaché à une identité externe Philia
/// (fixtures lecture Task 5 — l'upload typé arrive Task 6) : retourne l'id.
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
         'philia', $6, $7, $8, $9)",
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
    let person_id = create_person(&ctx, "client", "Dupont", "Bernard").await;

    // 401 sans header Authorization (byte-exact hub-client), 403 user
    // (écriture = manager).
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

    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request(
            "/api/documents",
            Some(&ctx.user),
            &[text_part("type_id", SEED_CONTRAT)],
        ),
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(
        body,
        json!({"detail": "Rôle insuffisant. Requis: manager, Actuel: user"}),
        "{body}"
    );

    // Upload manager : métadonnées complètes.
    let content = b"%PDF-1.4 contrat dupont".to_vec();
    let parts = [
        file_part("files", "contrat-dupont.pdf", "application/pdf", content.clone()),
        text_part("person_id", &person_id),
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
    let items = body.as_array().expect("tableau nu : {body}");
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_document_item_shape(item);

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

    // Fichier réellement sous {UPLOADS_DIR}/client/{person_id}/contrat/
    // {YYYY}/{MM}/ (arbo UUID pure spec v2 §4), nom {doc_id}.pdf.
    let ym = chrono::Utc::now().date_naive().format("%Y/%m").to_string();
    let expected_file = ctx
        .uploads
        .path()
        .join("client")
        .join(&person_id)
        .join("contrat")
        .join(&ym)
        .join(format!("{doc_id}.pdf"));
    assert!(expected_file.exists(), "fichier présent : {}", expected_file.display());
    let stored = std::fs::read(&expected_file).expect("octets stockés");
    assert_eq!(stored, content, "roundtrip disque");

    // Second upload SANS titre → titre = nom de fichier (défaut du plan).
    let (status, body) =
        upload_one(&ctx, Some(&person_id), SEED_CONTRAT, "avenant.pdf", b"av").await;
    assert_eq!(status, 201, "{body}");
    let item = &body.as_array().unwrap()[0];
    assert_eq!(item["titre"], "avenant.pdf", "titre défaut = filename : {item}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Cohérence type/kind — 422, RIEN écrit (Review Focus 2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_type_kind_mismatch_422() {
    let Some(ctx) = mount(&[]).await else { return };
    let person_id = create_person(&ctx, "client", "Rossi", "Ana").await;

    // Type « diplome » (applies_to salarie) sur fiche client → 422 explicite.
    let (status, body) = upload_one(
        &ctx,
        Some(&person_id),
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
    assert_eq!(list["total"], 0, "rien écrit : {list}");
    let entries = std::fs::read_dir(ctx.uploads.path()).expect("volume uploads");
    assert_eq!(entries.count(), 0, "aucun fichier écrit");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Limites config — oversize (GED_MAX_FILE_SIZE_BYTES) et nb fichiers
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_oversize_422() {
    let Some(ctx) =
        mount(&[("GED_MAX_FILE_SIZE_BYTES", "10".to_string())]).await
    else {
        return;
    };
    let person_id = create_person(&ctx, "client", "Gros", "Fichier").await;

    // 11 octets > limite 10 octets → 422 « Fichier trop volumineux ».
    let (status, body) = upload_one(&ctx, Some(&person_id), SEED_CONTRAT, "gros.bin", &[0u8; 11])
        .await;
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
    assert_eq!(list["total"], 0, "rien écrit : {list}");
}

#[tokio::test]
async fn upload_too_many_files_422() {
    let Some(ctx) = mount(&[]).await else { return };
    let person_id = create_person(&ctx, "client", "Trop", "DeFichiers").await;

    // 11 parties `files` (défaut GED_MAX_FILES_PER_UPLOAD=10) → 422.
    let mut parts: Vec<MpPart> = (0..11)
        .map(|i| file_part("files", &format!("f{i}.txt"), "text/plain", b"x".to_vec()))
        .collect();
    parts.push(text_part("person_id", &person_id));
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
    let Some(ctx) = mount(&[]).await else { return };
    let person_id = create_person(&ctx, "client", "Abort", "Early").await;

    // 12 parties `files` → l'abort part au 11e (la part excédentaire) : le
    // compteur rapporte 11 (maximum 10), pas le total déclaré (12) — preuve
    // que la lecture s'arrête dès la détection (streaming, pas de collecte).
    let mut parts: Vec<MpPart> = (0..12)
        .map(|i| file_part("files", &format!("a{i}.txt"), "text/plain", b"x".to_vec()))
        .collect();
    parts.push(text_part("person_id", &person_id));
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
    assert_eq!(list["total"], 0, "rien écrit : {list}");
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
    let person_id = create_person(&ctx, "client", "Stream", "Round").await;

    // Contenus > 64 Ko (plusieurs chunks multer) : séquences déterministes,
    // sha256 attendus recalculés localement (indépendance au handler).
    let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let small: Vec<u8> = (0..70_000u32).map(|i| (i % 249) as u8).collect();
    let parts = [
        file_part("files", "gros.bin", "application/octet-stream", big.clone()),
        file_part("files", "moyen.bin", "application/octet-stream", small.clone()),
        text_part("person_id", &person_id),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let items = body.as_array().expect("tableau nu : {body}");
    assert_eq!(items.len(), 2, "{body}");

    for (item, filename, content) in [
        (&items[0], "gros.bin", &big),
        (&items[1], "moyen.bin", &small),
    ] {
        assert_eq!(item["filename"], filename, "{item}");
        assert_eq!(item["size_bytes"], content.len() as i64, "{item}");
        assert_eq!(item["sha256"], expected_sha256(content), "{item}");

        // Octets du fichier stocké IDENTIQUES (roundtrip disque, streaming).
        // Arbo UUID pure (spec v2 §4) : {doc_id}.{ext}, ext = safe_extension.
        let doc_id = item["id"].as_str().unwrap();
        let ext = filename.rsplit_once('.').map(|(_, e)| e).unwrap_or("bin");
        let ym = chrono::Utc::now().date_naive().format("%Y/%m").to_string();
        let stored_path = ctx
            .uploads
            .path()
            .join("client")
            .join(&person_id)
            .join("contrat")
            .join(&ym)
            .join(format!("{doc_id}.{ext}"));
        let stored = std::fs::read(&stored_path)
            .unwrap_or_else(|err| panic!("fichier stocké {} : {err}", stored_path.display()));
        assert_eq!(stored.as_slice(), content.as_slice(), "roundtrip {filename}");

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
    let dupont_id = insert_ext_document(&ctx, SEED_CONTRAT, "client", "101", "Dupont", Some("Bernard")).await;
    let diplome_martin =
        insert_ext_document(&ctx, SEED_DIPLOME, "salarie", "202", "Martin", Some("Claire")).await;

    // Shape paginée + total.
    let (status, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(list["total"], 2);
    assert_eq!(list["page"], 1);
    assert_eq!(list["page_size"], 20);
    assert_eq!(list["items"].as_array().unwrap().len(), 2);
    for item in list["items"].as_array().unwrap() {
        assert_document_item_shape(item);
    }

    // q sur le nom de l'identité (ILIKE, fragment, casse).
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents?q=dupont", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list["total"], 1, "q ILIKE nom ext : {list}");
    assert_eq!(list["items"][0]["extNom"], "Dupont");

    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents?q=berna", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list["total"], 1, "q fragment prenom : {list}");

    // q sur filename.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents?q=Doc%20202", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list["total"], 1, "q titre : {list}");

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
    assert_eq!(list["total"], 1, "ext_id+type_id : {list}");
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
    assert_eq!(list["total"], 1);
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
    assert_eq!(list["total"], 0);
}

// ---------------------------------------------------------------------------
// Task 5 — filtre de liste ext_kind : seuls les documents de CE kind sortent
// (les documents généraux, sans identité, sortent du filtre)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_filters_by_ext_kind() {
    let Some(ctx) = mount(&[]).await else { return };
    let _client = insert_ext_document(&ctx, SEED_CONTRAT, "client", "101", "Dupont", Some("Eve")).await;
    let salarie =
        insert_ext_document(&ctx, SEED_CONTRAT, "salarie", "202", "Martin", Some("Claire")).await;
    // Document général (sans identité) : hors filtre ext_kind.
    let (_, body) = upload_one(&ctx, None, SEED_CONTRAT, "general.pdf", b"g").await;
    assert_eq!(body.as_array().unwrap().len(), 1, "{body}");

    // ext_kind=salarie → le 2e document seul.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents?ext_kind=salarie", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list["total"], 1, "filtre ext_kind=salarie : {list}");
    assert_eq!(list["items"][0]["id"], salarie);
    assert_eq!(list["items"][0]["extKind"], "salarie");

    // ext_kind=client → le 1er seul (le général sort).
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents?ext_kind=client", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list["total"], 1, "filtre ext_kind=client : {list}");
    assert_eq!(list["items"][0]["extKind"], "client");

    // Hors enum → 422 (jamais de filtre ignoré silencieusement).
    let (status, body) = serve(
        ctx.router,
        request("GET", "/api/documents?ext_kind=bogus", Some(&ctx.user), None),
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
            &format!("/api/documents?ext_id=201"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(list["total"], 1, "{list}");
    let body = &list["items"][0];
    assert_eq!(body["id"], doc_id, "{list}");
    assert_document_item_shape(body);
    assert_eq!(body["extKind"], "client", "{body}");
    assert_eq!(body["extId"], "201");
    assert_eq!(body["extNom"], "DUPONT");
    assert_eq!(body["extPrenom"], "Eve");
    assert_eq!(body["personName"], "DUPONT Eve", "nom concaténé trim : {body}");

    // Prénom absent → personName = ext_nom seul (trim, pas d'espace fin).
    let doc2 =
        insert_ext_document(&ctx, SEED_CONTRAT, "salarie", "202", "MARTIN", None).await;
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents?ext_id=202", Some(&ctx.user), None),
    )
    .await;
    let body = &list["items"][0];
    assert_eq!(body["id"], doc2, "{list}");
    assert_eq!(body["personName"], "MARTIN", "prenom NULL → nom seul : {body}");
    assert!(body["extPrenom"].is_null(), "{body}");

    // Document général (upload sans identité) → personName null.
    let (_, body) = upload_one(&ctx, None, SEED_CONTRAT, "gen.pdf", b"g").await;
    let gen_id = body.as_array().unwrap()[0]["id"].as_str().unwrap().to_string();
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
    assert_eq!(list["total"], 0, "un général ne matche jamais ext_id : {list}");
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
    assert_eq!(list["total"], 0, "doc salarié invisible sans rh : {list}");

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
    assert_eq!(list["total"], 1, "visible pour un user rh : {list}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Download — roundtrip octets, headers, 404 (absent OU fichier manquant)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn download_roundtrip_bytes() {
    let Some(ctx) = mount(&[]).await else { return };
    let person_id = create_person(&ctx, "client", "Tele", "Chargable").await;

    let content: Vec<u8> = (0..=255u8).collect();
    let (_, body) = upload_one(&ctx, Some(&person_id), SEED_CONTRAT, "blob.pdf", &content).await;
    let doc_id = body.as_array().unwrap()[0]["id"].as_str().unwrap().to_string();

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
        headers["content-disposition"],
        "attachment; filename=\"blob.pdf\"",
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
    std::fs::remove_dir_all(ctx.uploads.path().join("client")).expect("purge volume");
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
    let person_id = create_person(&ctx, "client", "Suprimé", "Doc").await;

    let (_, body) = upload_one(&ctx, Some(&person_id), SEED_CONTRAT, "keep.pdf", b"k").await;
    let keep_id = body.as_array().unwrap()[0]["id"].as_str().unwrap().to_string();
    let (_, body) = upload_one(&ctx, Some(&person_id), SEED_CONTRAT, "gone.pdf", b"g").await;
    let gone_item = body.as_array().unwrap()[0].clone();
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

    // Masqué de la liste globale…
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list["total"], 1, "soft delete masque de la liste : {list}");
    assert_eq!(list["items"][0]["id"], keep_id);

    // …et des documents de la fiche (GET /api/persons/{id}).
    let (_, detail) = serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/persons/{person_id}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    let docs = detail["documents"].as_array().expect("documents fiche");
    assert_eq!(docs.len(), 1, "soft delete masqué du détail fiche : {detail}");
    assert_eq!(docs[0]["id"], keep_id);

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
    // arbo UUID pure (spec v2 §4) : client/{person_id}/contrat/{YYYY}/{MM}/.
    let ym = chrono::Utc::now().date_naive().format("%Y/%m").to_string();
    let stored = ctx
        .uploads
        .path()
        .join("client")
        .join(&person_id)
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
    let (status, body) =
        upload_one(&ctx, None, SEED_CONTRAT, "info-pratique.pdf", b"i").await;
    assert_eq!(status, 201, "{body}");
    let item = &body.as_array().unwrap()[0];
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
    let client_id = create_person(&ctx, "client", "Muta", "Tion").await;
    let salarie_id = create_person(&ctx, "salarie", "Muta", "Tor").await;

    let (_, body) = upload_one(&ctx, Some(&client_id), SEED_CONTRAT, "doc.pdf", b"d").await;
    let doc_id = body.as_array().unwrap()[0]["id"].as_str().unwrap().to_string();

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
    assert_eq!(body, json!({"detail": "Date invalide : date_fin"}), "{body}");

    // Re-validation : type salarie sur fiche client (inchangée) → 422.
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

    // Déplacement vers fiche salarie AVEC type cohérent → 200.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"person_id": salarie_id, "type_id": SEED_DIPLOME})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["type_id"], SEED_DIPLOME);
    assert_eq!(body["type_code"], "diplome");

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
    let person_id = create_person(&ctx, "client", "Stat", "Us").await;
    let (_, body) = upload_one(&ctx, Some(&person_id), SEED_CONTRAT, "s.pdf", b"s").await;
    let doc_id = body.as_array().unwrap()[0]["id"].as_str().unwrap().to_string();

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
        request("GET", "/api/documents?status=archive", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list["total"], 1, "filtre status : {list}");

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
    assert_eq!(body["detail"][0]["loc"], json!(["body", "status"]), "{body}");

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
// person), shape pydantic sur champ requis manquant
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_validation_errors() {
    let Some(ctx) = mount(&[]).await else { return };
    let person_id = create_person(&ctx, "client", "Valid", "Ation").await;

    // date_fin invalide → 422 « Date invalide : date_fin ».
    let parts = [
        file_part("files", "d.pdf", "application/pdf", b"d".to_vec()),
        text_part("person_id", &person_id),
        text_part("type_id", SEED_CONTRAT),
        text_part("date_fin", "31/02/2027"),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body, json!({"detail": "Date invalide : date_fin"}), "{body}");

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
    assert_eq!(body, json!({"detail": "Date invalide : date_debut"}), "{body}");

    // type inconnu → 404 « Type introuvable » (contrôlé AVANT la fiche).
    let parts = [
        file_part("files", "d.pdf", "application/pdf", b"d".to_vec()),
        text_part("person_id", "00000000-0000-0000-0000-000000000000"),
        text_part("type_id", "00000000-0000-0000-0000-000000000001"),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body, json!({"detail": "Type introuvable"}), "{body}");

    // fiche inconnue (type OK) → 404 « Fiche introuvable ».
    let parts = [
        file_part("files", "d.pdf", "application/pdf", b"d".to_vec()),
        text_part("person_id", "00000000-0000-0000-0000-000000000000"),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body, json!({"detail": "Fiche introuvable"}), "{body}");

    // type_id absent → 422 shape pydantic loc ["body","type_id"].
    let parts = [file_part("files", "d.pdf", "application/pdf", b"d".to_vec())];
    let (status, body) = serve(
        ctx.router,
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["detail"][0]["loc"], json!(["body", "type_id"]), "{body}");
    assert_eq!(body["detail"][0]["type"], "missing", "{body}");
}

// ---------------------------------------------------------------------------
// Détail fiche — documents actifs triés date_fin ASC NULLS LAST puis
// created_at DESC (branchement Task 7 du GET /api/persons/{id})
// ---------------------------------------------------------------------------

#[tokio::test]
async fn person_detail_lists_documents_sorted() {
    let Some(ctx) = mount(&[]).await else { return };
    let person_id = create_person(&ctx, "client", "Detail", "Docs").await;

    // doc1 : avec date_fin lointaine ; doc2 : sans date_fin ; doc3 : soft-deleted.
    let parts = [
        file_part("files", "contrat-2030.pdf", "application/pdf", b"1".to_vec()),
        text_part("person_id", &person_id),
        text_part("type_id", SEED_CONTRAT),
        text_part("date_fin", "2030-06-30"),
    ];
    let (_, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    let doc1 = body.as_array().unwrap()[0]["id"].as_str().unwrap().to_string();

    let parts = [
        file_part("files", "avenant-sans-date.pdf", "application/pdf", b"2".to_vec()),
        text_part("person_id", &person_id),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (_, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    let doc2 = body.as_array().unwrap()[0]["id"].as_str().unwrap().to_string();

    let parts = [
        file_part("files", "deleted.pdf", "application/pdf", b"3".to_vec()),
        text_part("person_id", &person_id),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (_, body) = serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    let doc3 = body.as_array().unwrap()[0]["id"].as_str().unwrap().to_string();
    let (status, _) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{doc3}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200);

    // Détail fiche : docs actifs (deleted absent), tri date_fin ASC
    // NULLS LAST (doc1 avant doc2) puis created_at DESC.
    let (status, detail) = serve(
        ctx.router,
        request(
            "GET",
            &format!("/api/persons/{person_id}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200);
    let docs = detail["documents"].as_array().expect("documents : {detail}");
    assert_eq!(docs.len(), 2, "soft-deleted masqué : {detail}");
    for doc in docs {
        assert_document_item_shape(doc);
    }
    assert_eq!(docs[0]["id"], doc1, "date_fin 2030 ASC d'abord : {detail}");
    assert_eq!(docs[0]["date_fin"], "2030-06-30");
    assert_eq!(docs[1]["id"], doc2, "sans date_fin → NULLS LAST : {detail}");
    assert!(docs[1]["date_fin"].is_null());
}

// ---------------------------------------------------------------------------
// Multi-fichiers — un dépôt → N documents (parties files 1..n)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_multiple_files_201() {
    let Some(ctx) = mount(&[]).await else { return };
    let person_id = create_person(&ctx, "client", "Multi", "Files").await;

    let parts = [
        file_part("files", "a.pdf", "application/pdf", b"aaa".to_vec()),
        file_part("files", "b.pdf", "application/pdf", b"bbbb".to_vec()),
        text_part("person_id", &person_id),
        text_part("type_id", SEED_CONTRAT),
        text_part("titre", "Lot de deux"),
    ];
    let (status, body) = serve(
        ctx.router,
        multipart_request("/api/documents", Some(&ctx.manager), &parts),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let items = body.as_array().expect("tableau nu");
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
    assert_eq!(list["total"], 0, "rien d'écrit : {list}");

    ctx.teardown().await;
}
