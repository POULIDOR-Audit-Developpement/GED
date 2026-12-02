// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Job `identity` — rattachement IA hybride des documents aux identités
//! locales (design 2026-12-02-ged-identites-locales, Task 2). La GED ne
//! dépend d'aucun service externe pour rattacher : le texte extrait
//! (`documents.text_content`, jamais persisté ailleurs — RGPD §3) est
//! scanné pour chaque fiche `persons` ACTIVE, en mémoire, dans le worker.
//!
//! Flux ([`run_identity_job`], dans l'ordre — spec §5.3) :
//! 1. **Déjà tranché ?** `text_content` NULL ou `ext_id` posé →
//!    [`IdentityOutcome::Skipped`] (jamais d'écrasement d'un choix humain,
//!    manuel ou auto antérieur).
//! 2. **Scan local exact** : pour chaque fiche active filtrée par
//!    `document_types.applies_to` (type `salarie` → candidates `salarie` ;
//!    `both`/type absent → les deux kinds), recherche word-boundary des
//!    séquences normalisées « prenom nom » ET « nom prenom » dans le texte
//!    normalisé ([`normalize`] : casse/accents ignorés). **Distinct sur
//!    `person.id`** — deux fiches homonymes = deux candidats.
//!    - Exactement 1 personne distincte → **auto-rattachement silencieux** :
//!      UPDATE `documents.ext_*` (`ext_source='local'`) gardé par
//!      `ext_id IS NULL` (anti-course), event [`crate::ai::record_event`]
//!      `identity_auto` + job `sync` Meili (pattern INSERT brut worker).
//!    - Plusieurs personnes distinctes (homonymes) → suggestion
//!      [`crate::ai::store_suggestion`] kind `identity`,
//!      `{"matches":[{id, kind, nom, prenom, dossierRef}]}` (l'humain
//!      choisit — RGPD : identités détectées uniquement, jamais de contenu
//!      du document).
//!    - 0 personne → [`IdentityOutcome::Nothing`]. (Le candidat doc-ia —
//!      suggestion de création confirmée 1 clic — arrive au Task 3 : le
//!      point d'appel est laissé commenté plus bas.)
//! 3. La suggestion écrase la précédente du document (idempotence, même
//!    contrat que classify/meta — DELETE+INSERT dans store_suggestion).
//!
//! Knob `GED_IDENTITY_MATCH` (défaut "1", indépendant de GED_AI_ENABLED) :
//! le job est enfilé par `process_extract` (Text) et par l'endpoint
//! `analyze` SEULEMENT si le knob est actif ; le bras worker
//! `process_identity` le revérifie (ceinture + bretelles — un job stale
//! enfilé avant un changement d'env ne s'exécute pas). Volume visé : quelques
//! milliers de fiches max — un simple `contains` normalisé par personne
//! suffit en v1 (spec §6, laissé au builder).

use serde_json::json;
use sqlx::PgPool;
use tracing::{error, info, warn};
use unicode_normalization::UnicodeNormalization;

use hub_client::state::AppState;

use crate::ai;
use crate::persons::{self, Person};

/// Issue du job identity — consommé par le worker (log) et les tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityOutcome {
    /// Exactement 1 fiche distincte matchée : rattachement automatique posé.
    AutoAttached { person_id: String },
    /// Homonymes (≥ 2 fiches distinctes) : suggestion `{matches}` posée,
    /// l'humain choisit.
    Suggested,
    /// Aucune fiche matchée (le candidat doc-ia prendra le relais au
    /// Task 3).
    Nothing,
    /// Rien à faire : texte absent, document déjà rattaché (`ext_id` posé)
    /// ou knob désactivé (bras worker).
    Skipped,
}

/// Normalisation d'appariement (casse + accents ignorés) : lowercase puis
/// décomposition NFD, diacritiques supprimés, TOUT séparateur (ponctuation,
/// tiret, apostrophe, espace multiple) réduit à un espace — « DÚPONT »,
/// « dupont », « Dupont » → « dupont » ; « Marie-Claire » → « marie
/// claire ». Le matching compare ensuite des TOKENS entiers (word-boundary
/// exact par égalité : « dupont » ne matche jamais « duplex »).
/// `pub(crate)` : épinglé par les tests du matching.
pub(crate) fn normalize(s: &str) -> String {
    s.to_lowercase()
        .nfkd()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect()
}

