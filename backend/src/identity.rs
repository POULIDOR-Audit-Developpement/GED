// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Job `identity` — rattachement IA hybride des documents aux identités
//! locales (design 2026-12-02-ged-identites-locales, Tasks 2+3). La GED ne
//! dépend d'aucun service externe pour rattacher : le texte extrait
//! (`documents.text_content`, jamais persisté ailleurs — RGPD §3) est
//! scanné pour chaque fiche `persons` ACTIVE, en mémoire, dans le worker.
//!
//! Flux ([`run_identity_job`], dans l'ordre — spec §5.3) :
//! 1. **Déjà tranché ?** `ext_id` posé → [`IdentityOutcome::Skipped`]
//!    (jamais d'écrasement d'un choix humain, manuel ou auto antérieur).
//! 2. **Scan local exact** (texte extrait présent) : pour chaque fiche
//!    active filtrée par `document_types.applies_to` (type `salarie` →
//!    candidates `salarie` ; `both`/type absent → les deux kinds),
//!    recherche word-boundary des séquences normalisées « prenom nom » ET
//!    « nom prenom » dans le texte normalisé ([`normalize`] : casse/accents
//!    ignorés). **Distinct sur `person.id`** — deux fiches homonymes = deux
//!    candidats.
//!    - Exactement 1 personne distincte → **auto-rattachement silencieux** :
//!      UPDATE `documents.ext_*` (`ext_source='local'`) gardé par
//!      `ext_id IS NULL` (anti-course), event [`crate::ai::record_event`]
//!      `identity_auto` + job `sync` Meili (pattern INSERT brut worker).
//!    - Plusieurs personnes distinctes (homonymes) → suggestion
//!      [`crate::ai::store_suggestion`] kind `identity`,
//!      `{"matches":[{id, kind, nom, prenom, dossierRef}]}` (l'humain
//!      choisit — RGPD : identités détectées uniquement, jamais de contenu
//!      du document).
//!    - 0 personne → **candidat doc-ia** (Task 3, [`doc_ia_candidate`]) :
//!      appel best-effort profil « identité » (même mécanique que le job
//!      `meta` — doc-ia fait SA propre extraction du fichier), gate
//!      `GED_AI_ENABLED` (le scan local ci-dessus reste actif sans doc-ia).
//!      Candidat plausible (non vide, ≤ 80 caractères) et INCONNU localement
//!      → suggestion `{"candidate":{nom, prenom}}` confirmée 1 clic par
//!      l'humain ; doc-ia KO/absent/vide → [`IdentityOutcome::Nothing`]
//!      sans erreur, jamais bloquant.
//!      2 bis. **Texte ABSENT** (document scanné, OCR raté — follow-ups reviews
//!      v0.24) : pas de scan local (impossible sans texte, pas de NER) MAIS le
//!      candidat doc-ia est TENTÉ — il lit le fichier lui-même, mêmes
//!      garde-fous et même gate.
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

use serde_json::{json, Value};
use sqlx::PgPool;
use tracing::{error, info, warn};
use unicode_normalization::UnicodeNormalization;

use hub_client::state::AppState;

use crate::ai;
use crate::docia;
use crate::persons::{self, Person};
use crate::settings::GedSettings;

/// Issue du job identity — consommé par le worker (log) et les tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityOutcome {
    /// Exactement 1 fiche distincte matchée : rattachement automatique posé.
    AutoAttached { person_id: String },
    /// Homonymes (≥ 2 fiches distinctes) : suggestion `{matches}` posée,
    /// l'humain choisit.
    Suggested,
    /// Aucune décision posée : doc-ia KO/absent/réponse vide/hors garde-fous
    /// (branche candidat), échec DB secondaire, ou rien détecté du tout.
    Nothing,
    /// Rien à faire : document déjà rattaché (`ext_id` posé) ou knob
    /// désactivé (bras worker).
    Skipped,
}

