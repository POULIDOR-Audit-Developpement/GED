// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Client Meilisearch (Task 7, plan 2026-11-22-ged-am-v2, spec v2 §7) —
//! proxification minimale des endpoints utilisés par l'app (health,
//! settings, push, delete, search), PG restant la source de vérité du
//! texte (`text_content`) : Meili n'est qu'un index de recherche.
//!
//! Construction : [`MeiliClient::from_settings`] est appelée PAR POINT
//! D'USAGE (routes, worker, sweep) — construction sans I/O (builder
//! reqwest), config déterministe. C'est le choix « le plus simple qui
//! marche » avec le pattern d'état existant `ged_router(Arc<AppState>)`
//! (ruling 3) : le socle `AppState` (crate hub-client) n'a pas de slot
//! pour un singleton métier, et un OnceLock GLOBAL casserait l'isolation
//! des tests d'intégration (chaque test branche son propre serveur
//! simulé, port différent). Les settings (`GedSettings`, Task 7b) suivent
//! le même cheminement que le client : paramètre explicite / Extension.
//! Le timeout `meili_timeout_ms` est porté par le client :
//! toute panne/timeout → `Err` → repli SQL dégradé côté appelant (Review
//! Focus 2 : jamais de 500).
//!
//! Auth : `Authorization: Bearer <MEILI_MASTER_KEY>` sur chaque appel
//! (clé JAMAIS côté front — uniquement serveur, spec v2 §7).

use std::time::Duration;

use serde_json::{json, Value};
use tracing::error;

use crate::settings::GedSettings;

/// Attributs filtrables de l'index (facettes du front + filtres serveur,
/// dont `domain` = cloisonnement des habilitations) — SOURCE UNIQUE
/// référencée par [`MeiliClient::ensure_settings`] (PATCH settings) ET par
/// le pin d'intégration de test_search (`pushed_doc_exposes_all_
/// filterable_attributes`) : tout attribut listé ici DOIT exister dans le
/// document poussé par [`crate::routes::documents::meili_doc_json`],
/// sinon Meili accepte la requête mais ne matche JAMAIS rien (recherche
/// vide pour tout utilisateur habilité, sans aucune erreur — review finale
/// C1). Task 5 (identités externes) : les attributs de fiche (kind interne)
/// sont remplacés par `ext_id`/`ext_kind` — le PARAM API suit le même nom
/// (miroir `documents.ext_*`).
pub const FILTERABLE_ATTRIBUTES: &[&str] = &[
    "type_code",
    "domain",
    "status",
    "ext_kind",
    "ext_id",
];

/// Client Meilisearch (url, clé maître, index, timeout) — requêtes JSON
/// via reqwest (rustls, même spec que le socle).
pub struct MeiliClient {
    http: reqwest::Client,
    url: String,
    master_key: String,
    index: String,
}

