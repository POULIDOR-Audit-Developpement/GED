// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests du fenêtrage keyset de `GET /api/documents` (vague 2, Task 6 —
//! spec 2026-11-23 §3.5) : cursor opaque (hex `micros|id` sans séparateur),
//! ni trou ni recouvrement entre pages, tiebreaker `id DESC` à `created_at`
//! identique, filtres combinables au cursor, 422 « Curseur invalide », cap
//! `page_size` 100, insensibilité aux insertions concurrentes, param legacy
//! `page` ignoré (breaking doux — la réponse reste une première page
//! keyset normale).
//!
//! Fixtures : INSERT direct de documents à `created_at` backdatés distincts
//! via SQL (l'upload n'est pas exercé ici). Montage miroir test_documents
//! (DB jetable + JWKS wiremock + habilitations complètes). PostgreSQL réel
//! jetable via `DATABASE_URL` (skip gracieux sans).

mod common;

use std::sync::Arc;

use common::{
    app_router, apply_app_migrations, fresh_pool, grant_domains, request, serve, setup_test_db,
    state_with_jwks, teardown_db, test_config,
};
use hub_client::state::AppState;
use serde_json::{json, Value};
use wiremock::MockServer;

/// id du type seedé `contrat` (both) — migration 001.
const SEED_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

/// Contexte de test : router + state + token user + DB jetable.
struct Ctx {
    router: axum::Router,
    state: Arc<AppState>,
    user: String,
    db_name: String,
}

/// Montage miroir test_documents : DB jetable + JWKS wiremock + router de
/// l'app. Habilitations complètes pour les fixtures (contrat = « both »,
/// mais le fail-closed exige AU MOINS une habilitation). Le keyset est en
/// lecture seule : seul le token user est requis.
async fn mount() -> Option<Ctx> {
    let db = setup_test_db().await?;
    let server = MockServer::start().await;
    let key = common::generate_key();
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    let state = state_with_jwks(&server, pool, &key, test_config(&server)).await;
    grant_domains(&state.pool, "alice", &["rh", "medicosocial"]).await;
    let user = common::token_for(&key, "alice", "user");
    Some(Ctx {
        router: app_router(state.clone()),
        state,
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

/// INSERT direct d'un document actif à `created_at` EXACT (backdaté par
/// l'appelant) — retourne l'id.
async fn insert_doc_at(
    ctx: &Ctx,
    type_id: &str,
    created_at: chrono::DateTime<chrono::Utc>,
) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, created_at) \
         VALUES ($1, $2, $3, $3, $4, 'application/pdf', 10, $5, 'tester', $6)",
    )
    .bind(&id)
    .bind(type_id)
    .bind(format!("Doc {id}"))
    .bind(format!("bulk/{id}.pdf"))
    .bind("0".repeat(64))
    .bind(created_at)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct document");
    id
}

/// INSERT direct d'un document actif RATTACHÉ à une identité locale
/// (ext_source='local' + snapshot ext_nom/ext_prenom, CHECK
/// `documents_ext_complete` tout-ou-rien) à `created_at` EXACT — retourne
/// l'id (design 2026-12-02-fiche-personne Task 2 : fenêtrage keyset ×
/// filtre ext_id de la fiche).
async fn insert_ext_doc_at(
    ctx: &Ctx,
    type_id: &str,
    ext_kind: &str,
    ext_id: &str,
    created_at: chrono::DateTime<chrono::Utc>,
) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, created_at, ext_source, ext_kind, ext_id, \
         ext_nom, ext_prenom) \
         VALUES ($1, $2, $3, $3, $4, 'application/pdf', 10, $5, 'tester', $6, \
         'local', $7, $8, 'DUPONT', 'Eve')",
    )
    .bind(&id)
    .bind(type_id)
    .bind(format!("Doc {id}"))
    .bind(format!("bulk/{id}.pdf"))
    .bind("0".repeat(64))
    .bind(created_at)
    .bind(ext_kind)
    .bind(ext_id)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct document ext");
    id
}

/// INSERT direct d'un type « both » — retourne son id (type concurrent pour
/// prouver l'étanchéité des filtres).
async fn insert_type(ctx: &Ctx, code: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO document_types (id, code, libelle, applies_to, sort_order, domain, \
         retention_years) VALUES ($1, $2, $2, 'both', 60, 'both', 3)",
    )
    .bind(&id)
    .bind(code)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT direct type");
    id
}

