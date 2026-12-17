// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests du module [`ged_am::storage`] (Task 4 plan v1, Task 2 plan v2
//! 2026-11-22) — confinement des chemins serveur (spec §8), nommage UUID
//! pur partitionné `{YYYY}/{MM}/` (spec v2 §4), écriture/suppression, sha256.
//!
//! Tests PURS : aucun DB, aucun réseau — `tempfile` seule dépendance
//! d'environnement. Piné (Review Focus 1) : un id hostile ne sort JAMAIS de
//! la base (`UPLOADS_DIR`), jamais de `..` ni de séparateur dans un
//! composant, extension neutralisée par [`safe_extension`] — un id invalide
//! → [`StorageError::PathEscape`].

use std::path::Path;

use ged_am::storage::{
    build_stored_path, delete_document, safe_extension, sanitize_filename, sha256_hex,
    write_document, StorageError,
};

/// Date de dépôt des tests (arbo `{YYYY}/{MM}/` — zéro-pad via chrono).
fn deposit_date() -> chrono::NaiveDate {
    chrono::NaiveDate::from_ymd_opt(2026, 11, 15).expect("date fixe de test")
}

// ---------------------------------------------------------------------------
// sanitize_filename — nettoyage des noms fournis par l'utilisateur
// (fallback Content-Disposition du download — plus utilisé dans le chemin)
// ---------------------------------------------------------------------------