/// Normalisation d'appariement (casse + accents ignorés) : lowercase puis
/// décomposition NFKD, **combining marks filtrés** (diacritiques portés par
/// la lettre décomposée — « Émilie » → « emilie », « DÚPONT » → « dupont »,
/// « Lefèvre » → « lefevre ») puis TOUT autre caractère (ponctuation, tiret,
/// apostrophe, espace multiple) réduit à un espace — « Marie-Claire » →
/// « marie claire ». Le matching compare ensuite des TOKENS entiers
/// (word-boundary exact par égalité : « dupont » ne matche jamais « duplex »,
/// et « d u pont » jamais « dupont » — les espaces restent des séparateurs).
/// `pub(crate)` : épinglé par les tests du matching.
pub(crate) fn normalize(s: &str) -> String {
    s.to_lowercase()
        .nfkd()
        // Diacritiques d'abord FILTRÉS (sinon ils deviendraient des espaces
        // et scinderaient le mot : « Émilie » → e/le/ve).
        .filter(|c| !is_combining_mark(*c))
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect()
}

/// Combining marks (catégorie Unicode Mn) déposés par la décomposition NFKD —
/// plages usuelles : diacritical marks de base + les trois rangées
/// supplémentaires. Sans dépendance nouvelle (pas de general-category) : les
/// lettres latines accentuées tombent dans U+0300..U+036F, les rangées
/// étendues couvrent les cas exotiques.
fn is_combining_mark(c: char) -> bool {
    matches!(c,
        '\u{0300}'..='\u{036F}' // combining diacritical marks
        | '\u{1AB0}'..='\u{1AFF}' // combining diacritical marks extended
        | '\u{1DC0}'..='\u{1DFF}' // combining diacritical marks supplement
        | '\u{20D0}'..='\u{20F0}' // combining marks for symbols
    )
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
    contains_token_sequence(text_tokens, &direct) || contains_token_sequence(text_tokens, &inverse)
}

