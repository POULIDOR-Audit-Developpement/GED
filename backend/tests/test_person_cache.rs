// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests du module `person_cache` (Task 3, plan
//! 2026-11-22-ged-identities-ged-am) :
//! - `upsert_many` : INSERT ... ON CONFLICT DO UPDATE idempotent (1 ligne,
//!   `cached_at` rafraîchi) + normalisation `""` → NULL AVANT bind (colonne
//!   `date_naissance DATE`, pass-through Philia) ;
//! - PROPAGATION : documents rattachés (`ext_source='philia'` + kind/id
//!   match) reçoivent le nouveau ext_nom/ext_prenom SI ET SEULEMENT SI la
//!   valeur a changé → job `sync` en file pour chaque document touché ;
//!   0 changement → 0 job (et un changement hors nom/prénom — ville — ne
//!   propage pas) ;
//! - `search` : ILIKE '%q%' sur nom/prenom, ext_id exact si q tout-chiffres,
//!   filtre kind, ORDER BY nom, LIMIT.
//!
//! Harness DB direct (pas de routeur) — miroir `test_migration_identities.rs`.
//! PostgreSQL réel jetable via `HUB_TEST_DATABASE_URL` (skip gracieux sans).

mod common;

use common::{apply_app_migrations, fresh_pool, setup_test_db, teardown_db};
use ged_am::person_cache::{get, search, upsert_many};
use ged_am::proxy_metier::PmPerson;
use sqlx::PgPool;
use std::time::Duration;

/// id du type seedé `contrat` (migration 001, ON CONFLICT idempotent) —
/// INSERT documents directs.
const SEED_TYPE_CONTRAT: &str = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb";

/// PmPerson conforme (client 201) — `telephone` présent CÔTÉ AMONT mais la
/// table `person_cache` n'a PAS de colonne telephone (Task 3 : non stocké).
fn person_dupont() -> PmPerson {
    PmPerson {
        kind: "client".to_string(),
        ext_id: "201".to_string(),
        nom: "DUPONT".to_string(),
        prenom: Some("Eve".to_string()),
        ville: Some("Saint-Lô".to_string()),
        date_naissance: Some("1952-03-14".to_string()),
        telephone: Some("02 33 10 20 30".to_string()),
        agency_id: Some("agence-nord".to_string()),
    }
}

struct Db {
    pool: PgPool,
    name: String,
}

impl Db {
    async fn teardown(self) {
        self.pool.close().await;
        teardown_db(&self.name).await;
    }
}

async fn mount_db() -> Option<Db> {
    let db = setup_test_db().await?;
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;
    Some(Db { pool, name: db.name })
}

/// Document rattaché directement en base à l'identité (philia, client, 201)
/// avec ext_nom/ext_prenom fournis (état « avant propagation »).
async fn seed_ext_document(pool: &PgPool, id: &str, nom: &str, prenom: Option<&str>) {
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, \
         size_bytes, sha256, uploaded_by, ext_source, ext_kind, ext_id, ext_nom, ext_prenom) \
         VALUES ($1, $2, 'Contrat', 'contrat.pdf', $3, 10, $4, 'tester', \
         'philia', 'client', '201', $5, $6)",
    )
    .bind(id)
    .bind(SEED_TYPE_CONTRAT)
    .bind(format!("test/{id}/contrat.pdf"))
    .bind("a".repeat(64))
    .bind(nom)
    .bind(prenom)
    .execute(pool)
    .await
    .expect("insert document ext direct");
}

/// (ext_nom, ext_prenom) du document.
async fn doc_names(pool: &PgPool, id: &str) -> (String, Option<String>) {
    sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT ext_nom, ext_prenom FROM documents WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .expect("document présent")
}

/// Nombre de jobs `sync` en file pour un document.
async fn sync_jobs(pool: &PgPool, document_id: &str) -> i64 {
    sqlx::query_as::<_, (i64,)>(
        "SELECT COUNT(*) FROM jobs WHERE document_id = $1 AND job_type = 'sync'",
    )
    .bind(document_id)
    .fetch_one(pool)
    .await
    .expect("count jobs")
    .0
}

