// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Config extras GED (Task 2) — limites upload lues via `Config::from_env`.
//!
//! Miroir du pattern `ITEMS_MAX_NAME_LENGTH` (extra settings app) :
//! `GED_MAX_FILE_SIZE_BYTES` (u64, défaut 52428800 = 50 Mo) et
//! `GED_MAX_FILES_PER_UPLOAD` (usize, défaut 10), résolus par `get_or_parse`.
//! Test unitaire pur : ni DB ni harness JWKS (Task 5 les introduira).

use hub_client::config::Config;

/// Un seul `#[test]` : la env process est globale au binaire de test, la
/// séquence set/parse/remove doit rester séquentielle (pas de courses entre
/// threads de test).
#[test]
fn ged_upload_limits_from_env_and_defaults() {
    // 1. Env posée → valeurs lues telles quelles (get_or_parse).
    std::env::set_var("GED_MAX_FILE_SIZE_BYTES", "1024");
    std::env::set_var("GED_MAX_FILES_PER_UPLOAD", "3");
    let cfg = Config::from_env();
    assert_eq!(cfg.ged_max_file_size_bytes, 1024, "taille max lue de l'env");
    assert_eq!(cfg.ged_max_files_per_upload, 3, "nb fichiers max lu de l'env");

    // 2. Env retirée → défauts socle GED (50 Mo / 10 fichiers).
    std::env::remove_var("GED_MAX_FILE_SIZE_BYTES");
    std::env::remove_var("GED_MAX_FILES_PER_UPLOAD");
    let cfg = Config::from_env();
    assert_eq!(
        cfg.ged_max_file_size_bytes, 52_428_800,
        "défaut 50 Mo (spec §5)"
    );
    assert_eq!(cfg.ged_max_files_per_upload, 10, "défaut 10 fichiers");
}