/// GET /api/documents (token user) avec la query string fournie.
async fn list(ctx: &Ctx, query: &str) -> (axum::http::StatusCode, Value) {
    serve(
        ctx.router.clone(),
        request(
            "GET",
            &format!("/api/documents{query}"),
            Some(&ctx.user),
            None,
        ),
    )
    .await
}

/// ids des items d'une réponse de liste, dans l'ordre renvoyé.
fn ids(body: &Value) -> Vec<String> {
    body["items"]
        .as_array()
        .expect("items présents")
        .iter()
        .map(|item| item["id"].as_str().expect("id").to_string())
        .collect()
}

/// Shape EXACTE de la réponse keyset : 3 clés seulement (plus de `total`,
/// plus de `page` — le COUNT coûteux disparaît avec son bug, spec §3.1).
fn assert_keyset_shape(body: &Value) {
    assert!(body.is_object(), "objet réponse : {body}");
    let obj = body.as_object().expect("objet réponse");
    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["has_more", "items", "next_cursor"],
        "shape keyset exacte : {body}"
    );
}

/// Suit le fenêtrage depuis la première page jusqu'à `has_more=false`,
/// en accumulant (tailles de pages, ids ordonnés, cursors suivis).
async fn walk_pages(ctx: &Ctx, first_query: &str) -> (Vec<usize>, Vec<String>) {
    let mut sizes: Vec<usize> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let query = match &cursor {
            Some(cursor) => format!("{first_query}&cursor={cursor}"),
            None => first_query.to_string(),
        };
        let (status, body) = list(ctx, &query).await;
        assert_eq!(status, 200, "{body}");
        // Shape 3 clés (has_more/items/next_cursor) sur CHAQUE page
        // parcourue, AVANT union des items — un retour hors contrat (ex.
        // `total` réapparu, clé renommée) casse ici, page par page.
        assert_keyset_shape(&body);
        sizes.push(ids(&body).len());
        seen.extend(ids(&body));
        if !body["has_more"].as_bool().unwrap_or(false) {
            assert!(body["next_cursor"].is_null(), "fin de liste : {body}");
            break;
        }
        cursor = Some(
            body["next_cursor"]
                .as_str()
                .expect("next_cursor présent quand has_more")
                .to_string(),
        );
    }
    (sizes, seen)
}

// ---------------------------------------------------------------------------
// keyset_pages_no_gap_no_overlap — 25 docs, page_size 10 : 10/10/5, union
// ordonnée = les 25 ids (tri created_at DESC), intersections vides
// ---------------------------------------------------------------------------