// ---------------------------------------------------------------------------
// upsert_many — idempotent, cached_at rafraîchi, telephone jamais stocké
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upsert_is_idempotent_and_refreshes() {
    let Some(db) = mount_db().await else { return };
    let pool = &db.pool;

    // 1er upsert : ligne créée, aucune propagation (aucun document).
    let propagated = upsert_many(pool, &[person_dupont()]).await.expect("upsert 1");
    assert_eq!(propagated, 0, "aucun document rattaché → 0 propagé");

    let first = get(pool, "client", "201").await.expect("get 1").expect("ligne créée");
    assert_eq!(first.ext_kind, "client");
    assert_eq!(first.ext_id, "201");
    assert_eq!(first.nom, "DUPONT");
    assert_eq!(first.prenom.as_deref(), Some("Eve"));
    assert_eq!(first.ville.as_deref(), Some("Saint-Lô"));
    assert_eq!(first.date_naissance.as_deref(), Some("1952-03-14"));
    assert_eq!(first.agency_id.as_deref(), Some("agence-nord"));

    // 2e upsert (mêmes valeurs) : TOUJOURS 1 ligne, cached_at rafraîchi.
    tokio::time::sleep(Duration::from_millis(20)).await;
    let propagated = upsert_many(pool, &[person_dupont()]).await.expect("upsert 2");
    assert_eq!(propagated, 0, "aucun changement de nom/prénom → 0 propagé");

    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM person_cache")
        .fetch_one(pool)
        .await
        .expect("count");
    assert_eq!(count.0, 1, "upsert idempotent : une seule ligne");

    let second = get(pool, "client", "201").await.expect("get 2").expect("ligne intacte");
    assert_eq!(second.nom, "DUPONT", "valeurs inchangées");
    assert!(
        second.cached_at > first.cached_at,
        "cached_at rafraîchi ({:?} → {:?})",
        first.cached_at,
        second.cached_at
    );

    db.teardown().await;
}

// ---------------------------------------------------------------------------
// upsert_many — normalisation "" → NULL AVANT bind (date DATE la refuserait)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upsert_normalizes_empty_strings_to_null() {
    let Some(db) = mount_db().await else { return };
    let pool = &db.pool;

    // Pass-through Philia : chaînes vides sur les champs optionnels
    // (date_naissance vide → bind brut casserait sur la colonne DATE).
    let empty = PmPerson {
        kind: "salarie".to_string(),
        ext_id: "77".to_string(),
        nom: "LEROY".to_string(),
        prenom: Some(String::new()),
        ville: Some(String::new()),
        date_naissance: Some(String::new()),
        telephone: Some(String::new()),
        agency_id: Some(String::new()),
    };
    upsert_many(pool, &[empty]).await.expect("upsert vide OK (normalisé)");

    let rec = get(pool, "salarie", "77").await.expect("get").expect("ligne créée");
    assert_eq!(rec.prenom, None, "prenom \"\" → NULL");
    assert_eq!(rec.ville, None, "ville \"\" → NULL");
    assert_eq!(rec.date_naissance, None, "date_naissance \"\" → NULL");
    assert_eq!(rec.agency_id, None, "agency_id \"\" → NULL");

    db.teardown().await;
}

// ---------------------------------------------------------------------------
// upsert_many — propagation documents rattachés + jobs sync
// ---------------------------------------------------------------------------

