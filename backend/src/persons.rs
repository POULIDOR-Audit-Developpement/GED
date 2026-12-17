// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Couche données des identités LOCALES clients/salariés — table `persons`
//! restaurée (migration 017, design 2026-12-02-ged-identites-locales).
//! Module LIB (pas un routeur), consommé par [`crate::routes::persons`]
//! (CRUD + lookup) et par [`crate::routes::documents`]
//! (`resolve_identity_or_422` : rattachement d'un document à une fiche
//! locale) puis le job `identity` (Task 2 : [`active_persons`]).
//!
//! - Ids `VARCHAR(36)` uuid4 ([`insert_person`] génère
//!   `Uuid::new_v4().to_string()`) — ils deviennent les `documents.ext_id`
//!   (socle `ext_*` inchangé, snapshot ext_nom/ext_prenom).
//! - Aucune unicité nom/prénom (homonymes possibles, comme en v0.1-0.3) —
//!   la désambiguïsation passe par `dossier_ref` affiché dans les résultats
//!   de recherche.
//! - [`lookup_persons`] : ILIKE `%q%` sur nom/prenom/dossier_ref, fiches
//!   ACTIVES seulement (une fiche désactivée disparaît de la recherche),
//!   ORDER BY nom/prenom, LIMIT.
//! - [`propagate_rename`] : miroir de l'ancien
//!   `person_cache::upsert_many` (supprimé) — le renommage d'une fiche met
//!   à jour `documents.ext_nom`/`ext_prenom` des documents rattachés VIVANTS
//!   et enfile UN job `sync` Meili par document touché (INSERT brut, même
//!   pattern que worker.rs). Best-effort sur les jobs : le nom est déjà en
//!   base (source de vérité), l'échec ne fait que retarder le push Meili.
//! - [`deactivate_delete`] : suppression dure REFUSÉE si des documents sont
//!   rattachés ([`DeleteOutcome::Blocked`]) — la route répond 409 ;
//!   désactivation (PUT actif=false) recommandée sinon.
//! - [`purge_identity_suggestions`] / [`refresh_identity_suggestions`] :
//!   suggestions `identity` cohérentes avec la fiche (follow-ups reviews
//!   v0.23) — DELETE de la fiche → purge des suggestions dont les `matches`
//!   la contiennent ; renommage → refresh des copies nom/prénom. Read-
//!   modify-write RUST (pas de SQL JSONB exotique), best-effort côté route.
//!
//! commit explicite : chaque écriture est un statement sqlx unique
//! auto-commité AVANT la réponse (miroir items du squelette).

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use tracing::error;
use uuid::Uuid;

/// Fiche locale client/salarié (ligne `persons`) — champs snake_case en
/// interne ; la ROUTE construit elle-même la réponse JSON aux clés épinglées
/// camelCase (miroir de l'ancien lookup Philia + `dossierRef`).
#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct Person {
    pub id: String,
    pub kind: String,
    pub nom: String,
    pub prenom: String,
    pub dossier_ref: Option<String>,
    pub notes: Option<String>,
    pub actif: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Payload de création / modification d'une fiche — kind validé
/// `client|salarie` par la ROUTE avant appel (la CHECK SQL reste le filet).
#[derive(Debug, Clone)]
pub struct NewPerson {
    pub kind: String,
    pub nom: String,
    pub prenom: String,
    pub dossier_ref: Option<String>,
    pub notes: Option<String>,
}

/// Résultat d'une demande de suppression dure : `Deleted` (0 document
/// rattaché, ligne supprimée) ou `Blocked(n)` (n documents rattachés —
/// rien supprimé, la route répond 409).
#[derive(Debug, PartialEq, Eq)]
pub enum DeleteOutcome {
    Deleted,
    Blocked(i64),
}

/// Recherche locale (lookup) : ILIKE `%q%` sur nom/prenom/dossier_ref,
/// tri nom/prenom, LIMIT. `kind` optionnel ; `actif` sélectionne le CÔTÉ :
/// `true` (défaut du lookup) = fiches actives seulement, `false` = inactives
/// uniquement (liste de réactivation — follow-ups reviews v0.24.0 ; une
/// fiche désactivée reste trouvée explicitement, jamais dans le défaut).
pub async fn lookup_persons(
    pool: &PgPool,
    q: &str,
    kind: Option<&str>,
    limit: i64,
    actif: bool,
) -> Result<Vec<Person>, sqlx::Error> {
    let pattern = format!("%{q}%");
    sqlx::query_as::<_, Person>(
        "SELECT id, kind, nom, prenom, dossier_ref, notes, actif, created_at, updated_at \
         FROM persons \
         WHERE actif = $4 \
         AND ($1::text IS NULL OR kind = $1) \
         AND (nom ILIKE $2 OR prenom ILIKE $2 OR dossier_ref ILIKE $2) \
         ORDER BY nom, prenom \
         LIMIT $3",
    )
    .bind(kind)
    .bind(&pattern)
    .bind(limit)
    .bind(actif)
    .fetch_all(pool)
    .await
}

