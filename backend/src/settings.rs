// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Settings app GED — extras config historiquement injectés DANS la crate
//! vendue `hub-client` (commits 9753e90 / dbec50d), migrés CÔTÉ APP par la
//! Task 7b (re-vendor parité 0.7.0 : la crate est redevenue
//! octet-pour-octet celle du socle, les 13 champs app-spécifiques en ont
//! été retirés).
//!
//! Sémantiques répliquées À L'IDENTIQUE de l'ex-injection (miroir des
//! helpers privés de `hub_client::config`, non exposés par la crate) :
//! - `get_or` : valeur brute de la source, défaut seulement si ABSENTE
//!   (une chaîne vide posée reste vide — `unwrap_or` ne filtre pas) ;
//! - `get_or_parse` : trim + parse, vide/non-parsable → défaut (jamais
//!   d'erreur) ;
//! - bool `ged_worker_enabled` : `get_or(.., "1") != "0"` — SEUL `"0"`
//!   désactive.
//!
//! Sources : `.env` (best-effort, absent = ok) puis variables
//! d'environnement du process (`from_env`, l'env réel a priorité —
//! dotenvy n'écrase pas), ou map injectable pour les tests (`from_map`).
//!
//! Câblage (AppState du socle non étendable, crate intouchée) : la struct
//! est construite UNE fois au boot ([`main`](crate::main) : `from_env`),
//! puis transportée explicitement — `Extension<Arc<GedSettings>>` sur le
//! sous-arbre `ged_router` (handlers), paramètre `&Arc<GedSettings>` des
//! fonctions worker. AUCUN global : les tests mockent Meili PAR test
//! (MEILI_URL distinct par wiremock), un singleton de process casserait
//! cette isolation.

use std::collections::BTreeMap;

/// Settings app ged-am — miroir exact des 13 champs extras ex-`Config`
/// (types, noms d'env, défauts et parsing de l'ex-injection).
#[derive(Debug, Clone, PartialEq)]
pub struct GedSettings {
    /// Taille maximale d'un fichier à l'upload GED, octets — 422 au-delà
    /// (défaut 52428800 = 50 Mo, spec GED §5).
    pub ged_max_file_size_bytes: u64,
    /// Nombre maximal de fichiers par dépôt GED (multipart), 422 au-delà
    /// (défaut 10, spec GED §5).
    pub ged_max_files_per_upload: usize,
    /// GED v2 — worker d'ingestion activé au boot (défaut `"1"` ; seul
    /// `"0"` le désactive, spec v2 §6).
    pub ged_worker_enabled: bool,
    /// Intervalle de polling de la file de jobs du worker, ms (défaut 2000,
    /// spec v2 §6).
    pub ged_worker_poll_ms: u64,
    /// Langue tesseract pour l'OCR des scans (défaut `"fra"`, spec v2 §6).
    pub ged_ocr_lang: String,
    /// Résolution pdftoppm avant OCR des scans (dpi, défaut 300, spec v2 §6).
    pub ged_ocr_dpi: u32,
    /// Taille maximale du texte extrait stocké en base, octets (défaut
    /// 2 000 000 ; au-delà → tronqué + `search_status='skipped'`).
    pub ged_text_max_bytes: usize,
    /// Taille maximale du JSON metadata accepté à l'upload, octets (défaut
    /// 8192 → 422 au-delà, spec v2 §4).
    pub ged_metadata_max_bytes: usize,
    /// Jours avant `retention_until` pour l'alerte d'expiration (défaut 30,
    /// spec v2 §10).
    pub ged_retention_warning_days: i64,
    /// URL du service Meilisearch (réseau interne compose ; défaut
    /// `http://meilisearch:7700`, spec v2 §7).
    pub meili_url: String,
    /// Clé maître Meilisearch (vide au boot sans service → recherche en
    /// repli SQL `degraded:true`, jamais de 500, spec v2 §7).
    pub meili_master_key: String,
    /// Nom de l'index Meilisearch des documents (défaut `"documents"`).
    pub meili_index: String,
    /// Timeout des appels Meilisearch, ms (défaut 2000 — fail-open vers le
    /// repli SQL, spec v2 §7).
    pub meili_timeout_ms: u64,
    /// Intelligence documentaire via le service partagé **doc-ia**
    /// (v0.4, design 2026-11-30-docia-branchement-ged) : activée par
    /// `GED_AI_ENABLED=1` seul (défaut OFF — déploiements sans doc-ia
    /// inchangés, miroir `ged_worker_enabled` inversé).
    pub ged_ai_enabled: bool,
    /// Patience TOTALE de polling d'une analyse doc-ia, ms (défaut
    /// 60000 — valeur prod ; épuisée = document sans suggestion, jamais
    /// d'échec d'ingestion).
    pub ged_ai_timeout_ms: u64,
    /// Rattachement IA aux identités locales — job `identity` (design
    /// 2026-12-02-ged-identites-locales, Task 2) : scan exact du
    /// `text_content` contre les fiches `persons`, auto-rattachement si
    /// match unique. Défaut `"1"` (ACTIF), `get_or(..) != "0"` — indépendant
    /// de `ged_ai_enabled` (la détection locale ne dépend pas de doc-ia,
    /// sinon la feature serait morte dans les environnements sans services
    /// externes que cette release veut réparer).
    pub ged_identity_match: bool,
}

