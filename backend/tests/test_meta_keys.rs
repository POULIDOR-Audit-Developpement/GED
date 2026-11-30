// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests migration `010_ai_meta_keys` (design 2026-11-30-ged-meta-panel-
//! indexation, Task 1) — backfill du suivi d'origine IA par champ :
//! - documents `ai_meta_suggested = true` : `"titre"` UNIQUEMENT si
//!   `titre <> filename` (la garde IA `AND titre = filename` prouve qu'elle
//!   n'a jamais écrit un titre égal au filename — revue builder Q3),
//!   `"date_debut"`/`"date_fin"` si non NULL, toutes les clés de
//!   `metadata` (sous le flag, le JSON n'a pu être écrit que par l'IA) ;
//! - documents sans flag → `'[]'`.
//!
//! Miroir `test_migration_identities.rs` (migration 004) : base au niveau
//! 001-009 dans un tempdir, fixtures ANTÉRIEURES à la migration, puis
//! application de 010 seule depuis le dossier réel. Skip gracieux sans
//! `DATABASE_URL` (parité harness common).

mod common;

use std::path::PathBuf;

use common::{fresh_pool, setup_test_db, teardown_db, TestDb};
use hub_client::database::apply_migrations;
use serde_json::Value;
use sqlx::PgPool;

/// Pool au niveau 001-009 (copies dans un tempdir — 010 exclue du
/// préfixe `00`), prêt pour des fixtures antérieures à la migration.
async fn pool_at_009(db: &TestDb) -> PgPool {
    let pool = fresh_pool(&db.url).await;
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let dir = tempfile::tempdir().expect("tempdir 001-009");
    for entry in std::fs::read_dir(&src).expect("lecture migrations") {
        let entry = entry.expect("entrée migrations");
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("00") {
            std::fs::copy(entry.path(), dir.path().join(&name)).expect("copie migration");
        }
    }
    apply_migrations(&pool, vec![dir.path().to_path_buf()])
        .await
        .expect("migrations 001-009");
    pool
}

/// Fixture document minimal (colonnes structurelles 001/002 + champs du
/// backfill). `date_debut` laissée NULL pour borner l'attendu du test 1.
async fn insert_doc(
    pool: &PgPool,
    titre: &str,
    filename: &str,
    ai_meta_suggested: bool,
    date_fin: Option<&str>,
    metadata: Option<&str>,
) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO documents (id, titre, filename, stored_path, mime_type, \
         size_bytes, sha256, uploaded_by, ai_meta_suggested, date_fin, metadata) \
         VALUES ($1, $2, $3, $1 || '.pdf', 'application/pdf', 10, '00', 'tester', \
         $4, $5::date, $6::jsonb)",
    )
    .bind(&id)
    .bind(titre)
    .bind(filename)
    .bind(ai_meta_suggested)
    .bind(date_fin)
    .bind(metadata)
    .execute(pool)
    .await
    .expect("INSERT fixture");
    id
}

/// `ai_meta_keys` du document, en SET de strings (l'ordre du backfill est
/// un détail d'implémentation SQL, pas un contrat).
async fn ai_keys(pool: &PgPool, id: &str) -> std::collections::BTreeSet<String> {
    let (v,): (Value,) = sqlx::query_as("SELECT ai_meta_keys FROM documents WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("lecture ai_meta_keys");
    v.as_array()
        .expect("ai_meta_keys est un tableau")
        .iter()
        .map(|x| x.as_str().expect("clé string").to_string())
        .collect()
}

#[tokio::test]
async fn backfill_marks_ai_fields_with_renamed_titre() {
    let Some(db) = setup_test_db().await else { return };
    let pool = pool_at_009(&db).await;
    let id = insert_doc(
        &pool,
        "Facture EDF juin",
        "scan-001.pdf",
        true,
        Some("2026-06-30"),
        Some(r#"{"fournisseur": "ACME"}"#),
    )
    .await;

    // Migration 010 seule (001-009 déjà appliquées → sqlx ne pose que 010).
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    apply_migrations(&pool, vec![src])
        .await
        .expect("migration 010");

    let keys = ai_keys(&pool, &id).await;
    let expected: std::collections::BTreeSet<String> = ["titre", "date_fin", "fournisseur"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(keys, expected, "backfill : titre renommé + date_fin + clés metadata");

    teardown_db(&db.name).await;
}

#[tokio::test]
async fn backfill_skips_default_titre_and_flagged_off() {
    let Some(db) = setup_test_db().await else { return };
    let pool = pool_at_009(&db).await;
    // Flag IA + titre encore au DÉFAUT filename : l'IA n'a PAS écrit le
    // titre (garde `AND titre = filename`) → pas de marque.
    let default_titre = insert_doc(&pool, "rapport.pdf", "rapport.pdf", true, None, None).await;
    // Flag tombé (modif humaine) : aucune clé marquée, valeurs présentes
    // comprises.
    let flagged_off = insert_doc(
        &pool,
        "Libellé humain",
        "libelle.pdf",
        false,
        Some("2026-02-01"),
        Some(r#"{"reference": "FA-9"}"#),
    )
    .await;

    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    apply_migrations(&pool, vec![src])
        .await
        .expect("migration 010");

    assert!(
        ai_keys(&pool, &default_titre).await.is_empty(),
        "titre = filename : jamais marqué IA"
    );
    assert!(
        ai_keys(&pool, &flagged_off).await.is_empty(),
        "flag IA tombé : backfill vide"
    );

    teardown_db(&db.name).await;
}