/// Sous-séquence consécutive exacte de tokens (word-boundary strict :
/// « dupont marie » ne matche pas « dupont mariez »).
fn contains_token_sequence(words: &[&str], needle_tokens: &[&str]) -> bool {
    if needle_tokens.is_empty() || needle_tokens.len() > words.len() {
        return false;
    }
    (0..=words.len() - needle_tokens.len())
        .any(|i| &words[i..i + needle_tokens.len()] == needle_tokens)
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

/// Fiches ACTIVES candidates du document (filtrées par `applies_to`) —
/// partagé par le scan local ET la branche sans texte. `None` = échec DB
/// (loggé) : l'appelant répond [`IdentityOutcome::Nothing`] sans tenter
/// doc-ia (jamais d'appel réseau sur une lecture locale en échec).
async fn active_candidates(
    pool: &PgPool,
    document_id: &str,
    applies_to: Option<&str>,
) -> Option<Vec<Person>> {
    let kinds = allowed_kinds(applies_to);
    match persons::active_persons(pool, None).await {
        Ok(list) => Some(
            list.into_iter()
                .filter(|p| kinds.as_ref().map(|k| k.contains(&p.kind)).unwrap_or(true))
                .collect::<Vec<_>>(),
        ),
        Err(err) => {
            error!("❌ identity {document_id} : lecture persons : {err}");
            None
        }
    }
}

/// Exécute le job identity sur UN document (lit `text_content`, `type_id`,
/// `ext_id` + `document_types.applies_to` — jamais le fichier… sauf la
/// branche candidat doc-ia du Task 3, qui envoie le fichier à doc-ia comme
/// le job `meta`). Best-effort par construction : les écritures secondaires
/// (event, job sync) et l'appel doc-ia sont loggés en échec, jamais
/// bloquants. Un document SANS texte (scanné, OCR raté) saute le scan local
/// mais tente QUAND MÊME le candidat doc-ia (follow-ups reviews v0.24).
pub async fn run_identity_job(
    pool: &PgPool,
    state: &AppState,
    ged: &GedSettings,
    document_id: &str,
) -> IdentityOutcome {
    // 0. Lecture du document + du type (LEFT JOIN : type NULL = candidats
    //    des deux kinds).
    let row = sqlx::query_as::<
        _,
        (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        ),
    >(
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
    if ext_id.is_some() {
        return IdentityOutcome::Skipped;
    }

    // 2. Fiches ACTIVES candidates, filtrées par applies_to (commun au scan
    //    local et à la branche sans texte).
    let Some(candidates) = active_candidates(pool, document_id, applies_to.as_deref()).await else {
        return IdentityOutcome::Nothing;
    };

    // 2 bis. Texte ABSENT (document scanné, OCR raté — follow-ups reviews
    //    v0.24) : le scan local est impossible (pas de NER) MAIS le candidat
    //    doc-ia est TENTÉ — il fait SA propre extraction du fichier, mêmes
    //    garde-fous, même gate (Nothing si l'IA est absente : jamais
    //    bloquant).
    let Some(text) = text_content else {
        info!(
            "🪪 identity {document_id} : sans texte extrait — scan local sauté, \
             candidat doc-ia tenté"
        );
        return doc_ia_candidate(pool, state, ged, document_id, &candidates).await;
    };

    // 3. Scan local exact.
    if candidates.is_empty() {
        // Aucune fiche active (ou toutes hors applies_to) : le scan est
        // trivialement muet → la branche candidat doc-ia prend le relais.
        return doc_ia_candidate(pool, state, ged, document_id, &candidates).await;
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

    if matched.is_empty() {
        // 0 match local → candidat doc-ia (Task 3, design §5.3 étape 3).
        doc_ia_candidate(pool, state, ged, document_id, &candidates).await
    } else {
        // Exactement 1 → auto-rattachement ; ≥ 2 → suggestion {matches}
        // (comportement du scan, partagé avec le re-scan du candidat).
        attach_or_suggest(pool, document_id, matched).await
    }
}

/// Suite commune des cas « ≥ 1 fiche distincte matchée » — issu du scan
/// local (Task 2) OU du re-scan du candidat doc-ia (Task 3) :
/// - Exactement 1 fiche → **auto-rattachement silencieux** : UPDATE gardé
///   par `ext_id IS NULL` (anti-course — un PUT humain passé entre-temps
///   n'est JAMAIS écrasé), event `identity_auto` + job `sync` Meili.
/// - ≥ 2 fiches distinctes (homonymes) → suggestion `{matches}`, JAMAIS
///   d'UPDATE (l'humain choisit).
async fn attach_or_suggest(
    pool: &PgPool,
    document_id: &str,
    matched: Vec<&Person>,
) -> IdentityOutcome {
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
                    // Purge d'une suggestion `identity` OBSOLÈTE (fix ruling
                    // controller, round G2 — miroir de la purge du PUT,
                    // Task 4) : une analyse antérieure peut avoir posé
                    // `{matches}` pour des homonymes depuis résolus — le
                    // document rattaché ne doit JAMAIS montrer une carte de
                    // choix déjà tranché. Best-effort : échec loggé, le
                    // rattachement réussit quand même (la ligne est en
                    // CASCADE sur le document).
                    if let Err(err) = sqlx::query(
                        "DELETE FROM ai_suggestions WHERE document_id = $1 AND kind = 'identity'",
                    )
                    .bind(document_id)
                    .execute(pool)
                    .await
                    {
                        warn!(
                            "⚠️ identity {document_id} : purge suggestion identity obsolète : {err}"
                        );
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
                    info!("🪪 identity {document_id} : {n} homonymes — suggestion posée");
                    IdentityOutcome::Suggested
                }
                Err(err) => {
                    error!("❌ identity {document_id} : store suggestion : {err}");
                    IdentityOutcome::Nothing
                }
            }
        }
        // Inatteignable (appelé avec ≥ 1 match) — filet d'exhaustivité.
        _ => IdentityOutcome::Nothing,
    }
}