impl GedSettings {
    /// Lecture `.env` (best-effort, absent = ok) puis variables
    /// d'environnement avec défauts app. Parité : `Config::from_env` du
    /// socle (l'env réel a priorité sur le `.env`, dotenvy n'écrase pas).
    pub fn from_env() -> GedSettings {
        // Best-effort : fichier absent ou illisible → env process seul.
        let _ = dotenvy::from_filename(".env");
        GedSettings::from_lookup(|key| std::env::var(key).ok())
    }

    /// Variante injectable (tests) : mêmes règles de lecture, source = map.
    pub fn from_map(map: &BTreeMap<String, String>) -> GedSettings {
        GedSettings::from_lookup(|key| map.get(key).cloned())
    }

    /// Défauts purs (aucune source) — tests n'exerçant pas Meili/settings.
    pub fn defaults() -> GedSettings {
        GedSettings::from_map(&BTreeMap::new())
    }

    fn from_lookup<F>(lookup: F) -> GedSettings
    where
        F: Fn(&str) -> Option<String>,
    {
        GedSettings {
            ged_max_file_size_bytes: get_or_parse(
                &lookup,
                "GED_MAX_FILE_SIZE_BYTES",
                52_428_800,
            ),
            ged_max_files_per_upload: get_or_parse(
                &lookup,
                "GED_MAX_FILES_PER_UPLOAD",
                1000,
            ),
            ged_worker_enabled: get_or(&lookup, "GED_WORKER_ENABLED", "1") != "0",
            ged_worker_poll_ms: get_or_parse(&lookup, "GED_WORKER_POLL_MS", 2000),
            ged_ocr_lang: get_or(&lookup, "GED_OCR_LANG", "fra"),
            ged_ocr_dpi: get_or_parse(&lookup, "GED_OCR_DPI", 300),
            ged_text_max_bytes: get_or_parse(&lookup, "GED_TEXT_MAX_BYTES", 2_000_000),
            ged_metadata_max_bytes: get_or_parse(&lookup, "GED_METADATA_MAX_BYTES", 8192),
            ged_retention_warning_days: get_or_parse(
                &lookup,
                "GED_RETENTION_WARNING_DAYS",
                30,
            ),
            meili_url: get_or(&lookup, "MEILI_URL", "http://meilisearch:7700"),
            meili_master_key: get_or(&lookup, "MEILI_MASTER_KEY", ""),
            meili_index: get_or(&lookup, "MEILI_INDEX", "documents"),
            meili_timeout_ms: get_or_parse(&lookup, "MEILI_TIMEOUT_MS", 2000),
            ged_ai_enabled: get_or(&lookup, "GED_AI_ENABLED", "0") != "0",
            // v2 (design 2026-11-29-ged-corrections-ia-liste) : modèle 7B
            // vision (6 Go, qwen2.5vl:7b — déjà tiré dans le conteneur `ai`)
            // + fenêtre texte élargie (classification + job `meta`).
            ged_ai_timeout_ms: get_or_parse(&lookup, "GED_AI_TIMEOUT_MS", 60_000),
            // Task 2 (design 2026-12-02) : rattachement IA aux identités
            // locales — SEUL "0" désactive (défaut "1", miroir
            // ged_worker_enabled), indépendant de GED_AI_ENABLED.
            ged_identity_match: get_or(&lookup, "GED_IDENTITY_MATCH", "1") != "0",
        }
    }
}

