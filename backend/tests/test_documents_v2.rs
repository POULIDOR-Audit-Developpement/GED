// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests documents v2 (Task 4, plan 2026-11-22-ged-am-v2) — dédoublonnage
//! sha256 409, metadata JSONB (+ filtre `meta` @>), statuts 4 états,
//! prolongation `retention_until` au PUT.
//!
//! Pinés (Review Focus 3 du plan) :
//! - même octets 2× → second upload 409 `{"detail": "Document identique
//!   déjà présent", "existing_document_id": [...]}`, TOUT le batch refusé
//!   avant toute écriture ; après soft delete du premier → 201 OK ;
//! - metadata JSON hostile (profondeur > 3, > 8 Ko, clé > 64 car.,
//!   non-objet, JSON invalide) → 422 propre, JAMAIS panic ; objet valide
//!   persisté et resérialisé dans l'item ;
//! - filtre `meta=<JSON>` → `metadata @>` (1 doc sur 2) ;
//! - PATCH /status et PUT `status` acceptent les 4 états (422 sinon) ;
//! - PUT `retention_until` (DATE future libre, manager) reflété dans
//!   l'item (prolongation manuelle).
//!
//! Cloisonnement (Task 3) : fixtures en visibilité complète via
//! `grant_domains`. PostgreSQL réel jetable, skip gracieux sans
//! `HUB_TEST_DATABASE_URL`.

mod common;

use std::sync::Arc;

use common::{
    app_router, apply_app_migrations, file_part, fresh_pool, grant_domains, multipart_request,
    request, serve, setup_test_db, state_with_jwks, teardown_db, test_config, text_part, MpPart,
};
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::MockServer;

/// id du type seedé `contrat` (both) — migration 001/002.
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

/// Contexte de test : router + state + tokens + tempdir uploads + DB.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    manager: String,
    user: String,
    db_name: String,
}

/// Montage complet : DB jetable + JWKS wiremock + UPLOADS_DIR tempdir +
/// router de l'app. `None` → DB absente (skip gracieux).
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
    // Cloisonnement (Task 3) : visibilité complète pour les fixtures v1.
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

impl Ctx {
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

/// Upload (manager) avec champs libres (metadata, dates…) — (status, body).
async fn upload_parts(ctx: &Ctx, parts: &[MpPart]) -> (axum::http::StatusCode, Value) {
    serve(
        ctx.router.clone(),
        multipart_request("/api/documents", Some(&ctx.manager), parts),
    )
    .await
}

/// Upload d'un fichier simple (contrat) — (status, body).
async fn upload_one(
    ctx: &Ctx,
    filename: &str,
    bytes: &[u8],
    metadata: Option<&str>,
) -> (axum::http::StatusCode, Value) {
    let mut parts = vec![
        file_part("files", filename, "application/pdf", bytes.to_vec()),
        text_part("type_id", SEED_CONTRAT),
    ];
    if let Some(meta) = metadata {
        parts.push(text_part("metadata", meta));
    }
    upload_parts(ctx, &parts).await
}

/// Percent-encode une valeur de query string (JSON du filtre meta).
fn qs(raw: &str) -> String {
    let mut out = String::new();
    for byte in raw.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Dédoublonnage sha256 — doublons IGNORÉS (design 2026-11-29-ged-upload-bulk)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_duplicate_sha256_409() {
    let Some(ctx) = mount(&[]).await else { return };
    let content = b"%PDF-1.4 contrat unique".to_vec();

    // Premier dépôt → 201.
    let (status, body) = upload_one(&ctx, "premier.pdf", &content, None).await;
    assert_eq!(status, 201, "{body}");
    let first_id = body["items"].as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Mêmes octets (nom différent) → 201 : ignoré + rapporté, un seul doc.
    let (status, body) = upload_one(&ctx, "second.pdf", &content, None).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["items"], json!([]), "{body}");
    assert_eq!(body["skipped"][0]["reason"], "duplicate_existing", "{body}");
    assert_eq!(body["skipped"][0]["existing_document_id"], json!(first_id));

    // Un seul document en base (le second ignoré).
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 1, "le doublon ignoré : {list}");

