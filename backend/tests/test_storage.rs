// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests du module [`ged_am::storage`] (Task 4, plan 2026-11-20-ged-am) —
//! confinement des chemins serveur (spec §8), écriture/suppression, sha256.
//!
//! Tests PURS : aucun DB, aucun réseau — `tempfile` seule dépendance
//! d'environnement. Piné (Review Focus 1 du plan) : un nom hostile ne sort
//! JAMAIS de la base (`UPLOADS_DIR`), jamais de `..` ni de `/` dans le nom
//! stocké, un id invalide → [`StorageError::PathEscape`].

use std::path::Path;

use ged_am::storage::{
    build_stored_path, delete_document, sanitize_filename, sha256_hex, write_document,
    StorageError,
};

// ---------------------------------------------------------------------------
// sanitize_filename — nettoyage des noms fournis par l'utilisateur
// ---------------------------------------------------------------------------

#[test]
fn sanitize_strips_separators_and_traversal() {
    let s = sanitize_filename("../../etc/passwd");
    assert!(!s.contains('/'), "jamais de séparateur : {s:?}");
    assert!(!s.contains(".."), "jamais de remontée : {s:?}");
    assert!(!s.is_empty(), "jamais vide : {s:?}");

    let backslash = sanitize_filename("..\\..\\win.ini");
    assert!(!backslash.contains('\\'), "backslash remplacé : {backslash:?}");
    assert!(!backslash.contains(".."), "jamais de remontée : {backslash:?}");
}

#[test]
fn sanitize_keeps_readable_name() {
    let s = sanitize_filename("Contrat Dupont (2026).pdf");
    assert!(s.contains("Contrat"), "lisible : {s:?}");
    assert!(s.contains("2026"), "lisible : {s:?}");
    assert!(s.ends_with(".pdf"), "extension conservée : {s:?}");
    assert!(!s.contains(' '), "espaces remplacés : {s:?}");
    assert!(!s.contains('('), "ponctuation remplacée : {s:?}");
    // Accent : remplacé (pas de surprise encodage sur le volume hôte).
    let accent = sanitize_filename("justificatif_élément.pdf");
    assert!(accent.is_ascii(), "ASCII seul après nettoyage : {accent:?}");
}

#[test]
fn sanitize_empty_or_degenerate_becomes_document() {
    assert_eq!(sanitize_filename(""), "document", "vide → fallback");
    assert_eq!(sanitize_filename("   "), "document", "espaces seuls → fallback");
    let dots = sanitize_filename("..");
    assert!(!dots.contains(".."), "jamais de remontée : {dots:?}");
    let slashes = sanitize_filename("///");
    assert!(!slashes.contains('/'), "séparateurs remplacés : {slashes:?}");
    assert!(!slashes.is_empty(), "jamais vide : {slashes:?}");
}

#[test]
fn sanitize_no_double_dot_even_in_normal_names() {
    // Double extension piégée : `..` ne survit jamais (collapse des points).
    let s = sanitize_filename("facture..pdf");
    assert!(!s.contains(".."), "collapse des points consécutifs : {s:?}");
    let s = sanitize_filename("a...b...c.txt");
    assert!(!s.contains(".."), "collapse des points consécutifs : {s:?}");
}

// ---------------------------------------------------------------------------
// build_stored_path — arborescence {kind}/{person_id}/{type_code}/{doc}_{name}
// ---------------------------------------------------------------------------

