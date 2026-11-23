// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Test de la migration additive `003_external_identities.sql` (Task 1,
//! plan 2026-11-22-ged-identities-ged-am) :
//! - 5 colonnes `ext_*` sur `documents` (rattachement aux identités
//!   externes Philia, sans casser le rattachement interne `person_id`) ;
//! - CHECK `documents_ext_complete` (référence ext tout-ou-rien) et
//!   `documents_ext_kind_check` (kind ∈ client|salarie) ;
//! - index partiel `idx_documents_ext` ;
//! - table cache `person_cache` (PK (ext_source, ext_kind, ext_id)).
//!
//! Skip gracieux sans `DATABASE_URL` (parité harness common).

mod common;

use common::{apply_app_migrations, fresh_pool, setup_test_db, teardown_db};

#[tokio::test]
async fn migration_003_adds_ext_columns_and_person_cache() {
    let Some(db) = setup_test_db().await else { return };
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;

    // documents : 5 colonnes ext présentes.
    for col in ["ext_source", "ext_kind", "ext_id", "ext_nom", "ext_prenom"] {
        let n: (i64,) = sqlx::query_as(&format!(
            "SELECT COUNT(*) FROM information_schema.columns \
             WHERE table_name='documents' AND column_name='{col}'"
        ))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(n.0, 1, "colonne {col} manquante");
    }

    // Index partiel présent.
    let n: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM pg_indexes \
         WHERE schemaname = current_schema() AND indexname='idx_documents_ext'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(n.0, 1, "index idx_documents_ext manquant");

    // person_cache : PK = (ext_source, ext_kind, ext_id) → doublon rejeté.
    sqlx::query("INSERT INTO person_cache (ext_kind, ext_id, nom) VALUES ('client','42','DUPONT')")
        .execute(&pool)
        .await
        .unwrap();
    let dup =
        sqlx::query("INSERT INTO person_cache (ext_kind, ext_id, nom) VALUES ('client','42','DUPONT')")
            .execute(&pool)
            .await;
    assert!(dup.is_err(), "PK person_cache non respectée");

    // CHECK documents_ext_complete : référence partielle rejetée (ext_kind
    // sans le trio source/id/nom). Les colonnes NOT NULL structurelles du
    // schéma 001 sont fournies — l'échec attendu vient du CHECK, pas d'une
    // violation NOT NULL.
    let partial = sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, \
         size_bytes, sha256, uploaded_by, ext_kind) \
         VALUES ('d1',(SELECT id FROM document_types LIMIT 1),'t','f','/tmp/f',1,'00','tester','client')",
    )
    .execute(&pool)
    .await;
    assert!(partial.is_err(), "CHECK documents_ext_complete non déclenché");

    // Référence ext complète acceptée (garde-fou contre un CHECK trop strict).
    sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, \
         size_bytes, sha256, uploaded_by, ext_source, ext_kind, ext_id, ext_nom) \
         VALUES ('d2',(SELECT id FROM document_types LIMIT 1),'t','f','/tmp/f2',1,'00','tester',\
         'philia','client','42','DUPONT')",
    )
    .execute(&pool)
    .await
    .expect("référence ext complète acceptée");

    // CHECK documents_ext_kind_check : kind hors enum rejeté (référence
    // complète sinon valide).
    let bad_kind = sqlx::query(
        "INSERT INTO documents (id, type_id, titre, filename, stored_path, \
         size_bytes, sha256, uploaded_by, ext_source, ext_kind, ext_id, ext_nom) \
         VALUES ('d3',(SELECT id FROM document_types LIMIT 1),'t','f','/tmp/f3',1,'00','tester',\
         'philia','inconnu','42','DUPONT')",
    )
    .execute(&pool)
    .await;
    assert!(bad_kind.is_err(), "CHECK documents_ext_kind_check non déclenché");

    teardown_db(&db.name).await;
}
