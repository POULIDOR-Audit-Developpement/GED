// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests des migrations du plan 2026-11-22-ged-identities-ged-am :
//! - `003_external_identities.sql` (Task 1, additive) : 5 colonnes `ext_*`
//!   sur `documents` (rattachement aux identités, CHECK
//!   `documents_ext_complete` tout-ou-rien + `documents_ext_kind_check`
//!   kind ∈ client|salarie), index partiel `idx_documents_ext` —
//!   ASSERTÉS À L'ÉTAT FINAL après TOUTES les migrations (ruling
//!   2026-12-02 : la table cache `person_cache` n'existe plus depuis la
//!   017 `persons_local`, cf. test_persons_local pour l'état 017 complet).
//! - `004_drop_persons.sql` (Task 8, destructive — filet AVANT drop, specs
//!   section 7) : les noms des fiches liées sont copiés en
//!   `documents.metadata->'legacy_person'` (garde : clé déjà présente =
//!   intacts), `person_id` NULLée puis la colonne et la table `persons`
//!   disparaissent. Ré-application-safe (statements `IF EXISTS`).
//!
//! Skip gracieux sans `DATABASE_URL` (parité harness common).

mod common;

use std::path::PathBuf;

use common::{apply_app_migrations, fresh_pool, setup_test_db, teardown_db};
use hub_client::database::apply_migrations;
use serde_json::Value;

#[tokio::test]
async fn migration_003_ext_columns_state_final() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let pool = fresh_pool(&db.url).await;
    apply_app_migrations(&pool).await;

    // documents : 5 colonnes ext présentes (état FINAL après toutes les
    // migrations — ruling 2026-12-02).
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

    // État FINAL : la table cache `person_cache` n'existe plus (drop 017),
    // la table `persons` locale est restaurée.
    let cache: (Option<String>,) = sqlx::query_as("SELECT to_regclass('person_cache')::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        cache.0.is_none(),
        "person_cache supprimée par la 017 : {cache:?}"
    );
    let persons: (Option<String>,) = sqlx::query_as("SELECT to_regclass('persons')::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        persons.0.is_some(),
        "persons restaurée par la 017 : {persons:?}"
    );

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
    assert!(
        partial.is_err(),
        "CHECK documents_ext_complete non déclenché"
    );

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
    assert!(
        bad_kind.is_err(),
        "CHECK documents_ext_kind_check non déclenché"
    );

    teardown_db(&db.name).await;
}

// ---------------------------------------------------------------------------
// Migration destructive 004 — filet `legacy_person` AVANT drop (Task 8)
// ---------------------------------------------------------------------------

/// La harness `apply_app_migrations` applique TOUT le dossier migrations —
/// or la 004 ne doit être éprouvée que sur une base exactement au niveau
/// 001-003. Technique du tempdir (brief Task 8) : COPIES des fichiers dans
/// des dossiers cousus main, puis `apply_migrations` sur chaque dossier.
#[tokio::test]
async fn migration_004_preserves_legacy_names_then_drops() {
    let Some(db) = setup_test_db().await else {
        return;
    };
    let pool = fresh_pool(&db.url).await;

    // 1. Base au niveau 001-003 (copies dans un tempdir).
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let dir_001_003 = tempfile::tempdir().expect("tempdir 001-003");
    for name in [
        "001_create_ged_tables.sql",
        "002_ged_v2.sql",
        "003_external_identities.sql",
    ] {
        std::fs::copy(src.join(name), dir_001_003.path().join(name))
            .expect("copie migration 001-003");
    }
    apply_migrations(&pool, vec![dir_001_003.path().to_path_buf()])
        .await
        .expect("migrations 001-003");

    // 2. Seed : une fiche + 3 documents —
    //    d1 lié, metadata NULL → legacy_person À PEUPLER (ruling : metadata
    //    NULL reçoit le filet) ;
    //    d2 lié, metadata AYANT déjà legacy_person → garde = INCHANGÉ ;
    //    d3 général non lié → metadata reste NULL, person_id déjà NULL.
    sqlx::query(
        "INSERT INTO persons (id, kind, nom, prenom) VALUES ('p1', 'client', 'DUPONT', 'Éve')",
    )
    .execute(&pool)
    .await
    .expect("seed persons");
    let type_id: (String,) = sqlx::query_as("SELECT id FROM document_types LIMIT 1")
        .fetch_one(&pool)
        .await
        .expect("type seedé");
    for (doc_id, metadata) in [
        ("d1", None),
        ("d2", Some("{\"legacy_person\": {\"nom\": \"ANCIEN\"}}")),
        ("d3", None),
    ] {
        sqlx::query(
            "INSERT INTO documents (id, person_id, type_id, titre, filename, stored_path, \
             size_bytes, sha256, uploaded_by, metadata) \
             VALUES ($1, $2, $3, 't', 'f.pdf', $5, 1, '00', 'tester', $4::jsonb)",
        )
        .bind(doc_id)
        .bind(if doc_id == "d3" { None } else { Some("p1") })
        .bind(&type_id.0)
        .bind(metadata)
        .bind(format!("bulk/{doc_id}.pdf"))
        .execute(&pool)
        .await
        .expect("seed document");
    }

    // 3. Migration 004 SEULE (2ᵉ tempdir).
    let dir_004 = tempfile::tempdir().expect("tempdir 004");
    std::fs::copy(
        src.join("004_drop_persons.sql"),
        dir_004.path().join("004_drop_persons.sql"),
    )
    .expect("copie migration 004");
    apply_migrations(&pool, vec![dir_004.path().to_path_buf()])
        .await
        .expect("migration 004");

    // 4. persons absente, person_id absente.
    let tables: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM information_schema.tables \
         WHERE table_schema = current_schema() AND table_name = 'persons'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(tables.0, 0, "table persons doit être supprimée");
    let cols: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = 'documents' \
         AND column_name = 'person_id'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cols.0, 0, "colonne documents.person_id doit être supprimée");

    // 5. Filet legacy_person : d1 peuplé (metadata NULL → objet complet),
    //    d2 INTACT (garde : clé déjà présente), d3 NULL.
    let d1: (Option<Value>,) =
        sqlx::query_as("SELECT metadata->'legacy_person' FROM documents WHERE id = 'd1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        d1.0,
        Some(serde_json::json!({"nom": "DUPONT", "prenom": "Éve", "kind": "client"})),
        "filet legacy_person sur metadata NULL : {d1:?}"
    );
    let d2: (Option<Value>,) =
        sqlx::query_as("SELECT metadata->'legacy_person' FROM documents WHERE id = 'd2'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        d2.0,
        Some(serde_json::json!({"nom": "ANCIEN"})),
        "garde : legacy_person pré-existant intact : {d2:?}"
    );
    let d3: (Option<Value>,) = sqlx::query_as("SELECT metadata FROM documents WHERE id = 'd3'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(d3.0, None, "document général : metadata reste NULL");

    // 6. Ré-application de la 004 : idempotente (déjà enregistrée dans
    //    schema_migrations → 0 nouvelle migration, aucune erreur).
    let re_applied = apply_migrations(&pool, vec![dir_004.path().to_path_buf()])
        .await
        .expect("re-run 004 idempotent");
    assert_eq!(re_applied, 0, "004 déjà appliquée : rien à re-jouer");

    teardown_db(&db.name).await;
}