#[tokio::test]
async fn propagation_updates_documents_and_enqueues_sync() {
    let Some(db) = mount_db().await else { return };
    let pool = &db.pool;

    // 2 documents rattachés à l'identité (philia, client, 201), 1 document
    // d'une AUTRE identité (ext_id 999 — jamais touché par la propagation).
    seed_ext_document(pool, "doc-a", "DUPONT ANCIEN", Some("Ancien")).await;
    seed_ext_document(pool, "doc-b", "DUPONT ANCIEN", None).await;
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, \
         size_bytes, sha256, uploaded_by, ext_source, ext_kind, ext_id, ext_nom) \
         VALUES ('doc-x', $1, 'Autre', 'autre.pdf', 'test/doc-x/autre.pdf', 10, $2, \
         'tester', 'philia', 'client', '999', 'MARTIN')",
    )
    .bind(SEED_TYPE_CONTRAT)
    .bind("b".repeat(64))
    .execute(pool)
    .await
    .expect("insert document autre identité");

    // Upsert avec nom/prénom changés → les 2 documents rattachés suivent,
    // 2 jobs sync en file ; le document d'une autre identité est intact.
    let propagated = upsert_many(pool, &[person_dupont()])
        .await
        .expect("upsert propagé");
    assert_eq!(propagated, 2, "2 documents propagés");

    assert_eq!(
        doc_names(pool, "doc-a").await,
        ("DUPONT".to_string(), Some("Eve".to_string())),
        "doc-a suit nom + prénom"
    );
    assert_eq!(
        doc_names(pool, "doc-b").await,
        ("DUPONT".to_string(), Some("Eve".to_string())),
        "doc-b suit nom + prénom"
    );
    assert_eq!(doc_names(pool, "doc-x").await.0, "MARTIN", "autre identité intacte");

    assert_eq!(sync_jobs(pool, "doc-a").await, 1, "job sync doc-a");
    assert_eq!(sync_jobs(pool, "doc-b").await, 1, "job sync doc-b");
    assert_eq!(sync_jobs(pool, "doc-x").await, 0, "aucun job pour doc-x");

    // Upsert SANS changement nom/prénom (seule la ville bouge) → 0 job, et
    // la ville du cache est néanmoins rafraîchie (propagation = nom/prénom).
    let mut moved = person_dupont();
    moved.ville = Some("Bayeux".to_string());
    let propagated = upsert_many(pool, &[moved]).await.expect("upsert ville");
    assert_eq!(propagated, 0, "changement hors nom/prénom → 0 propagé");
    assert_eq!(sync_jobs(pool, "doc-a").await, 1, "toujours 1 seul job doc-a");
    assert_eq!(sync_jobs(pool, "doc-b").await, 1, "toujours 1 seul job doc-b");
    let rec = get(pool, "client", "201").await.expect("get").expect("ligne");
    assert_eq!(rec.ville.as_deref(), Some("Bayeux"), "cache ville rafraîchi");

    // Upsert strictement identique → 0 job (idempotence de la propagation).
    let propagated = upsert_many(pool, &[person_dupont()]).await.expect("upsert encore");
    assert_eq!(propagated, 0, "aucun changement → 0 propagé");
    assert_eq!(sync_jobs(pool, "doc-a").await, 1, "pas de job fantôme");

    db.teardown().await;
}

// ---------------------------------------------------------------------------
// search — ILIKE nom/prenom, ext_id exact si tout-chiffres, kind, ORDER, LIMIT
// ---------------------------------------------------------------------------

#[tokio::test]
async fn search_matches_name_and_exact_numeric_id() {
    let Some(db) = mount_db().await else { return };
    let pool = &db.pool;

    let martin = PmPerson {
        kind: "client".to_string(),
        ext_id: "42".to_string(),
        nom: "MARTIN".to_string(),
        prenom: Some("Paul".to_string()),
        ville: None,
        date_naissance: None,
        telephone: None,
        agency_id: None,
    };
    let marie = PmPerson {
        kind: "salarie".to_string(),
        ext_id: "7".to_string(),
        nom: "DUPONT".to_string(),
        prenom: Some("Marie".to_string()),
        ville: None,
        date_naissance: None,
        telephone: None,
        agency_id: None,
    };
    upsert_many(pool, &[person_dupont(), martin, marie])
        .await
        .expect("seed cache");

    // ILIKE '%q%' sur nom (insensible casse) → 2 DUPONT.
    let hits = search(pool, "dupont", None, 15).await.expect("search nom");
    assert_eq!(hits.len(), 2, "2 DUPONT : {hits:?}");

    // ILIKE sur prenom.
    let hits = search(pool, "paul", None, 15).await.expect("search prenom");
    assert_eq!(hits.len(), 1, "prenom PAUL : {hits:?}");
    assert_eq!(hits[0].ext_id, "42");

    // Filtre kind.
    let hits = search(pool, "dupont", Some("salarie"), 15)
        .await
        .expect("search kind");
    assert_eq!(hits.len(), 1, "DUPONT salariée seule : {hits:?}");
    assert_eq!(hits[0].ext_id, "7");

    // q tout-chiffres → ext_id exact EN PLUS de l'ILIKE : '201' ne matche
    // aucun nom/prenom (DUPONT/Eve/Marie/Paul) → seule la branche ext_id
    // peut ramener la ligne (client 201).
    let hits = search(pool, "201", None, 15).await.expect("search ext_id");
    assert_eq!(hits.len(), 1, "ext_id exact : {hits:?}");
    assert_eq!(hits[0].ext_id, "201");

    // q tout-chiffres sans correspondance ext_id ni ILIKE → vide.
    let hits = search(pool, "20", None, 15).await.expect("search chiffres");
    assert_eq!(hits.len(), 0, "'20' ne matche rien : {hits:?}");

    // LIMIT appliqué.
    let hits = search(pool, "o", None, 1).await.expect("search limit");
    assert_eq!(hits.len(), 1, "LIMIT 1 : {hits:?}");

    db.teardown().await;
}