/// Lecture exacte d'une fiche par id — résolution des rattachements
/// (upload / PUT documents, Task 1 : sortie de proxy-metier) et garde 404
/// du CRUD.
pub async fn get_person(pool: &PgPool, id: &str) -> Result<Option<Person>, sqlx::Error> {
    sqlx::query_as::<_, Person>(
        "SELECT id, kind, nom, prenom, dossier_ref, notes, actif, created_at, updated_at \
         FROM persons WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Création d'une fiche (id uuid4 généré ici) — renvoie la ligne complète.
pub async fn insert_person(pool: &PgPool, p: &NewPerson) -> Result<Person, sqlx::Error> {
    let id = Uuid::new_v4().to_string();
    sqlx::query_as::<_, Person>(
        "INSERT INTO persons (id, kind, nom, prenom, dossier_ref, notes) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         RETURNING id, kind, nom, prenom, dossier_ref, notes, actif, created_at, updated_at",
    )
    .bind(&id)
    .bind(&p.kind)
    .bind(&p.nom)
    .bind(&p.prenom)
    .bind(&p.dossier_ref)
    .bind(&p.notes)
    .fetch_one(pool)
    .await
}

/// Modification d'une fiche (kind/nom/prénom/dossier_ref/notes + actif) —
/// `None` si l'id est inconnu (la route répond 404). Le renommage
/// (nom/prénom changés) est propagé par la ROUTE via [`propagate_rename`].
pub async fn update_person(
    pool: &PgPool,
    id: &str,
    p: &NewPerson,
    actif: bool,
) -> Result<Option<Person>, sqlx::Error> {
    sqlx::query_as::<_, Person>(
        "UPDATE persons SET kind = $2, nom = $3, prenom = $4, dossier_ref = $5, \
         notes = $6, actif = $7, updated_at = NOW() \
         WHERE id = $1 \
         RETURNING id, kind, nom, prenom, dossier_ref, notes, actif, created_at, updated_at",
    )
    .bind(id)
    .bind(&p.kind)
    .bind(&p.nom)
    .bind(&p.prenom)
    .bind(&p.dossier_ref)
    .bind(&p.notes)
    .bind(actif)
    .fetch_optional(pool)
    .await
}

/// Suppression dure : REFUSÉE ([`DeleteOutcome::Blocked`]) si des documents
/// VIVANTS sont rattachés (ext_id = id de la fiche), sinon la ligne est
/// supprimée ([`DeleteOutcome::Deleted`]). La désactivation (PUT
/// actif=false) reste la voie recommandée pour une fiche historique.
///
/// Fix TOCTOU (follow-ups reviews v0.24) : la garde est évaluée DANS le
/// DELETE (`NOT EXISTS`, même snapshot + verrou de ligne) — plus de fenêtre
/// count-then-delete où un rattachement concurrent faisait sauter la
/// suppression entre le comptage et le DELETE. `Blocked` recompte ensuite
/// pour le message 409 (chemin refusé uniquement ; la route répond 404 en
/// amont pour un id inconnu — ici `Blocked(0)` signifierait « disparue
/// entre-temps »).
pub async fn deactivate_delete(pool: &PgPool, id: &str) -> Result<DeleteOutcome, sqlx::Error> {
    let deleted = sqlx::query(
        "DELETE FROM persons WHERE id = $1 \
         AND NOT EXISTS (SELECT 1 FROM documents WHERE ext_id = $1 AND deleted_at IS NULL)",
    )
    .bind(id)
    .execute(pool)
    .await?;
    if deleted.rows_affected() == 1 {
        return Ok(DeleteOutcome::Deleted);
    }
    // Bloqué : documents vivants rattachés (recompte pour le 409 — la
    // requête ci-dessus n'a RIEN supprimé, garde NOT EXISTS).
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM documents \
         WHERE ext_id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(DeleteOutcome::Blocked(count))
}

/// Fiches ACTIVES (tous kinds ou filtrées) — consommé par le job `identity`
/// (Task 2) : candidats au scan de rattachement automatique.
pub async fn active_persons(pool: &PgPool, kind: Option<&str>) -> Result<Vec<Person>, sqlx::Error> {
    sqlx::query_as::<_, Person>(
        "SELECT id, kind, nom, prenom, dossier_ref, notes, actif, created_at, updated_at \
         FROM persons \
         WHERE actif AND ($1::text IS NULL OR kind = $1) \
         ORDER BY nom, prenom",
    )
    .bind(kind)
    .fetch_all(pool)
    .await
}

/// Purge les suggestions `identity` dont les `matches` contiennent la fiche
/// (follow-ups reviews v0.23 : suppression dure d'une fiche → jamais de
/// suggestion orpheline, l'humain ne doit pas « choisir » une identité
/// disparue). Fetch + filtrage RUST (pas de SQL JSONB exotique — ruling
/// plan) : fetch des lignes kind `identity`, DELETE de celles dont un
/// `matches[].id` vaut l'id. Retourne le nombre purgé (tests).
pub async fn purge_identity_suggestions(
    pool: &PgPool,
    person_id: &str,
) -> Result<u64, sqlx::Error> {
    let rows: Vec<(String, serde_json::Value)> =
        sqlx::query_as("SELECT id, result FROM ai_suggestions WHERE kind = 'identity'")
            .fetch_all(pool)
            .await?;
    let mut purged = 0u64;
    for (suggestion_id, result) in rows {
        let tainted = result
            .get("matches")
            .and_then(serde_json::Value::as_array)
            .map(|matches| {
                matches
                    .iter()
                    .any(|m| m.get("id").and_then(serde_json::Value::as_str) == Some(person_id))
            })
            .unwrap_or(false);
        if tainted {
            sqlx::query("DELETE FROM ai_suggestions WHERE id = $1")
                .bind(&suggestion_id)
                .execute(pool)
                .await?;
            purged += 1;
        }
    }
    Ok(purged)
}

/// Rafraîchit les copies nom/prénom de la fiche dans les suggestions
/// `identity` existantes (follow-ups reviews v0.23 : renommage → la carte
/// de choix affiche le nom À JOUR). Read-modify-write RUST : les matches
/// pointant vers une AUTRE fiche ne bougent pas, les clés non touchées
/// (kind, dossierRef) sont préservées. Retourne le nombre de suggestions
/// réécrites (tests).
pub async fn refresh_identity_suggestions(
    pool: &PgPool,
    person_id: &str,
    nom: &str,
    prenom: &str,
) -> Result<u64, sqlx::Error> {
    let rows: Vec<(String, serde_json::Value)> =
        sqlx::query_as("SELECT id, result FROM ai_suggestions WHERE kind = 'identity'")
            .fetch_all(pool)
            .await?;
    let mut refreshed = 0u64;
    for (suggestion_id, mut result) in rows {
        let Some(matches) = result
            .get_mut("matches")
            .and_then(serde_json::Value::as_array_mut)
        else {
            continue;
        };
        let mut touched = false;
        for m in matches.iter_mut() {
            if m.get("id").and_then(serde_json::Value::as_str) == Some(person_id) {
                if let Some(obj) = m.as_object_mut() {
                    obj.insert("nom".to_string(), serde_json::Value::from(nom));
                    obj.insert("prenom".to_string(), serde_json::Value::from(prenom));
                    touched = true;
                }
            }
        }
        if touched {
            sqlx::query("UPDATE ai_suggestions SET result = $2 WHERE id = $1")
                .bind(&suggestion_id)
                .bind(&result)
                .execute(pool)
                .await?;
            refreshed += 1;
        }
    }
    Ok(refreshed)
}

/// Propagation d'un renommage (miroir `person_cache::upsert_many`,
/// supprimé) : les documents rattachés VIVANTS suivent le snapshot
/// ext_nom/ext_prenom (IS DISTINCT FROM — NULL-safe : seuls ceux dont la
/// valeur stockée diffère sont touchés), et CHACUN reçoit un job `sync`
/// Meili (INSERT brut, best-effort loggé — le nom est déjà en base, l'échec
/// ne fait que retarder le push). Retourne le NOMBRE de documents touchés.
///
/// Filtre sur `ext_id` SEUL (review fix 1) : ext_id est l'id de la fiche
/// `persons` (VARCHAR(36) uuid4, PRIMARY KEY — unique à travers les kinds),
/// et le kind n'est PAS propagé aux documents : un PUT qui change le kind
/// laisse les documents sur leur `ext_kind` d'origine, et un filtre
/// `AND ext_kind = …` (avec le kind de la fiche) muetterait — ni
/// renommage propagé, ni job sync. Même muet dans un PUT ULTÉRIEUR de
/// renommage seul (ext_kind document ≠ kind fiche depuis le premier PUT).
pub async fn propagate_rename(
    pool: &PgPool,
    id: &str,
    nom: &str,
    prenom: &str,
) -> Result<u64, sqlx::Error> {
    let document_ids: Vec<String> = sqlx::query_scalar(
        "UPDATE documents SET ext_nom = $2, ext_prenom = $3, updated_at = NOW() \
         WHERE ext_id = $1 AND deleted_at IS NULL \
         AND (ext_nom IS DISTINCT FROM $2 OR ext_prenom IS DISTINCT FROM $3) \
         RETURNING id",
    )
    .bind(id)
    .bind(nom)
    .bind(prenom)
    .fetch_all(pool)
    .await?;
    let touched = document_ids.len() as u64;
    for document_id in document_ids {
        let job_id = Uuid::new_v4().to_string();
        if let Err(err) =
            sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')")
                .bind(&job_id)
                .bind(&document_id)
                .execute(pool)
                .await
        {
            // Best-effort (miroir worker.rs) : le nom est déjà en base
            // (source de vérité), l'échec ne fait que retarder le push
            // Meilisearch — jamais une erreur de renommage.
            error!("❌ Enqueue job sync ({document_id}) : {err}");
        }
    }
    Ok(touched)
}