/// Le texte normalisé contient-il les tokens du nom dans l'ordre direct
/// (« prenom nom ») OU inverse (« nom prenom ») ? La même fiche comptant
/// une fois, le dédoublonnage final est fait sur `person.id` en amont.
fn person_matches(text_tokens: &[&str], person: &Person) -> bool {
    let nom = normalize(&person.nom);
    let prenom = normalize(&person.prenom);
    let nom_tokens: Vec<&str> = nom.split_whitespace().collect();
    let prenom_tokens: Vec<&str> = prenom.split_whitespace().collect();
    if nom_tokens.is_empty() || prenom_tokens.is_empty() {
        return false;
    }
    let mut direct = prenom_tokens.clone();
    direct.extend_from_slice(&nom_tokens);
    let mut inverse = nom_tokens.clone();
    inverse.extend_from_slice(&prenom_tokens);
    contains_token_sequence(text_tokens, &direct)
        || contains_token_sequence(text_tokens, &inverse)
}

/// Sous-séquence consécutive exacte de tokens (word-boundary strict :
/// « dupont marie » ne matche pas « dupont mariez »).
fn contains_token_sequence(words: &[&str], needle_tokens: &[&str]) -> bool {
    if needle_tokens.is_empty() || needle_tokens.len() > words.len() {
        return false;
    }
    (0..=words.len() - needle_tokens.len()).any(|i| &words[i..i + needle_tokens.len()] == needle_tokens)
}

/// Kinds de fiches candidates pour un type de document :
/// `applies_to='salarie'` → `salarie` seule ; `'client'` → `client` seule ;
/// `'both'`/type absent (NULL) → les deux kinds.
fn allowed_kinds(applies_to: Option<&str>) -> Option<Vec<String>> {
    match applies_to {
        Some("client") => Some(vec!["client".to_string()]),
        Some("salarie") => Some(vec!["salarie".to_string()]),
        _ => None, // both / NULL → pas de filtre de kind
    }
}

