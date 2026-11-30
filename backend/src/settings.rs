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
    /// Classification IA v1 (design 2026-11-29-ged-ia-classification) :
    /// classification du type à la première extraction, activée par
    /// `GED_AI_ENABLED=1` seul (défaut OFF — déploiements sans conteneur
    /// `ai` inchangés, miroir `ged_worker_enabled` inversé).
    pub ged_ai_enabled: bool,
    /// URL du serveur Ollama dédié (réseau interne compose, défaut
    /// `http://ai:11434`) — API OpenAI-compatible `/v1/chat/completions`.
    pub ged_ai_url: String,
    /// Modèle de classification tiré dans le conteneur `ai` (défaut
    /// `qwen2.5:3b-instruct` — 3B, français correct, ~2 Go Q4).
    pub ged_ai_model: String,
    /// Timeout des appels IA, ms (défaut 10000 — best-effort : timeout =
    /// document sans type, jamais d'échec d'ingestion).
    pub ged_ai_timeout_ms: u64,
    /// Taille de l'extrait de texte envoyé au modèle, octets (défaut 4000
    /// — début du document, suffisant pour la classification).
    pub ged_ai_max_text_bytes: usize,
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
            ged_ai_url: get_or(&lookup, "GED_AI_URL", "http://ai:11434"),
            // v2 (design 2026-11-29-ged-corrections-ia-liste) : modèle 7B
            // vision (6 Go, qwen2.5vl:7b — déjà tiré dans le conteneur `ai`)
            // + fenêtre texte élargie (classification + job `meta`).
            ged_ai_model: get_or(&lookup, "GED_AI_MODEL", "qwen2.5vl:7b"),
            ged_ai_timeout_ms: get_or_parse(&lookup, "GED_AI_TIMEOUT_MS", 10_000),
            ged_ai_max_text_bytes: get_or_parse(&lookup, "GED_AI_MAX_TEXT_BYTES", 8_000),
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
    //! Défauts IA v2 (design 2026-11-29-ged-corrections-ia-liste, Task 1) :
    //! modèle 7B vision (6 Go, déjà tiré dans le conteneur `ai`) + fenêtre
    //! texte élargie (prompt classification + job `meta`).

    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn ai_defaults_are_v2() {
        let ged = GedSettings::from_map(&BTreeMap::new());
        assert_eq!(ged.ged_ai_model, "qwen2.5vl:7b");
        assert_eq!(ged.ged_ai_max_text_bytes, 8_000);
    }
}
