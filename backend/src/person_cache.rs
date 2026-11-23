// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Cache d'identités externes `person_cache` (Task 3, plan
//! 2026-11-22-ged-identities-ged-am) — module LIB (pas un routeur),
//! consommé par les routes de rattachement (Tasks 4-6).
//!
//! - [`upsert_many`] : alimente le cache après un lookup proxy-metier RÉUSSI
//!   (specs D4 — `upsert_many` n'est JAMAIS appelé en mode dégradé) ;
//!   normalisation `""` → NULL AVANT bind (la colonne `date_naissance DATE`
//!   refuserait une chaîne vide, les items Philia peuvent porter `""` en
//!   pass-through). PROPAGATION : si nom/prénom diffèrent de ceux stockés,
//!   les documents rattachés (`ext_source='philia'` + kind/ext_id match)
//!   suivent (`ext_nom`/`ext_prenom`) et reçoivent chacun un job `sync`
//!   (miroir INSERT brut `worker.rs`) — retourne le nb de documents
//!   propagés.
//! - [`search`] : recherche DÉGRADÉE (proxy-metier injoignable) — ILIKE
//!   `%q%` sur nom/prenom ; q tout-chiffres → aussi `ext_id = q` exact ;
//!   ORDER BY nom ; LIMIT. Aucune écriture.
//! - [`get`] : lecture exacte (kind, ext_id) — repli cache pour les
//!   rattachements (Tasks 5-7).
//!
//! Le cache n'a PAS de colonne `telephone` (donnée trop volatile, jamais
//! dégradée) ; `cached_at` sert au diagnostic, sans expiration.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use tracing::error;

use crate::proxy_metier::PmPerson;

/// Ligne du cache `person_cache` (champs snake_case en interne — la ROUTE
/// construit elle-même la réponse JSON avec les clés épinglées camelCase).
#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct PersonCacheRec {
    pub ext_kind: String,
    pub ext_id: String,
    pub nom: String,
    pub prenom: Option<String>,
    pub ville: Option<String>,
    pub date_naissance: Option<String>,
    pub agency_id: Option<String>,
    pub cached_at: DateTime<Utc>,
}

/// Colonnes d'une lecture (date_naissance DATE → text : le rec porte un
/// `Option<String>` pass-through, miroir `PmPerson`).
const REC_COLUMNS: &str =
    "ext_kind, ext_id, nom, prenom, ville, date_naissance::text AS date_naissance, \
     agency_id, cached_at";

/// `""` → None AVANT tout bind (colonne DATE + pass-through Philia, ruling
/// Task 3). NULL passe tel quel.
fn clean(raw: Option<&str>) -> Option<&str> {
    match raw {
        Some("") | None => None,
        Some(value) => Some(value),
    }
}

/// Alimente le cache avec les personnes résolues par un lookup proxy-metier
/// RÉUSSI (jamais appelé en mode dégradé), puis propage nom/prénom aux
/// documents rattachés dont la valeur stockée diffère : UPDATE
/// `documents.ext_nom`/`ext_prenom` + un job `sync` par document touché
/// (RETURNING id). Retourne le NOMBRE DE DOCUMENTS PROPAGÉS (pas le nb de
/// personnes upsertées).
pub async fn upsert_many(pool: &PgPool, persons: &[PmPerson]) -> Result<usize, sqlx::Error> {
    let mut propagated = 0usize;
    for person in persons {
        let prenom = clean(person.prenom.as_deref());
        let ville = clean(person.ville.as_deref());
        let date_naissance = clean(person.date_naissance.as_deref());
        let agency_id = clean(person.agency_id.as_deref());

        // INSERT ... ON CONFLICT : ligne créée ou rafraîchie (cached_at=NOW()).
        sqlx::query(
            "INSERT INTO person_cache \
             (ext_source, ext_kind, ext_id, nom, prenom, ville, date_naissance, agency_id) \
             VALUES ('philia', $1, $2, $3, $4, $5, $6::date, $7) \
             ON CONFLICT (ext_source, ext_kind, ext_id) DO UPDATE SET \
             nom = EXCLUDED.nom, prenom = EXCLUDED.prenom, ville = EXCLUDED.ville, \
             date_naissance = EXCLUDED.date_naissance, agency_id = EXCLUDED.agency_id, \
             cached_at = NOW()",
        )
        .bind(&person.kind)
        .bind(&person.ext_id)
        .bind(&person.nom)
        .bind(prenom)
        .bind(ville)
        .bind(date_naissance)
        .bind(agency_id)
        .execute(pool)
        .await?;

        // PROPAGATION (nom/prénom uniquement) : documents rattachés dont la
        // valeur stockée diffère (IS DISTINCT FROM — NULL-safe). Chaque
        // document touché reçoit un job sync (miroir worker.rs, INSERT brut).
        let document_ids: Vec<String> = sqlx::query_scalar(
            "UPDATE documents SET ext_nom = $3, ext_prenom = $4 \
             WHERE ext_source = 'philia' AND ext_kind = $1 AND ext_id = $2 \
             AND (ext_nom IS DISTINCT FROM $3 OR ext_prenom IS DISTINCT FROM $4) \
             RETURNING id",
        )
        .bind(&person.kind)
        .bind(&person.ext_id)
        .bind(&person.nom)
        .bind(prenom)
        .fetch_all(pool)
        .await?;
        propagated += document_ids.len();
        for document_id in document_ids {
            let job_id = uuid::Uuid::new_v4().to_string();
            if let Err(err) = sqlx::query(
                "INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')",
            )
            .bind(&job_id)
            .bind(&document_id)
            .execute(pool)
            .await
            {
                // Best-effort (miroir worker.rs) : le nom est déjà en base
                // (source de vérité), l'échec ne fait que retarder le push
                // Meilisearch — jamais une erreur d'upsert.
                error!("❌ Enqueue job sync ({document_id}) : {err}");
            }
        }
    }
    Ok(propagated)
}

/// Recherche DÉGRADÉE dans le cache (proxy-metier injoignable — AUCUNE
/// écriture ici) : ILIKE `%q%` sur nom/prenom ; q tout-chiffres → aussi
/// `ext_id = q` exact ; filtre kind optionnel ; ORDER BY nom ; LIMIT.
pub async fn search(
    pool: &PgPool,
    q: &str,
    kind: Option<&str>,
    limit: u32,
) -> Result<Vec<PersonCacheRec>, sqlx::Error> {
    let pattern = format!("%{q}%");
    let is_numeric = !q.is_empty() && q.chars().all(|c| c.is_ascii_digit());
    sqlx::query_as::<_, PersonCacheRec>(&format!(
        "SELECT {REC_COLUMNS} FROM person_cache \
         WHERE ($1::text IS NULL OR ext_kind = $1) \
         AND (nom ILIKE $2 OR prenom ILIKE $2 OR ($3 AND ext_id = $4)) \
         ORDER BY nom \
         LIMIT $5"
    ))
    .bind(kind)
    .bind(&pattern)
    .bind(is_numeric)
    .bind(q)
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await
}

/// Lecture exacte d'une identité en cache — repli des rattachements
/// (Tasks 5-7) quand proxy-metier est injoignable.
pub async fn get(pool: &PgPool, kind: &str, ext_id: &str) -> Result<Option<PersonCacheRec>, sqlx::Error> {
    sqlx::query_as::<_, PersonCacheRec>(&format!(
        "SELECT {REC_COLUMNS} FROM person_cache \
         WHERE ext_source = 'philia' AND ext_kind = $1 AND ext_id = $2"
    ))
    .bind(kind)
    .bind(ext_id)
    .fetch_optional(pool)
    .await
}