#[tokio::test]
async fn keyset_pages_no_gap_no_overlap() {
    let Some(ctx) = mount().await else { return };
    let now = chrono::Utc::now();
    // Insertion du plus récent au plus ancien : l'ordre d'insertion EST le
    // tri attendu (created_at DESC).
    let mut expected: Vec<String> = Vec::new();
    for i in 1..=25i64 {
        expected.push(insert_doc_at(&ctx, SEED_CONTRAT, now - chrono::Duration::minutes(i)).await);
    }

    let (sizes, seen) = walk_pages(&ctx, "?page_size=10").await;
    assert_eq!(
        sizes,
        vec![10, 10, 5],
        "fenêtrage exact 10/10/5 : {sizes:?}"
    );
    assert_eq!(seen, expected, "union ordonnée = les 25 ids : {seen:?}");
    let unique: std::collections::HashSet<&String> = seen.iter().collect();
    assert_eq!(unique.len(), seen.len(), "aucun recouvrement entre pages");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// keyset_has_more_false_at_end — dernière page : has_more=false,
// next_cursor=null (contrat front « fin de liste »)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn keyset_has_more_false_at_end() {
    let Some(ctx) = mount().await else { return };
    let now = chrono::Utc::now();
    for i in 1..=25i64 {
        insert_doc_at(&ctx, SEED_CONTRAT, now - chrono::Duration::minutes(i)).await;
    }

    // page 1 (10) → page 2 (10) → page 3 (5).
    let (_, body) = list(&ctx, "?page_size=10").await;
    assert_eq!(body["has_more"], true, "page 1 : {body}");
    let cursor = body["next_cursor"]
        .as_str()
        .expect("cursor page 1")
        .to_string();
    let (_, body) = list(&ctx, &format!("?page_size=10&cursor={cursor}")).await;
    assert_eq!(body["has_more"], true, "page 2 : {body}");
    let cursor = body["next_cursor"]
        .as_str()
        .expect("cursor page 2")
        .to_string();
    let (status, body) = list(&ctx, &format!("?page_size=10&cursor={cursor}")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["has_more"], false, "page 3 : {body}");
    assert!(body["next_cursor"].is_null(), "page 3 : {body}");
    assert_eq!(ids(&body).len(), 5, "reste 5 documents : {body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// keyset_stable_tiebreaker — 3 docs à created_at IDENTIQUE : l'ordre (et le
// fenêtrage) est fixé par id DESC, aucune perte ni doublon entre pages
// ---------------------------------------------------------------------------

#[tokio::test]
async fn keyset_stable_tiebreaker() {
    let Some(ctx) = mount().await else { return };
    let same = chrono::Utc::now() - chrono::Duration::minutes(30);
    let mut same_ids: Vec<String> = Vec::new();
    for _ in 0..3 {
        same_ids.push(insert_doc_at(&ctx, SEED_CONTRAT, same).await);
    }
    // Ordre attendu : id DESC (les ids uuid sont des chaînes ASCII — ordre
    // lexicographique stable, identique au tri SQL).
    same_ids.sort_unstable_by(|a, b| b.cmp(a));

    // Fenêtrage en 2 pages (page_size 2) : page 1 = les 2 plus grands ids,
    // page 2 = le dernier. Union complète, aucun doublon.
    let (_, body) = list(&ctx, "?page_size=2").await;
    assert_eq!(body["has_more"], true, "{body}");
    let page1 = ids(&body);
    assert_eq!(page1, &same_ids[..2], "tiebreaker id DESC : {body}");
    let cursor = body["next_cursor"].as_str().expect("cursor").to_string();
    let (_, body) = list(&ctx, &format!("?page_size=2&cursor={cursor}")).await;
    let page2 = ids(&body);
    assert_eq!(
        page2,
        vec![same_ids[2].clone()],
        "dernier id en page 2 : {body}"
    );
    assert_eq!(body["has_more"], false, "{body}");

    let mut union = page1.clone();
    union.extend(page2);
    let mut sorted = union.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), 3, "union complète sans doublon : {union:?}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// keyset_with_filters — filtre type_id + cursor combinés : la fenêtre ne
// contient QUE le type filtré (même mécanique de fenêtrage)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn keyset_with_filters() {
    let Some(ctx) = mount().await else { return };
    let autre = insert_type(&ctx, "keyset-autre").await;
    let now = chrono::Utc::now();
    // 3 contrats (les plus récents) + 3 documents d'un autre type : le
    // filtre + cursor ne doivent remonter QUE les contrats, ordonnés.
    let mut contrats: Vec<String> = Vec::new();
    for i in 1..=3i64 {
        contrats.push(insert_doc_at(&ctx, SEED_CONTRAT, now - chrono::Duration::minutes(i)).await);
    }
    for i in 4..=6i64 {
        insert_doc_at(&ctx, &autre, now - chrono::Duration::minutes(i)).await;
    }

    let (sizes, seen) = walk_pages(&ctx, &format!("?type_id={SEED_CONTRAT}&page_size=2")).await;
    assert_eq!(sizes, vec![2, 1], "2 pages de fenêtrage filtré : {sizes:?}");
    assert_eq!(
        seen, contrats,
        "fenêtre filtrée : uniquement les contrats : {seen:?}"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// keyset_invalid_cursor_422 — cursor illisible → 422 body exact (jamais
// 500, jamais une page silencieusement fausse)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn keyset_invalid_cursor_422() {
    let Some(ctx) = mount().await else { return };
    let now = chrono::Utc::now();
    insert_doc_at(&ctx, SEED_CONTRAT, now).await;

    // garbage → 422 « Curseur invalide ».
    let (status, body) = list(&ctx, "?cursor=garbage").await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body, json!({"detail": "Curseur invalide"}), "{body}");

    // Longueur fausse (courte, trop longue) → même 422. Le cas VIDE n'est
    // plus ici : `?cursor=` = absent (première page), cf.
    // `keyset_empty_cursor_is_first_page`.
    for bad in [
        "court",
        "0123456789abcdef-00000000-0000-0000-0000-00000000000extra",
    ] {
        let (status, body) = list(&ctx, &format!("?cursor={bad}")).await;
        assert_eq!(status, 422, "cursor « {bad} » : {body}");
        assert_eq!(body, json!({"detail": "Curseur invalide"}), "{body}");
    }

    // Bonne longueur (52 car.) mais hex illisible → 422 (décodage strict).
    let bad_hex = format!("{}00000000-0000-0000-0000-000000000000", "z".repeat(16));
    assert_eq!(bad_hex.len(), 52);
    let (status, body) = list(&ctx, &format!("?cursor={bad_hex}")).await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body, json!({"detail": "Curseur invalide"}), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// keyset_page_size_cap — page_size=500 → cap silencieux 100 (comportement
// existant), et le fenêtrage continue au-delà du cap
// ---------------------------------------------------------------------------

#[tokio::test]
async fn keyset_page_size_cap() {
    let Some(ctx) = mount().await else { return };
    // 105 documents en UNE requête, created_at décalés minute par minute
    // (id = md5 reformaté en uuid TEXT → 36 caractères, format requis par
    // le codec cursor ; sha256 n'a pas de CHECK de longueur).
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, created_at) \
         SELECT md5(g::text)::uuid::text, $1, 'Doc ' || g, 'doc' || g || '.pdf', \
         'bulk/' || g || '.pdf', 'application/pdf', 10, md5('x' || g), 'tester', \
         NOW() - (g || ' minutes')::interval \
         FROM generate_series(1, 105) g",
    )
    .bind(SEED_CONTRAT)
    .execute(&ctx.state.pool)
    .await
    .expect("INSERT bulk documents");

    let (status, body) = list(&ctx, "?page_size=500").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(ids(&body).len(), 100, "cap 100 silencieux : {body}");
    assert_eq!(body["has_more"], true, "{body}");

    // Les 5 restants, puis fin de liste.
    let cursor = body["next_cursor"].as_str().expect("cursor").to_string();
    let (_, body) = list(&ctx, &format!("?page_size=500&cursor={cursor}")).await;
    assert_eq!(ids(&body).len(), 5, "reste 5 : {body}");
    assert_eq!(body["has_more"], false, "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// keyset_concurrent_insert_no_duplicate — insertion d'un doc plus récent
// ENTRE page 1 et page 2 : la fenêtre avance sur le curseur (pas sur un
// rang) → page 2 = les restants attendus, sans doublon ni décalage
// ---------------------------------------------------------------------------

#[tokio::test]
async fn keyset_concurrent_insert_no_duplicate() {
    let Some(ctx) = mount().await else { return };
    let now = chrono::Utc::now();
    let mut expected: Vec<String> = Vec::new();
    for i in 1..=15i64 {
        expected.push(insert_doc_at(&ctx, SEED_CONTRAT, now - chrono::Duration::minutes(i)).await);
    }

    // Page 1 : les 10 plus récents.
    let (_, body) = list(&ctx, "?page_size=10").await;
    let page1 = ids(&body);
    assert_eq!(page1, &expected[..10], "{body}");
    let cursor = body["next_cursor"].as_str().expect("cursor").to_string();

    // Insertion CONCURRENTE d'un document plus récent que tout le reste.
    let latecomer = insert_doc_at(&ctx, SEED_CONTRAT, now).await;

    // Page 2 via le cursor : les 5 anciens restants (le nouveau doc,
    // postérieur au curseur, n'entre JAMAIS dans la fenêtre).
    let (_, body) = list(&ctx, &format!("?page_size=10&cursor={cursor}")).await;
    let page2 = ids(&body);
    assert_eq!(page2, &expected[10..], "les 5 restants attendus : {body}");
    assert!(
        !page2.contains(&latecomer),
        "le doc inséré après le curseur n'apparaît pas : {body}"
    );
    assert_eq!(body["has_more"], false, "{body}");
    for id in &page1 {
        assert!(!page2.contains(id), "pas de doublon avec page 1 : {id}");
    }

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// keyset_traverses_pages_with_ext_id_filter — 6 documents de LA MÊME
// personne (ext_id), page_size 2 : traverser TOUTES les pages sans perte ni
// doublon (total = 6), et SEULEMENT cette personne (design
// 2026-12-02-fiche-personne Task 2 — trou confirmé : le filtre ext_id
// n'était exercé qu'en première page, jamais combiné au cursor sur
// plusieurs fenêtres)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn keyset_traverses_pages_with_ext_id_filter() {
    let Some(ctx) = mount().await else { return };
    let now = chrono::Utc::now();
    // 6 documents rattachés à la même personne (ext_id fixe), types
    // MÉLANGÉS (contrat « both » seedé + type dédié « both » : la fenêtre
    // traverse le filtre domaine intersecté à l'habilitation — alice a
    // rh+medicosocial, tout est visible mais les deux clauses SQL
    // cohabitent au cursor).
    let rh_type = insert_type(&ctx, "keyset-ext-rh").await;
    // Insertion du plus récent au plus ancien : l'ordre d'insertion EST le
    // tri attendu (created_at DESC).
    let mut expected: Vec<String> = Vec::new();
    for i in 1..=6i64 {
        let type_id = if i % 2 == 0 {
            SEED_CONTRAT
        } else {
            rh_type.as_str()
        };
        expected.push(
            insert_ext_doc_at(
                &ctx,
                type_id,
                "client",
                "fiche-1",
                now - chrono::Duration::minutes(i),
            )
            .await,
        );
    }
    // 2 documents d'une AUTRE personne : jamais dans la fenêtre filtrée.
    insert_ext_doc_at(
        &ctx,
        SEED_CONTRAT,
        "client",
        "fiche-2",
        now - chrono::Duration::minutes(7),
    )
    .await;
    insert_ext_doc_at(
        &ctx,
        SEED_CONTRAT,
        "client",
        "fiche-2",
        now - chrono::Duration::minutes(8),
    )
    .await;

    // Traversée complète : 3 pages de 2, aucune perte, aucun doublon,
    // total = 6 — uniquement la fiche-1.
    let (sizes, seen) = walk_pages(&ctx, "?ext_id=fiche-1&ext_kind=client&page_size=2").await;
    assert_eq!(sizes, vec![2, 2, 2], "3 pages pleines : {sizes:?}");
    assert_eq!(
        seen, expected,
        "union ordonnée = les 6 ids de la fiche : {seen:?}"
    );
    let unique: std::collections::HashSet<&String> = seen.iter().collect();
    assert_eq!(unique.len(), 6, "aucun doublon entre pages");
    assert_eq!(
        seen.iter().filter(|id| expected.contains(id)).count(),
        6,
        "aucune perte (total = 6)"
    );

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// keyset_old_page_param_ignored — un ancien client envoyant ?page=3 obtient
// une première page keyset normale (pas de 500, pas de 422 — breaking doux,
// param ignoré par le déserialiseur)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn keyset_old_page_param_ignored() {
    let Some(ctx) = mount().await else { return };
    let now = chrono::Utc::now();
    let mut expected: Vec<String> = Vec::new();
    for i in 1..=7i64 {
        expected.push(insert_doc_at(&ctx, SEED_CONTRAT, now - chrono::Duration::minutes(i)).await);
    }

    // ?page=3 (hors limite : un OFFSET eût donné une page vide) + page_size=5
    // → 200, shape keyset, LES 5 PLUS RÉCENTS (première page, page ignorée),
    // has_more=true + cursor présent.
    let (status, body) = list(&ctx, "?page=3&page_size=5").await;
    assert_eq!(status, 200, "{body}");
    assert_keyset_shape(&body);
    assert_eq!(ids(&body), &expected[..5], "première page keyset : {body}");
    assert_eq!(body["has_more"], true, "{body}");
    assert!(!body["next_cursor"].is_null(), "{body}");

    ctx.teardown().await;
}

// ---------------------------------------------------------------------------
// keyset_empty_cursor_is_first_page — `?cursor=` (vide) est traité comme
// absent : première page keyset normale, PAS de 422 « Curseur invalide »
// (recipe smoke du plan : un client qui envoie `?cursor=` attend la page 1 ;
// le 422 strict reste réservé à une valeur non vide illisible)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn keyset_empty_cursor_is_first_page() {
    let Some(ctx) = mount().await else { return };
    let now = chrono::Utc::now();
    let mut expected: Vec<String> = Vec::new();
    for i in 1..=7i64 {
        expected.push(insert_doc_at(&ctx, SEED_CONTRAT, now - chrono::Duration::minutes(i)).await);
    }

    // ?cursor= (vide) + page_size=5 → 200, shape keyset, LES 5 PLUS RÉCENTS
    // (première page, cursor vide ≡ absent), has_more=true + cursor présent.
    let (status, body) = list(&ctx, "?cursor=&page_size=5").await;
    assert_eq!(status, 200, "{body}");
    assert_keyset_shape(&body);
    assert_eq!(ids(&body), &expected[..5], "première page keyset : {body}");
    assert_eq!(body["has_more"], true, "{body}");
    assert!(!body["next_cursor"].is_null(), "{body}");

    ctx.teardown().await;
}