impl MeiliClient {
    /// Construit le client depuis les settings GED (`MEILI_URL`,
    /// `MEILI_MASTER_KEY`, `MEILI_INDEX`, `MEILI_TIMEOUT_MS`).
    pub fn from_settings(settings: &GedSettings) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_millis(settings.meili_timeout_ms))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        MeiliClient {
            http,
            url: settings.meili_url.trim_end_matches('/').to_string(),
            master_key: settings.meili_master_key.clone(),
            index: settings.meili_index.clone(),
        }
    }

    /// Bearer MEILI_MASTER_KEY — omis si vide (Meili sans clé n'exige pas
    /// d'en-tête ; une clé vide en mode protégé donnerait un 401 traité
    /// comme une panne → repli SQL).
    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut builder = self.http.request(method, format!("{}{path}", self.url));
        if !self.master_key.is_empty() {
            builder = builder.header("Authorization", format!("Bearer {}", self.master_key));
        }
        builder
    }

    /// `/health` joignable ? — bool pur (sondage best-effort, pas d'erreur).
    pub async fn healthy(&self) -> bool {
        matches!(
            self.request(reqwest::Method::GET, "/health").send().await,
            Ok(response) if response.status().is_success()
        )
    }

    /// Settings de l'index (recherche : titre/fichier/nom/texte ; filtres :
    /// facettes + habilitations ; tri : dates) — crée l'index au passage
    /// (POST /indexes, conflit `déjà existant` ignoré : un update de
    /// settings sur un index absent renverrait 404). MÉTHODE PATCH :
    /// Meilisearch v1.13 (image épinglée compose) a retiré PUT
    /// /indexes/{uid}/settings (405) — PATCH est la route canonique ;
    /// tous les attributs étant envoyés, la sémantique partielle est
    /// couverte. G8 : POST /indexes et PATCH settings sont des tâches
    /// ASYNCHRONES de la file INTERNE de Meilisearch, traitées en FIFO —
    /// l'ordre index-avant-settings est donc garanti (comportement validé
    /// in-container sur l'image v1.13.3 épinglée) ; on ne poll PAS les
    /// taskUid (l'app n'attend pas la fin des tâches, Meili converge).
    /// Erreur → `Err(String)` avec le statut.
    pub async fn ensure_settings(&self) -> Result<(), String> {
        let create_path = format!("/indexes");
        let response = self
            .request(reqwest::Method::POST, &create_path)
            .json(&json!({ "uid": self.index, "primaryKey": "id" }))
            .send()
            .await
            .map_err(|err| format!("création index : {err}"))?;
        // 2xx = créé ; 409 = déjà existant (cas nominal des boots suivants) ;
        // tout autre statut est une panne.
        match response.status() {
            status if status.is_success() || status == reqwest::StatusCode::CONFLICT => {}
            status => {
                return Err(format!("création index : statut {status}"));
            }
        }
        let settings_path = format!("/indexes/{}/settings", self.index);
        // Typo tolerance (retour utilisateur 28/11/2026) : les défauts Meili
        // (1 typo dès 5 caractères + préfixe sur le dernier mot de requête)
        // font matcher « marie » ≈ « matiè » préfixe de « matière »
        // (distance 1 : substitution r→t) — un GED porte des noms propres
        // courts (« Marie ») où le faux positif est pire que la typo ratée.
        // `oneTypo=7` (validé sur index jetable le 28/11/2026 : « marie » ne
        // matche plus « matière », matche toujours un vrai « Marie Dupont » ;
        // « matière » reste atteignable) ; `twoTypos=9` = défaut inchangé.
        let response = self
            .request(reqwest::Method::PATCH, &settings_path)
            .json(&json!({
                // Task 4 (design 2026-11-30) : `metadata` cherchable — les
                // valeurs extraites par l'IA (ou saisies) deviennent
                // trouvables (« ACME » trouve la facture). Meili aplatit
                // les objets imbriqués : aucun couplage au schéma des
                // types. NOTE : metadata reste ABSENTE de
                // `attributesToRetrieve` côté /search (routes::documents,
                // garde G2 — le viewer lit le détail via GET).
                "searchableAttributes": ["titre", "filename", "person_name", "text_content", "metadata"],
                "filterableAttributes": FILTERABLE_ATTRIBUTES,
                "sortableAttributes": ["created_at", "date_fin"],
                "typoTolerance": {
                    "enabled": true,
                    "minWordSizeForTypos": { "oneTypo": 7, "twoTypos": 9 },
                },
            }))
            .send()
            .await
            .map_err(|err| format!("settings index : {err}"))?;
        if !response.status().is_success() {
            return Err(format!("settings index : statut {}", response.status()));
        }
        Ok(())
    }

    /// Pousse un lot de documents (POST /indexes/{uid}/documents,
    /// primaryKey `id`) — shape [`crate::routes::documents::meili_doc_json`].
    pub async fn push(&self, docs: &[Value]) -> Result<(), String> {
        let path = format!("/indexes/{}/documents?primaryKey=id", self.index);
        let response = self
            .request(reqwest::Method::POST, &path)
            .json(docs)
            .send()
            .await
            .map_err(|err| format!("push documents : {err}"))?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(format!("push documents : statut {status} — {body}"));
        }
        Ok(())
    }

    /// Retire UN document de l'index (DELETE /indexes/{uid}/documents/{id})
    /// — best-effort côté appelants (soft delete, purge RGPD).
    pub async fn delete_doc(&self, id: &str) -> Result<(), String> {
        let path = format!("/indexes/{}/documents/{id}", self.index);
        let response = self
            .request(reqwest::Method::DELETE, &path)
            .send()
            .await
            .map_err(|err| format!("delete document : {err}"))?;
        if !response.status().is_success() {
            return Err(format!("delete document : statut {}", response.status()));
        }
        Ok(())
    }

    /// Vide COMPLÈTEMENT l'index (DELETE /indexes/{uid}/documents) —
    /// utilisé par le rebuild admin AVANT le re-push (spec v2 §7 : « vide
    /// l'index puis re-push », review finale I2) : les entrées obsolètes
    /// (documents soft-deletés/purgés pendant une panne Meili, jamais
    /// retirés faute de DELETE délivré) sont éliminées — le push seul ne
    /// ferait qu'UPSERT les actifs sans purger les disparus.
    pub async fn delete_all(&self) -> Result<(), String> {
        let path = format!("/indexes/{}/documents", self.index);
        let response = self
            .request(reqwest::Method::DELETE, &path)
            .send()
            .await
            .map_err(|err| format!("purge index : {err}"))?;
        if !response.status().is_success() {
            return Err(format!("purge index : statut {}", response.status()));
        }
        Ok(())
    }

    /// Recherche (POST /indexes/{uid}/search) — corps construit par la
    /// route (q, filter injecté serveur, facets, page, hitsPerPage) ;
    /// réponse brute (hits/totalHits/facetDistribution mappés par la
    /// route). Timeout/panne/réponse illisible → `Err`.
    pub async fn search(&self, body: Value) -> Result<Value, String> {
        let path = format!("/indexes/{}/search", self.index);
        let response = self
            .request(reqwest::Method::POST, &path)
            .json(&body)
            .send()
            .await
            .map_err(|err| format!("search : {err}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("search : statut {status}"));
        }
        response
            .json::<Value>()
            .await
            .map_err(|err| {
                error!("❌ Meili search : réponse illisible : {err}");
                format!("search : réponse illisible ({err})")
            })
    }
}
