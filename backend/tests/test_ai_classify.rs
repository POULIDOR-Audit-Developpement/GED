// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests classification IA v1 (design 2026-11-29-ged-ia-classification) —
//! settings `GED_AI_*`, client `classify_document` (wiremock), hook worker
//! première extraction, API `aiSuggested`. IA mockée PAR test (jamais
//! d'Ollama en test) ; PostgreSQL réel jetable, skip gracieux sans
//! `HUB_TEST_DATABASE_URL`.

mod common;

use ged_am::settings::GedSettings;

/// Task 1 — défauts `GED_AI_*` : OFF par défaut (seul `"1"` active), URL/
/// modèle/timeout/extrait conformes au design ; `GED_AI_ENABLED=1` active.
#[test]
fn settings_defaults_ai_off() {
    let d = GedSettings::defaults();
    assert!(!d.ged_ai_enabled);
    assert_eq!(d.ged_ai_url, "http://ai:11434");
    assert_eq!(d.ged_ai_model, "qwen2.5:3b-instruct");
    assert_eq!(d.ged_ai_timeout_ms, 10_000);
    assert_eq!(d.ged_ai_max_text_bytes, 4_000);
    let on = GedSettings::from_map(&common::map(&[("GED_AI_ENABLED", "1")]));
    assert!(on.ged_ai_enabled);
}
