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

/// GED v2 (plan 2026-11-22, Task 1) : extras worker/OCR/rétention + Meili
/// lus via `Config::from_env` — même pattern que les limites upload (env
/// posée → valeur lue, env retirée → défaut). Vars disjointes de celles du
/// test limites upload → aucune course entre threads de test ; toutes les
/// assertions d'une phase restent séquentielles dans ce `#[test]`.
#[test]
fn ged_v2_worker_meili_config_from_env_and_defaults() {
    // 1. Env posée → valeurs lues telles quelles (get_or_parse / get_or).
    std::env::set_var("GED_WORKER_POLL_MS", "500");
    std::env::set_var("GED_WORKER_ENABLED", "0");
    let cfg = Config::from_env();
    assert_eq!(cfg.ged_worker_poll_ms, 500, "poll worker lu de l'env");
    assert!(
        !cfg.ged_worker_enabled,
        "worker désactivé par GED_WORKER_ENABLED=0"
    );

    // 2. Env retirée → défauts GED v2 (worker actif, Meili interne compose).
    std::env::remove_var("GED_WORKER_POLL_MS");
    std::env::remove_var("GED_WORKER_ENABLED");
    std::env::remove_var("GED_OCR_LANG");
    std::env::remove_var("GED_OCR_DPI");
    std::env::remove_var("GED_TEXT_MAX_BYTES");
    std::env::remove_var("GED_METADATA_MAX_BYTES");
    std::env::remove_var("GED_RETENTION_WARNING_DAYS");
    std::env::remove_var("MEILI_URL");
    std::env::remove_var("MEILI_MASTER_KEY");
    std::env::remove_var("MEILI_INDEX");
    std::env::remove_var("MEILI_TIMEOUT_MS");
    let cfg = Config::from_env();
    assert!(
        cfg.ged_worker_enabled,
        "défaut worker activé (absent d'env ≠ \"0\")"
    );
    assert_eq!(cfg.ged_worker_poll_ms, 2000, "défaut poll 2000 ms");
    assert_eq!(cfg.ged_ocr_lang, "fra", "défaut OCR français");
    assert_eq!(cfg.ged_ocr_dpi, 300, "défaut DPI OCR 300");
    assert_eq!(cfg.ged_text_max_bytes, 2_000_000, "défaut texte 2 Mo");
    assert_eq!(cfg.ged_metadata_max_bytes, 8192, "défaut metadata 8 Ko");
    assert_eq!(
        cfg.ged_retention_warning_days, 30,
        "défaut alerte rétention 30 j"
    );
    assert_eq!(
        cfg.meili_url, "http://meilisearch:7700",
        "défaut Meili réseau interne compose"
    );
    assert_eq!(
        cfg.meili_master_key, "",
        "défaut clé vide (Meili absent au boot → repli SQL dégradé)"
    );
    assert_eq!(cfg.meili_index, "documents", "défaut index documents");
    assert_eq!(cfg.meili_timeout_ms, 2000, "défaut timeout Meili 2000 ms");
}