/// String : valeur brute de la source, défaut seulement si ABSENTE.
/// Réplique exacte du helper privé de `hub_client::config` (non exposé) :
/// `lookup(key).unwrap_or_else(|| default.to_string())` — une valeur posée
/// VIDE reste vide (comportement de l'ex-injection, épinglé par test).
fn get_or<F: Fn(&str) -> Option<String>>(lookup: &F, key: &str, default: &str) -> String {
    lookup(key).unwrap_or_else(|| default.to_string())
}

/// Entier : valeur parsée (trim), vide/non-parsable → défaut.
/// Réplique exacte du helper privé de `hub_client::config` (non exposé) —
/// dérogation assumée de l'ex-injection : pas d'erreur de config, défaut.
fn get_or_parse<F, T>(lookup: &F, key: &str, default: T) -> T
where
    F: Fn(&str) -> Option<String>,
    T: std::str::FromStr,
{
    lookup(key)
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    //! Défauts IA v0.4 (design 2026-11-30-docia-branchement-ged, Task 7) :
    //! OFF par défaut, patience de polling alignée sur la prod (60 s).
    //! Knob identity (design 2026-12-02, Task 2) : ACTIF par défaut,
    //! indépendant de GED_AI_ENABLED (miroir du test IA).

    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn ai_defaults_docia() {
        let ged = GedSettings::from_map(&BTreeMap::new());
        assert!(!ged.ged_ai_enabled, "IA OFF par défaut (GED_AI_ENABLED)");
        assert_eq!(ged.ged_ai_timeout_ms, 60_000, "patience polling doc-ia");
        assert!(ged.ged_identity_match, "knob identity ACTIF par défaut");
        let on = GedSettings::from_map(&BTreeMap::from([
            ("GED_AI_ENABLED".to_string(), "1".to_string()),
        ]));
        assert!(on.ged_ai_enabled);
    }

    #[test]
    fn identity_match_knob_independent_of_ai() {
        // Le knob est indépendant de GED_AI_ENABLED : IA OFF + knob absent
        // → détection locale active ; IA ON + knob "0" → job sauté.
        let off_knob = GedSettings::from_map(&BTreeMap::from([
            ("GED_IDENTITY_MATCH".to_string(), "0".to_string()),
        ]));
        assert!(!off_knob.ged_identity_match, "SEUL \"0\" désactive");
        assert!(!off_knob.ged_ai_enabled, "GED_AI_ENABLED intact (défaut 0)");
        let mixed = GedSettings::from_map(&BTreeMap::from([
            ("GED_AI_ENABLED".to_string(), "0".to_string()),
            ("GED_IDENTITY_MATCH".to_string(), "1".to_string()),
        ]));
        assert!(
            !mixed.ged_ai_enabled && mixed.ged_identity_match,
            "IA OFF + knob ON : la détection locale reste active"
        );
    }
}