    // Batch : 1 nouveau fichier + 1 doublon → le nouveau est créé, le
    // doublon ignoré (le lot n'est plus bloqué).
    let parts = vec![
        file_part(
            "files",
            "nouveau.pdf",
            "application/pdf",
            b"brand-new".to_vec(),
        ),
        file_part("files", "doublon.pdf", "application/pdf", content.clone()),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = upload_parts(&ctx, &parts).await;
    assert_eq!(status, 201, "{body}");
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    let items = body["items"].as_array().unwrap();
    assert_eq!(
        items.len(),
        1,
        "le nouveau créé, le doublon ignoré : {body}"
    );
    assert_eq!(items[0]["filename"], json!("nouveau.pdf"));
    assert_eq!(body["skipped"].as_array().unwrap().len(), 1, "{body}");
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 2, "nouveau + premier : {list}");

    // Soft delete du premier → le même contenu re-déposable (201).
    let (status, _) = serve(
        ctx.router.clone(),
        request(
            "DELETE",
            &format!("/api/documents/{first_id}"),
            Some(&ctx.manager),
            None,
        ),
    )
    .await;
    assert_eq!(status, 200);
    let (status, body) = upload_one(&ctx, "repousse.pdf", &content, None).await;
    assert_eq!(status, 201, "deleted ne bloque plus : {body}");
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 2, "le deleted reste invisible : {list}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// metadata JSONB — objet valide persisté, JSON hostile → 422 propre
// ---------------------------------------------------------------------------

#[tokio::test]
async fn metadata_validation() {
    let Some(ctx) = mount(&[]).await else { return };

    // Objet valide (profondeur 3) → 201, persisté et resérialisé dans
    // l'item (les autres champs item inchangés).
    let ok_meta = r#"{"financeur":"CDAD","montant":1500,"imbrique":{"niveau":{"profond":1}}}"#;
    let (status, body) = upload_one(&ctx, "avec-meta.pdf", b"meta", Some(ok_meta)).await;
    assert_eq!(status, 201, "{body}");
    let item = &body["items"].as_array().unwrap()[0];
    assert_eq!(
        item["metadata"],
        json!({
            "financeur": "CDAD",
            "montant": 1500,
            "imbrique": {"niveau": {"profond": 1}},
        }),
        "resérialisé dans l'item : {item}"
    );
    let doc_id = item["id"].as_str().unwrap().to_string();

    // Relecture PUT (notes seules) : metadata intacte dans l'item.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"notes": "lecture"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["metadata"]["financeur"], "CDAD", "{body}");

    // Champ metadata absent → null dans l'item.
    let (status, body) = upload_one(&ctx, "sans-meta.pdf", b"vide", None).await;
    assert_eq!(status, 201, "{body}");
    assert!(
        body["items"].as_array().unwrap()[0]["metadata"].is_null(),
        "{body}"
    );

    // Profondeur 4 → 422.
    let (status, body) = upload_one(
        &ctx,
        "profond.pdf",
        b"p",
        Some(r#"{"a":{"b":{"c":{"d":1}}}}"#),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert!(body["detail"].is_string(), "422 propre : {body}");

    // ~9 Ko sérialisés > GED_METADATA_MAX_BYTES (défaut 8192) → 422.
    let gros = json!({ "k": "x".repeat(9000) }).to_string();
    let (status, body) = upload_one(&ctx, "gros.pdf", b"g", Some(&gros)).await;
    assert_eq!(status, 422, "{body}");

    // Clé de 65 caractères → 422.
    let long_key = "k".repeat(65);
    let (status, body) = upload_one(
        &ctx,
        "cle-longue.pdf",
        b"c",
        Some(&json!({ long_key: 1 }).to_string()),
    )
    .await;
    assert_eq!(status, 422, "{body}");

    // Tableau (non-objet) → 422.
    let (status, body) = upload_one(&ctx, "tableau.pdf", b"t", Some("[1,2,3]")).await;
    assert_eq!(status, 422, "{body}");

    // JSON invalide → 422 (jamais panic).
    let (status, body) = upload_one(&ctx, "invalide.pdf", b"i", Some("{not json")).await;
    assert_eq!(status, 422, "{body}");

    // Rien de tout ça n'a été écrit (les 422 n'écrivent pas) : 2 docs seulement.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 2, "les 422 n'écrivent rien : {list}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// G12 — dédoublonnage INTRA-batch : le premier gardé, les suivants ignorés
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_intra_batch_duplicate_409() {
    let Some(ctx) = mount(&[]).await else { return };
    let content = b"%PDF-1.4 meme lot deux fois".to_vec();

    // Deux parts `files` avec LES MÊMES octets → 201 : la première est
    // gardée, la seconde ignorée (`duplicate_in_batch`).
    let parts = vec![
        file_part("files", "copie-a.pdf", "application/pdf", content.clone()),
        file_part("files", "copie-b.pdf", "application/pdf", content.clone()),
        text_part("type_id", SEED_CONTRAT),
    ];
    let (status, body) = upload_parts(&ctx, &parts).await;
    assert_eq!(status, 201, "{body}");
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{body}");
    assert_eq!(items[0]["filename"], json!("copie-a.pdf"));
    let skipped = body["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{body}");
    assert_eq!(skipped[0]["filename"], json!("copie-b.pdf"));
    assert_eq!(skipped[0]["reason"], json!("duplicate_in_batch"));

    // Un seul doc en base, un seul fichier sur le volume (l'ignoré n'a
    // jamais été persisté).
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 1, "un seul doc : {list}");
    let volume = std::fs::read_dir(std::path::Path::new(&ctx.state.cfg.uploads_dir))
        .expect("uploads dir lisible")
        .filter_map(|entry| entry.ok())
        .count();
    // Racine du volume = l'arbo du doc CONSERVÉ (general/none/contrat/…) ;
    // l'ignoré n'a jamais été persisté (aucun fichier à lui).
    assert_eq!(
        volume, 1,
        "l'arbo du conservé seul à la racine : {volume} entrées"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// G14 — metadata : limite de 64 CARACTÈRES (pas bytes) — multibyte piné
// ---------------------------------------------------------------------------

#[tokio::test]
async fn metadata_key_limit_is_characters_not_bytes() {
    let Some(ctx) = mount(&[]).await else { return };

    // Clé de 70 emoji (70 caractères, ~280 octets) → 422 : la limite
    // compte des CARACTÈRES, un multibyte court ne passe pas par le
    // byte-count.
    let emoji_key: String = "🎯".repeat(70);
    let (status, body) = upload_one(
        &ctx,
        "emoji-keys.pdf",
        b"e",
        Some(&json!({ emoji_key: 1 }).to_string()),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"],
        json!("Metadata invalide : clés de 64 caractères maximum"),
        "{body}"
    );

    // Clé de EXACTEMENT 64 caractères multibytes (256 octets) → 201 OK :
    // la borne inclusive reste acceptée quel que soit l'encodage.
    let multibyte_64: String = "é".repeat(64);
    let (status, body) = upload_one(
        &ctx,
        "multibyte-64.pdf",
        b"m",
        Some(&json!({ multibyte_64: "ok" }).to_string()),
    )
    .await;
    assert_eq!(status, 201, "64 caractères multibytes acceptés : {body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Filtre liste meta=<JSON> — metadata @> jsonb
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_meta_filter() {
    let Some(ctx) = mount(&[]).await else { return };
    let (status, body) = upload_one(
        &ctx,
        "cdad.pdf",
        b"a",
        Some(r#"{"financeur":"CDAD","ville":"Lyon"}"#),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let cdad_id = body["items"].as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, _) = upload_one(
        &ctx,
        "autre.pdf",
        b"b",
        Some(r#"{"financeur":"Departement"}"#),
    )
    .await;
    assert_eq!(status, 201);

    // meta={"financeur":"CDAD"} → contient (1 seul), même avec d'autres clés.
    let query = format!("/api/documents?meta={}", qs(r#"{"financeur":"CDAD"}"#));
    let (status, list) = serve(
        ctx.router.clone(),
        request("GET", &query, Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(list_len(&list), 1, "@> containment : {list}");
    assert_eq!(list["items"][0]["id"], cdad_id, "{list}");

    // Sans filtre : les deux.
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", "/api/documents", Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 2, "{list}");

    // Filtre sans correspondance → 0 (pas d'erreur).
    let query = format!("/api/documents?meta={}", qs(r#"{"financeur":"Inconnu"}"#));
    let (_, list) = serve(
        ctx.router.clone(),
        request("GET", &query, Some(&ctx.user), None),
    )
    .await;
    assert_eq!(list_len(&list), 0, "{list}");

    // JSON invalide dans le filtre → 422 propre (jamais panic/500).
    let query = format!("/api/documents?meta={}", qs("{invalide"));
    let (status, body) = serve(
        ctx.router.clone(),
        request("GET", &query, Some(&ctx.user), None),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert!(body["detail"].is_string(), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Statuts — 4 états au PATCH /status et au PUT `status` (422 sinon)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn statuses_four_states() {
    let Some(ctx) = mount(&[]).await else { return };
    let (status, body) = upload_one(&ctx, "statuts.pdf", b"s", None).await;
    assert_eq!(status, 201, "{body}");
    let doc_id = body["items"].as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Cycle des 4 états via PATCH.
    for wanted in ["brouillon", "en_attente_signature", "actif", "archive"] {
        let (status, body) = serve(
            ctx.router.clone(),
            request(
                "PATCH",
                &format!("/api/documents/{doc_id}/status"),
                Some(&ctx.manager),
                Some(json!({"status": wanted})),
            ),
        )
        .await;
        assert_eq!(status, 200, "PATCH {wanted} : {body}");
        assert_eq!(body["status"], wanted, "{body}");

        // Le filtre liste `status=` accepte les 4 états.
        let (_, list) = serve(
            ctx.router.clone(),
            request(
                "GET",
                &format!("/api/documents?status={wanted}"),
                Some(&ctx.user),
                None,
            ),
        )
        .await;
        assert_eq!(list_len(&list), 1, "filtre status={wanted} : {list}");
    }

    // État inconnu → 422 (shape pydantic enum, miroir v1).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PATCH",
            &format!("/api/documents/{doc_id}/status"),
            Some(&ctx.manager),
            Some(json!({"status": "expire"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["detail"][0]["type"], "enum", "{body}");

    // PUT `status` : accepte un état de signature (422 sinon).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"status": "en_attente_signature"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["status"], "en_attente_signature", "{body}");

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"status": "bogus"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body["detail"][0]["loc"],
        json!(["body", "status"]),
        "{body}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// PUT retention_until — prolongation manuelle reflétée dans l'item
// ---------------------------------------------------------------------------

#[tokio::test]
async fn put_retention_prolongation() {
    let Some(ctx) = mount(&[]).await else { return };
    let (status, body) = upload_one(&ctx, "prolonge.pdf", b"p", None).await;
    assert_eq!(status, 201, "{body}");
    let doc_id = body["items"].as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // retention_until absent à l'upload (aucun hook ici — Task 5).
    let (_, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"retention_until": "2030-12-31"})),
        ),
    )
    .await;
    assert_eq!(body["retention_until"], "2030-12-31", "prolongé : {body}");

    // Date passée → 422 (prolongation = future).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"retention_until": "2020-01-01"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");

    // Date invalide → 422 miroir v1.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"retention_until": "31/12/2030"})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        body,
        json!({"detail": "Date invalide : retention_until"}),
        "{body}"
    );

    // null → prolongation retirée (retention_until = NULL).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"retention_until": null})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["retention_until"].is_null(), "{body}");

    // PUT metadata : revalidation (objet OK persisté, hostile → 422).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"metadata": {"source": "contrat-2026"}})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["metadata"],
        json!({"source": "contrat-2026"}),
        "{body}"
    );

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"metadata": [1, 2]})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");

    // PUT metadata trop volumineux (> 8 Ko défaut) → 422.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{doc_id}"),
            Some(&ctx.manager),
            Some(json!({"metadata": {"k": "x".repeat(9000)}})),
        ),
    )
    .await;
    assert_eq!(status, 422, "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// Task 3 (design 2026-11-30) — PUT : éviction ciblée `ai_meta_keys` (une
// édition humaine retire EXACTEMENT la/les clés modifiées) + hook sync
// Meili sur changement réel de titre/dates/metadata (revue builder Q1 :
// sans lui, « ACME corrigé à la main » restait introuvable).
// ---------------------------------------------------------------------------

/// Fixture : doc TYPÉ uploadé via l'API puis `ai_meta_keys`/`metadata`
/// posés en SQL (l'API n'écrit jamais ai_meta_keys — suivi réservé à
/// l'IA et au backfill 010).
async fn seed_ai_doc(ctx: &Ctx) -> String {
    let (status, body) = upload_one(&ctx, "facture-ia.pdf", b"facture", None).await;
    assert_eq!(status, 201, "{body}");
    let id = body["items"][0]["id"].as_str().expect("id").to_string();
    sqlx::query(
        "UPDATE documents SET metadata = $2::jsonb, ai_meta_keys = $3::jsonb, \
         ai_meta_suggested = TRUE WHERE id = $1",
    )
    .bind(&id)
    .bind(r#"{"fournisseur": "ACME", "montant": "100"}"#)
    .bind(r#"["titre", "date_debut", "fournisseur", "montant"]"#)
    .execute(&ctx.state.pool)
    .await
    .expect("seed ai_meta_keys");
    id
}

/// `ai_meta_keys` du document, en SET de strings (ordre sans contrat).
async fn ai_keys_of(ctx: &Ctx, id: &str) -> std::collections::BTreeSet<String> {
    let (v,): (Value,) = sqlx::query_as("SELECT ai_meta_keys FROM documents WHERE id = $1")
        .bind(id)
        .fetch_one(&ctx.state.pool)
        .await
        .expect("lecture ai_meta_keys");
    v.as_array()
        .expect("tableau")
        .iter()
        .map(|k| k.as_str().expect("string").to_string())
        .collect()
}

/// Nombre de jobs `sync` du document.
async fn sync_jobs_of(ctx: &Ctx, id: &str) -> i64 {
    let (n,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'")
            .bind(id)
            .fetch_one(&ctx.state.pool)
            .await
            .expect("compte jobs sync");
    n
}

#[tokio::test]
async fn put_metadata_edit_evicts_only_changed_keys() {
    let Some(ctx) = mount(&[]).await else { return };
    let id = seed_ai_doc(&ctx).await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{id}"),
            Some(&ctx.manager),
            // fournisseur CHANGE, montant identique : seule « fournisseur »
            // est évitée (« montant » garde son badge).
            Some(json!({"metadata": {"fournisseur": "ACME SAS", "montant": "100"}})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    let keys = ai_keys_of(&ctx, &id).await;
    assert_eq!(
        keys,
        ["titre", "date_debut", "montant"]
            .into_iter()
            .map(String::from)
            .collect(),
        "fournisseur modifié → éviction ciblée, autres clés intactes"
    );
    assert_eq!(sync_jobs_of(&ctx, &id).await, 1, "UN job sync enfilé");

    ctx.teardown().await;
}

#[tokio::test]
async fn put_title_edit_evicts_titre_only() {
    let Some(ctx) = mount(&[]).await else { return };
    let id = seed_ai_doc(&ctx).await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{id}"),
            Some(&ctx.manager),
            Some(json!({"titre": "Titre humain"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    let keys = ai_keys_of(&ctx, &id).await;
    assert_eq!(
        keys,
        ["date_debut", "fournisseur", "montant"]
            .into_iter()
            .map(String::from)
            .collect(),
        "titre modifié → « titre » seul retiré, metadata intactes"
    );

    ctx.teardown().await;
}

#[tokio::test]
async fn put_notes_only_touches_nothing() {
    let Some(ctx) = mount(&[]).await else { return };
    let id = seed_ai_doc(&ctx).await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{id}"),
            Some(&ctx.manager),
            Some(json!({"notes": "lecture"})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    let keys = ai_keys_of(&ctx, &id).await;
    assert_eq!(
        keys,
        ["titre", "date_debut", "fournisseur", "montant"]
            .into_iter()
            .map(String::from)
            .collect(),
        "notes seules : ai_meta_keys INTACT (dirty-tracking)"
    );
    assert_eq!(
        sync_jobs_of(&ctx, &id).await,
        0,
        "aucun job sync (rien changé)"
    );

    ctx.teardown().await;
}

/// Revue finale Important 2 : VIDER les métadonnées (dialogue →
/// `metadata: null`) est l'édition humaine la plus radicale — elle évique
/// TOUTES les anciennes clés. Sinon, la réaddition ultérieure d'une clé
/// ressort avec un badge « ✦ IA » mensonger et PERSISTANT (la garde
/// d'éviction saute quand `metadata` est NULL).
#[tokio::test]
async fn put_metadata_cleared_then_readded_evicts_everything() {
    let Some(ctx) = mount(&[]).await else { return };
    let id = seed_ai_doc(&ctx).await;

    // 1. Vidage total (le front envoie metadata: null).
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{id}"),
            Some(&ctx.manager),
            Some(json!({"metadata": null})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let keys = ai_keys_of(&ctx, &id).await;
    assert!(
        !keys.contains("fournisseur") && !keys.contains("montant"),
        "vidage : toutes les clés metadata éviquées (reste : {keys:?})"
    );
    assert!(
        keys.contains("titre") && keys.contains("date_debut"),
        "les clés non-metadata restent intactes : {keys:?}"
    );

    // 2. Réaddition HUMAINE de « fournisseur » : JAMAIS re-marquée IA.
    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{id}"),
            Some(&ctx.manager),
            Some(json!({"metadata": {"fournisseur": "X"}})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(
        !ai_keys_of(&ctx, &id).await.contains("fournisseur"),
        "fournisseur réajouté par un humain : JAMAIS de badge IA"
    );

    ctx.teardown().await;
}

/// Revue finale Minor 4 (trou du Review Focus 3) : le dialogue réel envoie
/// TOUJOURS metadata (DocumentEditDialog) — un PUT metadata IDENTIQUE à la
/// stockée ne doit rien éviquer ni enfiler de sync (comparaison JSONB).
#[tokio::test]
async fn put_metadata_identical_touches_nothing() {
    let Some(ctx) = mount(&[]).await else { return };
    let id = seed_ai_doc(&ctx).await;

    let (status, body) = serve(
        ctx.router.clone(),
        request(
            "PUT",
            &format!("/api/documents/{id}"),
            Some(&ctx.manager),
            // Identique au seed : {"fournisseur":"ACME","montant":"100"}.
            Some(json!({"metadata": {"fournisseur": "ACME", "montant": "100"}})),
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    let keys = ai_keys_of(&ctx, &id).await;
    assert_eq!(
        keys,
        ["titre", "date_debut", "fournisseur", "montant"]
            .into_iter()
            .map(String::from)
            .collect(),
        "metadata identique : ai_meta_keys INTACT"
    );
    assert_eq!(
        sync_jobs_of(&ctx, &id).await,
        0,
        "metadata identique : aucun job sync"
    );

    ctx.teardown().await;
}
