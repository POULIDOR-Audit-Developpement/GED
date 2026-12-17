// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Settings app GED (`GedSettings`, Task 7b) — extras config migrés côté
//! app depuis l'ex-injection dans la crate vendue (commits 9753e90 /
//! dbec50d, retirés par la re-vendor parité 0.7.0).
//!
//! Contrat épinglé ici = sémantiques EXACTES de l'ex-injection, répliquées
//! à l'identique : `get_or` (valeur brute, chaîne vide ≠ défaut pour les
//! String), `get_or_parse` (trim + parse, vide/non-parsable → défaut),
//! bool `!= "0"` (tout sauf `"0"` = activé). Sources : `.env` best-effort
//! puis env process (`from_env`), ou map injectable (`from_map` — tests).

use std::collections::BTreeMap;

use ged_am::settings::GedSettings;

fn map(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Un seul `#[test]` : la env process est globale au binaire de test, la
/// séquence set/parse/remove doit rester séquentielle (pas de courses entre
/// threads de test).
#[test]
fn ged_upload_limits_from_env_and_defaults() {
    // 1. Env posée → valeurs lues telles quelles (get_or_parse).
    std::env::set_var("GED_MAX_FILE_SIZE_BYTES", "1024");
    std::env::set_var("GED_MAX_FILES_PER_UPLOAD", "3");
    let ged = GedSettings::from_env();
    assert_eq!(ged.ged_max_file_size_bytes, 1024, "taille max lue de l'env");
    assert_eq!(
        ged.ged_max_files_per_upload, 3,
        "nb fichiers max lu de l'env"
    );

    // 2. Env retirée → défauts socle GED (50 Mo / 10 fichiers).
    std::env::remove_var("GED_MAX_FILE_SIZE_BYTES");
    std::env::remove_var("GED_MAX_FILES_PER_UPLOAD");
    let ged = GedSettings::from_env();
    assert_eq!(
        ged.ged_max_file_size_bytes, 52_428_800,
        "défaut 50 Mo (spec §5)"
    );
    assert_eq!(
        ged.ged_max_files_per_upload, 1000,
        "défaut 1000 fichiers (dépôt en masse)"
    );
}

/// GED v2 (plan 2026-11-22, Task 1) : extras worker/OCR/rétention + Meili
/// lus via `GedSettings::from_env` — même pattern que les limites upload
/// (env posée → valeur lue, env retirée → défaut). Vars disjointes de
/// celles du test limites upload → aucune course entre threads de test ;
/// toutes les assertions d'une phase restent séquentielles dans ce `#[test]`.
#[test]
fn ged_v2_worker_meili_config_from_env_and_defaults() {
    // 1. Env posée → valeurs lues telles quelles (get_or_parse / get_or).
    std::env::set_var("GED_WORKER_POLL_MS", "500");
    std::env::set_var("GED_WORKER_ENABLED", "0");
    let ged = GedSettings::from_env();
    assert_eq!(ged.ged_worker_poll_ms, 500, "poll worker lu de l'env");
    assert!(
        !ged.ged_worker_enabled,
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
    let ged = GedSettings::from_env();
    assert!(
        ged.ged_worker_enabled,
        "défaut worker activé (absent d'env ≠ \"0\")"
    );
    assert_eq!(ged.ged_worker_poll_ms, 2000, "défaut poll 2000 ms");
    assert_eq!(ged.ged_ocr_lang, "fra", "défaut OCR français");
    assert_eq!(ged.ged_ocr_dpi, 300, "défaut DPI OCR 300");
    assert_eq!(ged.ged_text_max_bytes, 2_000_000, "défaut texte 2 Mo");
    assert_eq!(ged.ged_metadata_max_bytes, 8192, "défaut metadata 8 Ko");
    assert_eq!(
        ged.ged_retention_warning_days, 30,
        "défaut alerte rétention 30 j"
    );
    assert_eq!(
        ged.meili_url, "http://meilisearch:7700",
        "défaut Meili réseau interne compose"
    );
    assert_eq!(
        ged.meili_master_key, "",
        "défaut clé vide (Meili absent au boot → repli SQL dégradé)"
    );
    assert_eq!(ged.meili_index, "documents", "défaut index documents");
    assert_eq!(ged.meili_timeout_ms, 2000, "défaut timeout Meili 2000 ms");
}

/// Sémantiques fines de l'ex-injection, épinglées via `from_map`
/// (déterministe, aucune env) — Task 7b : le portage app-side doit être
/// OCTET-FOR-OCTET sémantique avec l'ancien `Config` étendu.
#[test]
fn ged_settings_from_map_pins_injection_semantics() {
    // Bool `!= "0"` : SEUL "0" désactive — "1", "true", "yes" activent
    // (miroir `get_or(&lookup, "GED_WORKER_ENABLED", "1") != "0"`).
    let ged = GedSettings::from_map(&map(&[("GED_WORKER_ENABLED", "0")]));
    assert!(!ged.ged_worker_enabled, "seul \"0\" désactive");
    let ged = GedSettings::from_map(&map(&[("GED_WORKER_ENABLED", "1")]));
    assert!(ged.ged_worker_enabled, "\"1\" active");
    let ged = GedSettings::from_map(&map(&[("GED_WORKER_ENABLED", "true")]));
    assert!(ged.ged_worker_enabled, "toute valeur ≠ \"0\" active");

    // get_or_parse : trim avant parse ; non-parsable → défaut (pas d'erreur).
    let ged = GedSettings::from_map(&map(&[("GED_OCR_DPI", " 300 ")]));
    assert_eq!(ged.ged_ocr_dpi, 300, "valeur trimmée avant parse");
    let ged = GedSettings::from_map(&map(&[("GED_OCR_DPI", "abc")]));
    assert_eq!(ged.ged_ocr_dpi, 300, "non-parsable → défaut");
    let ged = GedSettings::from_map(&map(&[("GED_MAX_FILE_SIZE_BYTES", "")]));
    assert_eq!(
        ged.ged_max_file_size_bytes, 52_428_800,
        "vide → parse échoue → défaut (get_or_parse)"
    );

    // get_or (String) : la valeur BRUTE gagne — chaîne vide ≠ défaut
    // (miroir `lookup(key).unwrap_or(default)` : unwrap_or ne filtre pas
    // les vides ; seul l'ABSENT de la map tombe sur le défaut).
    let ged = GedSettings::from_map(&map(&[("GED_OCR_LANG", "")]));
    assert_eq!(
        ged.ged_ocr_lang, "",
        "String vide posée → vide (sémantique ex-injection, assumée)"
    );
    let ged = GedSettings::from_map(&map(&[("GED_OCR_LANG", "eng")]));
    assert_eq!(ged.ged_ocr_lang, "eng", "String posée → valeur brute");

    // Absent partout → défauts purs (équivalent `defaults()`).
    assert_eq!(
        GedSettings::from_map(&map(&[])).ged_worker_poll_ms,
        GedSettings::defaults().ged_worker_poll_ms,
        "from_map vide = defaults()"
    );
}