/// Exécute le job identity sur UN document (lit `text_content`, `type_id`,
/// `ext_id` + `document_types.applies_to` — jamais le fichier). Best-effort
/// par construction : les écritures secondaires (event, job sync) sont
/// loggées en échec, jamais bloquantes.
pub async fn run_identity_job(
    pool: &PgPool,
    _state: &AppState,
    document_id: &str,
) -> IdentityOutcome {
    // 0. Lecture du document + du type (LEFT JOIN : type NULL = candidats
    //    des deux kinds).
    let row = sqlx::query_as::<_, (Option<String>, Option<String>, Option<String>, Option<String>)>(
        "SELECT d.text_content, d.type_id, d.ext_id, t.applies_to \
         FROM documents d LEFT JOIN document_types t ON t.id = d.type_id \
         WHERE d.id = $1 AND d.deleted_at IS NULL",
    )
    .bind(document_id)
    .fetch_optional(pool)
    .await;
    let (text_content, _type_id, ext_id, applies_to) = match row {
        Ok(Some(row)) => row,
        Ok(None) => {
            warn!("🪪 identity {document_id} : document introuvable/supprimé — sauté");
            return IdentityOutcome::Skipped;
        }
        Err(err) => {
            error!("❌ identity {document_id} : lecture document : {err}");
            return IdentityOutcome::Skipped;
        }
    };

    // 1. Déjà tranché ? (jamais d'écrasement d'un choix humain, manuel ou
    //    auto antérieur — Review Focus 2.)
    let Some(text) = text_content else {
        return IdentityOutcome::Skipped;
    };
    if ext_id.is_some() {
        return IdentityOutcome::Skipped;
    }

    // 2. Scan local exact : fiches ACTIVES filtrées par applies_to.
    let kinds = allowed_kinds(applies_to.as_deref());
    let candidates = match persons::active_persons(pool, None).await {
        Ok(list) => list
            .into_iter()
            .filter(|p| kinds.as_ref().map(|k| k.contains(&p.kind)).unwrap_or(true))
            .collect::<Vec<_>>(),
        Err(err) => {
            error!("❌ identity {document_id} : lecture persons : {err}");
            return IdentityOutcome::Nothing;
        }
    };
    if candidates.is_empty() {
        return IdentityOutcome::Nothing;
    }
    let normalized_text = normalize(&text);
    let text_tokens: Vec<&str> = normalized_text.split_whitespace().collect();
    let mut matched: Vec<&Person> = Vec::new();
    for person in &candidates {
        if person_matches(&text_tokens, person) && !matched.iter().any(|m| m.id == person.id) {
            // Distinct sur person.id (le prénom=nom d'une même fiche ne
            // compte pas deux fois).
            matched.push(person);
        }
    }

    match matched.len() {
        1 => {
            let person = matched[0];
            // Auto-rattachement : garde anti-course `ext_id IS NULL` (un PUT
            // humain passé entre-temps ne JAMAIS écrasé — rows_affected=0).
            let attached = sqlx::query(
                "UPDATE documents SET ext_source = 'local', ext_kind = $2, ext_id = $3, \
                 ext_nom = $4, ext_prenom = $5, updated_at = NOW() \
                 WHERE id = $1 AND ext_id IS NULL",
            )
            .bind(document_id)
            .bind(&person.kind)
            .bind(&person.id)
            .bind(&person.nom)
            .bind(&person.prenom)
            .execute(pool)
            .await;
            match attached {
                Ok(result) if result.rows_affected() == 1 => {
                    // Event (best-effort — CHECK 017 identity_auto) + job
                    // sync Meili (le worker traite un job par document à la
                    // fois : pas de collision d'UPDATE avec meta).
                    ai::record_event(pool, document_id, "identity_auto", None).await;
                    let job_id = uuid::Uuid::new_v4().to_string();
                    if let Err(err) = sqlx::query(
                        "INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')",
                    )
                    .bind(&job_id)
                    .bind(document_id)
                    .execute(pool)
                    .await
                    {
                        error!("❌ identity {document_id} : enqueue sync : {err}");
                    }
                    info!(
                        "🪪 identity {document_id} : rattachement automatique à \
                         {}/{} ({} {})",
                        person.kind, person.id, person.prenom, person.nom
                    );
                    IdentityOutcome::AutoAttached {
                        person_id: person.id.clone(),
                    }
                }
                Ok(_) => {
                    info!(
                        "🪪 identity {document_id} : rattaché entre-temps (garde \
                         ext_id IS NULL) — sauté"
                    );
                    IdentityOutcome::Skipped
                }
                Err(err) => {
                    error!("❌ identity {document_id} : UPDATE rattachement : {err}");
                    IdentityOutcome::Nothing
                }
            }
        }
        n if n >= 2 => {
            // Homonymes : suggestion {matches} (RGPD : identités détectées
            // uniquement — jamais de contenu du document), l'humain choisit.
            let result = json!({
                "matches": matched
                    .iter()
                    .map(|p| json!({
                        "id": p.id,
                        "kind": p.kind,
                        "nom": p.nom,
                        "prenom": p.prenom,
                        "dossierRef": p.dossier_ref,
                    }))
                    .collect::<Vec<_>>(),
            });
            match ai::store_suggestion(pool, document_id, "identity", &result).await {
                Ok(()) => {
                    info!(
                        "🪪 identity {document_id} : {n} homonymes — suggestion posée"
                    );
                    IdentityOutcome::Suggested
                }
                Err(err) => {
                    error!("❌ identity {document_id} : store suggestion : {err}");
                    IdentityOutcome::Nothing
                }
            }
        }
        _ => {
            // 0 match local. (Task 3 : candidat doc-ia ici — appel
            // best-effort docia::post_analysis profil « identité », suggestion
            // {candidate:{nom,prenom}} confirmée 1 clic par l'humain ; doc-ia
            // KO/absent → Nothing sans erreur. Laisser ce point d'appel vide
            // en v1.)
            IdentityOutcome::Nothing
        }
    }
}