#[test]
fn build_stored_path_rejects_traversal_in_ids() {
    let base = std::env::temp_dir().join("ged-storage-test-ids");
    // person_id hostile : JAMAIS concaténé — erreur de confinement.
    let err = build_stored_path(&base, "client", "../../x", "contrat", "a.pdf", "doc-1")
        .expect_err("traversée refusée");
    assert!(matches!(err, StorageError::PathEscape), "reçu : {err:?}");

    for hostile in [("../x", "person_id"), ("a/b", "person_id")] {
        let (value, _) = hostile;
        let err = build_stored_path(&base, "client", value, "contrat", "a.pdf", "doc-1")
            .expect_err("composant invalide refusé");
        assert!(matches!(err, StorageError::PathEscape), "{value} : {err:?}");
    }

    let err = build_stored_path(&base, "client", "p1", "../types", "a.pdf", "doc-1")
        .expect_err("type_code hostile refusé");
    assert!(matches!(err, StorageError::PathEscape), "reçu : {err:?}");

    let err = build_stored_path(&base, "client", "p1", "contrat", "a.pdf", "../../doc")
        .expect_err("doc_id hostile refusé");
    assert!(matches!(err, StorageError::PathEscape), "reçu : {err:?}");

    let err = build_stored_path(&base, "client", "", "contrat", "a.pdf", "doc-1")
        .expect_err("id vide refusé");
    assert!(matches!(err, StorageError::PathEscape), "reçu : {err:?}");
}

#[test]
fn build_stored_path_rejects_unknown_kind() {
    let base = std::env::temp_dir().join("ged-storage-test-kind");
    let err = build_stored_path(&base, "autre", "p1", "contrat", "a.pdf", "doc-1")
        .expect_err("kind hors {client,salarie} refusé");
    assert!(
        matches!(err, StorageError::InvalidFilename),
        "kind invalide → InvalidFilename : {err:?}"
    );
}

#[test]
fn build_stored_path_shape_and_hostile_filename() {
    let base = std::env::temp_dir().join("ged-storage-test-shape");
    let path = build_stored_path(&base, "client", "p-1", "contrat", "Contrat final.pdf", "d-1")
        .expect("chemin valide");
    assert_eq!(
        path,
        base.join("client").join("p-1").join("contrat").join("d-1_Contrat_final.pdf"),
        "arborescence kind/person_id/type_code/docid_nom nettoyé : {path:?}"
    );

    // Nom original hostile : confiné sous la base, nom nettoyé.
    let path = build_stored_path(&base, "salarie", "p2", "diplome", "../../evil.pdf", "d2")
        .expect("chemin valide même avec nom hostile");
    let relative = path
        .strip_prefix(&base)
        .expect("toujours sous la base");
    let relative = relative.to_string_lossy();
    assert!(!relative.contains(".."), "jamais de remontée : {relative:?}");
    assert!(
        relative.starts_with("salarie/p2/diplome/"),
        "arborescence serveur respectée : {relative:?}"
    );
    assert!(Path::new(&*relative).is_relative(), "chemin relatif à la base");
}

// ---------------------------------------------------------------------------
// write / read / delete — roundtrip sur tempdir
// ---------------------------------------------------------------------------

#[test]
fn write_read_delete_roundtrip_creates_parent_dirs() {
    let base = tempfile::tempdir().expect("tempdir");
    let full = build_stored_path(base.path(), "client", "p1", "contrat", "doc.pdf", "d1")
        .expect("chemin valide");
    assert!(!full.exists(), "rien d'écrit avant write_document");

    // Les répertoires parents n'existent pas : write_document les crée.
    write_document(&full, b"contenu ged").expect("écriture");
    let read = std::fs::read(&full).expect("relecture");
    assert_eq!(read, b"contenu ged", "octets identiques au roundtrip");

    delete_document(&full).expect("suppression");
    assert!(!full.exists(), "fichier supprimé");
}

#[test]
fn delete_absent_file_is_ok() {
    let base = tempfile::tempdir().expect("tempdir");
    let full = base.path().join("client").join("p9").join("contrat").join("absent.pdf");
    delete_document(&full).expect("absent = OK (idempotent)");
}

// ---------------------------------------------------------------------------
// sha256_hex — vecteurs de test standard
// ---------------------------------------------------------------------------

#[test]
fn sha256_known_vectors() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "vecteur FIPS 180-2 « abc »"
    );
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        "vecteur chaîne vide"
    );
    assert_eq!(sha256_hex(b"abc").len(), 64, "CHAR(64) en base");
}