#[test]
fn sanitize_strips_separators_and_traversal() {
    let s = sanitize_filename("../../etc/passwd");
    assert!(!s.contains('/'), "jamais de séparateur : {s:?}");
    assert!(!s.contains(".."), "jamais de remontée : {s:?}");
    assert!(!s.is_empty(), "jamais vide : {s:?}");

    let backslash = sanitize_filename("..\\..\\win.ini");
    assert!(
        !backslash.contains('\\'),
        "backslash remplacé : {backslash:?}"
    );
    assert!(
        !backslash.contains(".."),
        "jamais de remontée : {backslash:?}"
    );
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
    assert_eq!(
        sanitize_filename("   "),
        "document",
        "espaces seuls → fallback"
    );
    let dots = sanitize_filename("..");
    assert!(!dots.contains(".."), "jamais de remontée : {dots:?}");
    let slashes = sanitize_filename("///");
    assert!(
        !slashes.contains('/'),
        "séparateurs remplacés : {slashes:?}"
    );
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
// safe_extension — extension sûre du nommage UUID pur (spec v2 §4)
// ---------------------------------------------------------------------------

#[test]
fn safe_extension_lowercase_filtered_and_fallback() {
    // Piné plan Task 2 : cas nominal, dotfile, double extension.
    assert_eq!(
        safe_extension("Contrat Dupont (2026).PDF"),
        "pdf",
        "minuscule, ponctuation ignorée (partie après le dernier point)"
    );
    assert_eq!(safe_extension(".hidden"), "bin", "dotfile → fallback bin");
    assert_eq!(
        safe_extension("arch.tar.gz"),
        "gz",
        "dernier point uniquement"
    );

    // Sans point / point final / extension non alnum → fallback "bin".
    assert_eq!(safe_extension("sans_extension"), "bin", "aucun point → bin");
    assert_eq!(safe_extension("trailing."), "bin", "extension vide → bin");
    assert_eq!(safe_extension(""), "bin", "vide → bin");

    // Filtrage : seuls [a-z0-9] survivent (après minuscule).
    assert_eq!(
        safe_extension("photo.JP#G"),
        "jpg",
        "caractères hostiles filtrés"
    );
    assert_eq!(
        safe_extension("rapport.final..PDF"),
        "pdf",
        "dernier point gagne"
    );

    // Trop longue (> 8 caractères utiles) → fallback "bin".
    assert_eq!(
        safe_extension("archive.longextension"),
        "bin",
        "> 8 caractères → bin"
    );
    assert_eq!(
        safe_extension("doc.a1b2c3d4"),
        "a1b2c3d4",
        "8 caractères exactement"
    );
}

// ---------------------------------------------------------------------------
// build_stored_path — arborescence UUID pure
// {kind}/{ext_id}/{type_code}/{YYYY}/{MM}/{doc_id}.{ext}
// ---------------------------------------------------------------------------

#[test]
fn build_stored_path_rejects_traversal_in_ids() {
    let base = std::env::temp_dir().join("ged-storage-test-ids");
    let d = deposit_date();
    // ext_id hostile : JAMAIS concaténé — erreur de confinement.
    let err = build_stored_path(&base, "client", "../../x", "contrat", "doc-1", "pdf", d)
        .expect_err("traversée refusée");
    assert!(matches!(err, StorageError::PathEscape), "reçu : {err:?}");

    for hostile in [("../x", "ext_id"), ("a/b", "ext_id")] {
        let (value, _) = hostile;
        let err = build_stored_path(&base, "client", value, "contrat", "doc-1", "pdf", d)
            .expect_err("composant invalide refusé");
        assert!(matches!(err, StorageError::PathEscape), "{value} : {err:?}");
    }

    let err = build_stored_path(&base, "client", "p1", "../types", "doc-1", "pdf", d)
        .expect_err("type_code hostile refusé");
    assert!(matches!(err, StorageError::PathEscape), "reçu : {err:?}");

    let err = build_stored_path(&base, "client", "p1", "contrat", "../../doc", "pdf", d)
        .expect_err("doc_id hostile refusé");
    assert!(matches!(err, StorageError::PathEscape), "reçu : {err:?}");

    let err = build_stored_path(&base, "client", "", "contrat", "doc-1", "pdf", d)
        .expect_err("id vide refusé");
    assert!(matches!(err, StorageError::PathEscape), "reçu : {err:?}");

    // Extension hostile (l'appelant contractuel est safe_extension, mais le
    // module reste défensif : tout séparateur/point est une évasion).
    let err = build_stored_path(&base, "client", "p1", "contrat", "doc-1", "../evil", d)
        .expect_err("ext hostile refusée");
    assert!(matches!(err, StorageError::PathEscape), "reçu : {err:?}");
}

#[test]
fn build_stored_path_rejects_unknown_kind() {
    let base = std::env::temp_dir().join("ged-storage-test-kind");
    let err = build_stored_path(
        &base,
        "autre",
        "p1",
        "contrat",
        "doc-1",
        "pdf",
        deposit_date(),
    )
    .expect_err("kind hors {client,salarie,general} refusé");
    assert!(
        matches!(err, StorageError::InvalidFilename),
        "kind invalide → InvalidFilename : {err:?}"
    );
}

/// Piné plan Task 2 : arborescence EXACTE du nommage UUID pur, partition
/// année/mois zéro-paddée — `base/general/none/contrat/2026/11/d9.pdf`.
#[test]
fn build_stored_path_shape_uuid_pure() {
    let base = std::env::temp_dir().join("ged-storage-test-shape");
    let path = build_stored_path(
        &base,
        "general",
        "none",
        "contrat",
        "d9",
        "pdf",
        chrono::NaiveDate::from_ymd_opt(2026, 11, 15).expect("date"),
    )
    .expect("chemin valide");
    assert_eq!(
        path,
        base.join("general")
            .join("none")
            .join("contrat")
            .join("2026")
            .join("11")
            .join("d9.pdf"),
        "arbo kind/ext_id/type_code/YYYY/MM/doc_id.ext : {path:?}"
    );

    // Zéro-pad : janvier → "2026/01" (MM sur 2 chiffres).
    let path = build_stored_path(
        &base,
        "client",
        "p-1",
        "contrat",
        "d-1",
        "pdf",
        chrono::NaiveDate::from_ymd_opt(2026, 1, 9).expect("date"),
    )
    .expect("chemin valide");
    assert_eq!(
        path,
        base.join("client")
            .join("p-1")
            .join("contrat")
            .join("2026")
            .join("01")
            .join("d-1.pdf"),
        "MM zéro-paddé : {path:?}"
    );

    // Toujours sous la base, chemin relatif propre (jamais de `..`).
    let relative = path.strip_prefix(&base).expect("toujours sous la base");
    let relative = relative.to_string_lossy();
    assert!(
        !relative.contains(".."),
        "jamais de remontée : {relative:?}"
    );
    assert!(
        relative.starts_with("client/p-1/contrat/2026/01/"),
        "arborescence serveur respectée : {relative:?}"
    );
    assert!(
        Path::new(&*relative).is_relative(),
        "chemin relatif à la base"
    );
}

// ---------------------------------------------------------------------------
// write / read / delete — roundtrip sur tempdir (parents créés jusqu'à MM/)
// ---------------------------------------------------------------------------

#[test]
fn write_read_delete_roundtrip_creates_parent_dirs() {
    let base = tempfile::tempdir().expect("tempdir");
    let full = build_stored_path(
        base.path(),
        "client",
        "p1",
        "contrat",
        "d1",
        "pdf",
        deposit_date(),
    )
    .expect("chemin valide");
    assert!(!full.exists(), "rien d'écrit avant write_document");

    // Les répertoires parents (jusqu'à {YYYY}/{MM}/) n'existent pas :
    // write_document les crée.
    write_document(&full, b"contenu ged").expect("écriture");
    let read = std::fs::read(&full).expect("relecture");
    assert_eq!(read, b"contenu ged", "octets identiques au roundtrip");

    delete_document(&full).expect("suppression");
    assert!(!full.exists(), "fichier supprimé");
}

#[test]
fn delete_absent_file_is_ok() {
    let base = tempfile::tempdir().expect("tempdir");
    let full = base
        .path()
        .join("client")
        .join("p9")
        .join("contrat")
        .join("2026")
        .join("11")
        .join("absent.pdf");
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