/// Fiches (déjà filtrées par `applies_to`) dont le nom/prénom NORMALISÉ
/// correspond au candidat doc-ia — les DEUX ordres (miroir du scan : doc-ia
/// peut renvoyer nom/prenom inversés sur un document « nom prénom »).
/// Distinct sur `person.id`. `pub(crate)` : épinglé par les tests du
/// re-scan.
fn persons_matching_candidate<'a>(
    candidates: &'a [Person],
    nom: &str,
    prenom: &str,
) -> Vec<&'a Person> {
    let cand_nom = normalize(nom);
    let cand_prenom = normalize(prenom);
    if cand_nom.is_empty() || cand_prenom.is_empty() {
        return Vec::new();
    }
    let mut matched: Vec<&Person> = Vec::new();
    for person in candidates {
        let p_nom = normalize(&person.nom);
        let p_prenom = normalize(&person.prenom);
        let direct = p_nom == cand_nom && p_prenom == cand_prenom;
        let swapped = p_nom == cand_prenom && p_prenom == cand_nom;
        if (direct || swapped) && !matched.iter().any(|m| m.id == person.id) {
            matched.push(person);
        }
    }
    matched
}

/// Branche « 0 match local » OU « sans texte extrait » (Task 3, design §5.3
/// étape 3 + follow-ups reviews v0.24) : **candidat doc-ia** best-effort —
/// la demande initiale (« l'IA essaie de le trouver, sinon on propose la
/// création »), désormais accessible aux documents scannés (OCR raté).
///
/// - Gate `GED_AI_ENABLED` EN PREMIER (avant tout accès disque/réseau) :
///   désactivé → Nothing sans AUCUN appel HTTP — le scan local, en amont,
///   reste seul actif.
/// - Profil « identité » (pattern exact de `ai::extract_meta`) : 1 catégorie
///   neutre + champs `nom`/`prenom` texte libre ; doc-ia fait SA propre
///   extraction du fichier (multipart, miroir classify/meta).
/// - Garde-fous avant suggestion : valeurs non vides, ≤ 80 caractères, et
///   RE-SCAN local du candidat ([`persons_matching_candidate`]) — s'il
///   correspond en fait à des fiches connues → comportement du cas 1
///   (auto-rattachement) / cas 2 (homonymes), JAMAIS de `{candidate}` pour
///   un connu (ruling Task 3).
/// - doc-ia KO/absent/réponse vide/hors garde-fous → Nothing sans erreur
///   (jamais bloquant, jamais de fabrication).
async fn doc_ia_candidate(
    pool: &PgPool,
    state: &AppState,
    ged: &GedSettings,
    document_id: &str,
    candidates: &[Person],
) -> IdentityOutcome {
    if !ged.ged_ai_enabled {
        // Détection locale seule (défaut OFF) : pas d'appel doc-ia du tout.
        return IdentityOutcome::Nothing;
    }

    // Fichier à envoyer (doc-ia fait sa propre extraction — miroir ai.rs) :
    // stored_path absent ou fichier illisible → rien à analyser.
    let row = sqlx::query_as::<_, (Option<String>, Option<String>, Option<String>)>(
        "SELECT stored_path, mime_type, filename FROM documents WHERE id = $1",
    )
    .bind(document_id)
    .fetch_optional(pool)
    .await;
    let (stored_path, mime_type, filename) = match row {
        Ok(Some(row)) => row,
        Ok(None) => return IdentityOutcome::Nothing,
        Err(err) => {
            error!("❌ identity {document_id} : lecture fichier (candidat) : {err}");
            return IdentityOutcome::Nothing;
        }
    };
    let Some(stored_path) = stored_path else {
        return IdentityOutcome::Nothing;
    };
    let chemin = std::path::Path::new(&state.cfg.uploads_dir).join(&stored_path);
    let file_bytes = match tokio::fs::read(&chemin).await {
        Ok(bytes) => bytes,
        Err(err) => {
            warn!("🪪 identity {document_id} : fichier illisible ({err}) — pas de candidat doc-ia");
            return IdentityOutcome::Nothing;
        }
    };

    // Profil « identité » : descriptions épinglées (épinglées par test).
    let profile = json!({
        "categories": [{
            "code": "identite",
            "label": "Identité",
            "description": null
        }],
        "fields": [
            {
                "name": "nom",
                "type": "text",
                "description": "Nom de famille figurant dans le document"
            },
            {
                "name": "prenom",
                "type": "text",
                "description": "Prénom figurant dans le document"
            },
        ],
        "locale": "fra"
    });
    let mime = mime_type.as_deref().unwrap_or("application/octet-stream");
    let Some(analysis_id) = docia::post_analysis(
        state,
        file_bytes,
        filename.as_deref().unwrap_or("document"),
        mime,
        profile,
    )
    .await
    else {
        warn!("🪪 identity {document_id} : doc-ia indisponible (POST) — pas de candidat");
        return IdentityOutcome::Nothing;
    };
    let Some(corps) = docia::poll_analysis(state, &analysis_id, ged.ged_ai_timeout_ms).await else {
        warn!("🪪 identity {document_id} : patience doc-ia épuisée — pas de candidat");
        return IdentityOutcome::Nothing;
    };
    if corps.get("status").and_then(Value::as_str) != Some("done") {
        warn!("🪪 identity {document_id} : doc-ia status ≠ done — pas de candidat");
        return IdentityOutcome::Nothing;
    }
    let result = corps.get("result").cloned().unwrap_or(Value::Null);
    // Shape doc-ia : fields.{name}.value (miroir extract_meta). Réponse
    // vide/partielle → pas de fabrication (les deux champs sont requis).
    let field_value = |name: &str| -> Option<String> {
        result
            .get("fields")
            .and_then(|f| f.get(name))
            .and_then(|v| v.get("value"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
    };
    let (Some(nom), Some(prenom)) = (field_value("nom"), field_value("prenom")) else {
        return IdentityOutcome::Nothing;
    };

    // Garde-fous : non vides, ≤ 80 caractères (CHARS — multibyte sûr).
    let plausible = |s: &str| !s.is_empty() && s.chars().count() <= 80;
    if !plausible(&nom) || !plausible(&prenom) {
        warn!("🪪 identity {document_id} : candidat doc-ia hors garde-fous — ignoré");
        return IdentityOutcome::Nothing;
    }

    // RE-SCAN local du candidat : connu → comportement du scan (cas 1/2),
    // jamais de {candidate} pour un connu (ruling Task 3).
    let matched = persons_matching_candidate(candidates, &nom, &prenom);
    if !matched.is_empty() {
        info!(
            "🪪 identity {document_id} : candidat doc-ia « {prenom} {nom} » = fiche(s) \
             locale(s) connue(s) — traitement comme scan"
        );
        return attach_or_suggest(pool, document_id, matched).await;
    }

    // Candidat inconnu → suggestion {candidate} (identités seules — RGPD :
    // jamais de contenu du document), création confirmée 1 clic par l'humain.
    let suggestion = json!({"candidate": {"nom": nom, "prenom": prenom}});
    match ai::store_suggestion(pool, document_id, "identity", &suggestion).await {
        Ok(()) => {
            info!(
                "🪪 identity {document_id} : candidat doc-ia « {prenom} {nom} » — \
                 suggestion de création posée"
            );
            IdentityOutcome::Suggested
        }
        Err(err) => {
            error!("❌ identity {document_id} : store suggestion : {err}");
            IdentityOutcome::Nothing
        }
    }
}
