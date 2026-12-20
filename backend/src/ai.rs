// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Jobs IA (classification + métadonnées) via le service partagé **doc-ia**
//! (v0.4, design 2026-11-30-docia-branchement-ged) — le moteur est M2M
//! asynchrone (POST analyse + polling), ged-am ne fait plus d'inférence :
//! best-effort ABSOLU (toute panne/timeout/status ≠ done → `false` +
//! `warn!`, JAMAIS d'échec d'ingestion), le modèle ne fait JAMAIS autorité
//! (codes revalidés dans le catalogue filtré, UPDATE gardé anti-course),
//! validation humaine obligatoire (flags + events inchangés).
//!
//! Le modèle ne fait JAMAIS autorité : le `type_code` renvoyé est cherché
//! dans le catalogue chargé (filtré par cohérence `ext_kind`, miroir
//! `check_coherence`) et l'UPDATE est gardé par `AND type_id IS NULL`
//! (anti-course : n'écrase jamais un type posé entre-temps). Succès →
//! `recompute_for_document` : le typage IA déclenche les MÊMES effets RGPD
//! que le typage manuel.

use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use tracing::{error, info, warn};

use hub_client::state::AppState;

use crate::docia;
use crate::routes::documents::recompute_for_document;
use crate::settings::GedSettings;
use crate::worker::{capture_docia_text, ocr_fallback_finalize, text_content_present};

/// Suggestion du job `meta` (Task 5) — tous les champs facultatifs : une
/// réponse partielle reste exploitable (seuls les champs présents et utiles
/// sont écrits, derrière leurs gardes respectives).
#[derive(Debug, Deserialize, Default)]
struct MetaSuggestion {
    #[serde(default)]
    titre_suggere: Option<String>,
    #[serde(default)]
    date_debut: Option<String>,
    #[serde(default)]
    date_fin: Option<String>,
    #[serde(default)]
    meta: Option<serde_json::Value>,
}

/// Classifie UN document (best-effort) via doc-ia : envoie le FICHIER
/// (multipart M2M), poll jusqu'à un état terminal, pose `type_id` +
/// `ai_suggested` si le code renvoyé est du catalogue filtré. `true` =
/// type posé. Ne retourne JAMAIS d'erreur : tout écart est loggé et vaut
/// `false`.
pub async fn classify_document(
    pool: &sqlx::PgPool,
    ged: &GedSettings,
    state: &AppState,
    uploads_dir: &str,
    document_id: &str,
) -> bool {
    // 1. Ligne document : absent / déjà typé → rien. stored_path +
    //    mime_type + filename lus pour l'envoi du FICHIER à doc-ia (le
    //    service fait SA propre extraction texte/OCR/vision v0.4 — design
    //    2026-11-30 §5.2 ; plus aucune rasterisation locale ici).
    let row = sqlx::query_as::<
        _,
        (
            Option<String>, // type_id
            Option<String>, // ext_kind
            Option<String>, // stored_path
            Option<String>, // mime_type
            Option<String>, // filename
        ),
    >(
        "SELECT type_id, ext_kind, stored_path, mime_type, filename \
         FROM documents WHERE id = $1",
    )
    .bind(document_id)
    .fetch_optional(pool)
    .await;
    let (type_id, ext_kind, stored_path, mime_type, filename) = match row {
        Ok(Some(r)) => r,
        Ok(None) => return false,
        Err(err) => {
            warn!("🤖 IA {document_id} : lecture document : {err}");
            return false;
        }
    };
    if type_id.is_some() {
        return false;
    }

    // 2. Catalogue actif, filtré par cohérence ext_kind (miroir
    //    `check_coherence` : général → seuls `both`). Inchangé.
    let catalogue: Vec<(String, String, String, String)> = match sqlx::query_as(
        "SELECT id, code, libelle, applies_to FROM document_types WHERE actif = TRUE",
    )
    .fetch_all(pool)
    .await
    {
        Ok(v) => v,
        Err(err) => {
            warn!("🤖 IA {document_id} : lecture catalogue : {err}");
            return false;
        }
    };
    let allowed: HashMap<&str, &str> = catalogue
        .iter()
        .filter(|(_, _, _, applies_to)| match ext_kind.as_deref() {
            None => applies_to == "both",
            Some(k) => applies_to == "both" || applies_to == k,
        })
        .map(|(id, code, _, _)| (code.as_str(), id.as_str()))
        .collect();
    if allowed.is_empty() {
        return false;
    }

    // 3. Profil doc-ia : catégories du catalogue filtré (liste FERMÉE —
    //    doc-ia rejette déjà les codes hors liste ; la revalidation
    //    ged-am étape 6 reste la défense en profondeur). Champs : aucun
    //    à ce stade (le job `meta` a les siens, une fois le type posé).
    let categories: Vec<Value> = catalogue
        .iter()
        .filter(|(_, code, _, _)| allowed.contains_key(code.as_str()))
        .map(|(_, code, libelle, _)| json!({"code": code, "label": libelle, "description": null}))
        .collect();
    let profile = json!({
        "categories": categories,
        "fields": [],
        "locale": "fra"
    });

    // 4. Lecture du fichier (miroir worker : UPLOADS_DIR + stored_path) et
    //    POST analyse multipart (M2M). Best-effort : tout incident → false.
    let Some(stored_path) = stored_path else {
        return false;
    };
    let mime = mime_type.as_deref().unwrap_or("application/octet-stream");
    let chemin = std::path::Path::new(uploads_dir).join(&stored_path);
    let file_bytes = match tokio::fs::read(&chemin).await {
        Ok(bytes) => bytes,
        Err(err) => {
            warn!("🤖 IA {document_id} : lecture fichier : {err}");
            return false;
        }
    };
    // Design 2026-12-17-ged-ia-depot-phase1 : attendre la disponibilité
    // doc-ia AVANT l'envoi (borné GED_AI_TIMEOUT_MS, sondes /models) —
    // jamais joignable dans la patience → event `classify_failed` (miroir
    // meta_failed, migration 021) et on passe à la suite, sans POSTer à
    // l'aveugle. L'envoi, quand il part, est UNIQUE (aucun retry).
    if !docia::wait_for_docia(state, ged).await {
        warn!("🤖 IA {document_id} : doc-ia indisponible — classification abandonnée");
        record_event(pool, document_id, "classify_failed", None).await;
        return false;
    }
    let Some(analysis_id) = docia::post_analysis(
        state,
        file_bytes,
        filename.as_deref().unwrap_or("document"),
        mime,
        profile,
    )
    .await
    else {
        warn!("🤖 IA {document_id} : doc-ia indisponible (POST) — aucun enrichissement");
        record_event(pool, document_id, "classify_failed", None).await;
        // Phase 3 (lecture unique) : doc-ia muet → fallback OCR UNE fois
        // (l'appelant ne re-essaie pas ; `pending` jamais terminal).
        let _ = ocr_fallback_finalize(state, ged, document_id, &chemin, mime).await;
        return false;
    };

    // 5. Polling jusqu'à un état terminal — patience TOTALE =
    //    GED_AI_TIMEOUT_MS (défaut 60 s, valeur prod). error/skipped :
    //    aucun enrichissement (comportement miroir actuel : classification
    //    non appliquée → pas de job `meta`).
    let Some(corps) = docia::poll_analysis(state, &analysis_id, ged.ged_ai_timeout_ms).await else {
        warn!("🤖 IA {document_id} : patience doc-ia épuisée — aucun enrichissement");
        record_event(pool, document_id, "classify_failed", None).await;
        let _ = ocr_fallback_finalize(state, ged, document_id, &chemin, mime).await;
        return false;
    };
    let status = corps.get("status").and_then(Value::as_str).unwrap_or("");
    if status != "done" {
        warn!("🤖 IA {document_id} : doc-ia status={status} — aucun enrichissement");
        record_event(pool, document_id, "classify_failed", None).await;
        let _ = ocr_fallback_finalize(state, ged, document_id, &chemin, mime).await;
        return false;
    }
    let result = corps.get("result").cloned().unwrap_or(Value::Null);

    // Phase 3 (lecture unique) : le texte doc-ia alimente la recherche —
    // écriture INDÉPENDANTE du succès du typage (garde `text_content IS
    // NULL` : le premier résultat qui écrit gagne). Texte trop court ou
    // absent → fallback OCR (une tentative) via le worker.
    if !capture_docia_text(
        state,
        document_id,
        result.get("text").and_then(Value::as_str).unwrap_or(""),
    )
    .await
        && !text_content_present(&state.pool, document_id).await
    {
        let _ = ocr_fallback_finalize(state, ged, document_id, &chemin, mime).await;
    }

    // 6. Revalidation : le code doit être une clé du catalogue filtré
    //    (défense en profondeur — doc-ia rejette déjà les codes hors
    //    liste, mais le modèle ne fait JAMAIS autorité côté ged-am).
    let code = result
        .get("classification")
        .and_then(|c| c.get(0))
        .and_then(|s| s.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let Some(&type_db_id) = allowed.get(code) else {
        warn!("🤖 IA {document_id} : code hors catalogue : {code}");
        return false;
    };

    // 7. UPDATE gardé (anti-course) + rétention RGPD (identique au typage
    //    manuel) + event dashboard + réponse doc-ia stockée SANS le champ
    //    `text` (migration 012 — jamais de contenu dérivé hors durée de
    //    vie RGPD).
    let updated = sqlx::query(
        "UPDATE documents SET type_id = $2, ai_suggested = TRUE, updated_at = NOW() \
         WHERE id = $1 AND type_id IS NULL",
    )
    .bind(document_id)
    .bind(type_db_id)
    .execute(pool)
    .await;
    match updated {
        Ok(res) if res.rows_affected() == 1 => {
            if let Err(err) = recompute_for_document(pool, document_id).await {
                error!("🤖 IA {document_id} : recalcul rétention : {err}");
            }
            record_event(pool, document_id, "suggested", Some(code)).await;
            let mut sans_texte = result.clone();
            if let Some(obj) = sans_texte.as_object_mut() {
                obj.remove("text");
            }
            if let Err(err) = store_suggestion(pool, document_id, "classify", &sans_texte).await {
                warn!("🤖 IA {document_id} : stockage suggestion : {err}");
            }
            info!("🤖 IA : type {code} proposé pour {document_id}");
            true
        }
        // Typé entre-temps (garde `AND type_id IS NULL`) : aucun écrasement.
        Ok(_) => false,
        Err(err) => {
            warn!("🤖 IA {document_id} : UPDATE : {err}");
            false
        }
    }
}

/// Job `meta` (Task 5, design 2026-11-29-ged-corrections-ia-liste) —
/// titre/dates/métadonnées suggérés pour un document TYPÉ. Best-effort
/// ABSOLU (miroir [`classify_document`]) : toute panne/malformation →
/// `false` + `warn!`, jamais d'échec d'ingestion. Écritures GARDÉES :
/// titre humain jamais écrasé (garde `titre = filename`, défaut d'upload),
/// dates seulement si vides, clés du `meta_schema` seulement si absentes
/// (le modèle ne fait jamais autorité — les clés hors schéma sont ignorées).
/// Au moins un champ écrit → `recompute_for_document` (RGPD, miroir v1 :
/// le doc IA-daté doit être purgé comme un doc humain-daté) + enqueue
/// `sync` Meili.
pub async fn extract_meta(
    pool: &sqlx::PgPool,
    ged: &GedSettings,
    state: &AppState,
    uploads_dir: &str,
    document_id: &str,
) -> bool {
    // 1. Document typé + snapshot du type (code/libellé pour le profil,
    //    meta_schema pour les clés) + fichier (doc-ia fait son extraction).
    let row = sqlx::query_as::<
        _,
        (
            Option<String>, // d.type_id
            Option<String>, // t.code
            Option<String>, // t.libelle
            Option<Value>,  // t.meta_schema
            String,         // d.filename (défaut du titre)
            Option<Value>,  // d.metadata
            Option<String>, // d.stored_path
            Option<String>, // d.mime_type
        ),
    >(
        "SELECT d.type_id, t.code, t.libelle, t.meta_schema, d.filename, \
         d.metadata, d.stored_path, d.mime_type \
         FROM documents d LEFT JOIN document_types t ON t.id = d.type_id WHERE d.id = $1",
    )
    .bind(document_id)
    .fetch_optional(pool)
    .await;
    let (type_id, type_code, type_libelle, meta_schema, filename, metadata, stored_path, mime_type) =
        match row {
            Ok(Some(r)) => r,
            Ok(None) => return false,
            Err(err) => {
                warn!("🤖 meta {document_id} : lecture document : {err}");
                return false;
            }
        };
    let Some(type_id) = type_id else {
        return false; // sans type : pas de job meta (enfilé par le worker)
    };
    let Some(stored_path) = stored_path else {
        return false; // sans fichier : rien à envoyer à doc-ia
    };

    // 2. Profil doc-ia : 1 catégorie (le type retenu — le doc est déjà
    //    typé) + champs standard titre/dates + champs du `meta_schema`
    //    (mapping : kind date → "date", number/text → "text" ;
    //    description = label humain — arbitrage builder check).
    let schema_keys: Vec<(String, String)> = meta_schema
        .as_ref()
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let key = item.get("key")?.as_str()?.to_string();
                    let label = item
                        .get("label")
                        .and_then(|l| l.as_str())
                        .unwrap_or(&key)
                        .to_string();
                    Some((key, label))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut fields = vec![
        json!({"name": "titre", "type": "text", "description": "Titre du document"}),
        json!({"name": "date_debut", "type": "date", "description": "Date de début"}),
        json!({"name": "date_fin", "type": "date", "description": "Date de fin"}),
    ];
    if let Some(schema) = meta_schema.as_ref().and_then(|v| v.as_array()) {
        for item in schema {
            let Some(key) = item.get("key").and_then(Value::as_str) else {
                continue;
            };
            let kind = if item.get("kind").and_then(Value::as_str) == Some("date") {
                "date"
            } else {
                "text"
            };
            fields.push(json!({
                "name": key,
                "type": kind,
                "description": item.get("label").and_then(Value::as_str).unwrap_or(key),
            }));
        }
    }
    let profile = json!({
        "categories": [{
            "code": type_code.as_deref().unwrap_or(&type_id),
            "label": type_libelle.as_deref().unwrap_or(&type_id),
            "description": null
        }],
        "fields": fields,
        "locale": "fra"
    });

    // 3. Lecture du fichier + POST analyse + polling (miroir classify).
    let chemin = std::path::Path::new(uploads_dir).join(&stored_path);
    let file_bytes = match tokio::fs::read(&chemin).await {
        Ok(bytes) => bytes,
        Err(err) => {
            warn!("🤖 meta {document_id} : lecture fichier : {err}");
            return false;
        }
    };
    let mime = mime_type.as_deref().unwrap_or("application/octet-stream");
    // Design 2026-12-17 : attendre la disponibilité doc-ia AVANT l'envoi
    // (borné, sondes /models) — jamais joignable dans la patience →
    // `meta_failed` (déjà tracé ci-dessous) sans POSTer à l'aveugle.
    if !docia::wait_for_docia(state, ged).await {
        warn!("🤖 meta {document_id} : doc-ia indisponible — enrichissement abandonné");
        record_event(pool, document_id, "meta_failed", type_code.as_deref()).await;
        return false;
    }
    let Some(analysis_id) = docia::post_analysis(state, file_bytes, &filename, mime, profile).await
    else {
        warn!("🤖 meta {document_id} : doc-ia indisponible (POST) — aucun enrichissement");
        // Design 2026-12-14-meta-fail-visibility : l'échec IA est tracé
        // (l'utilisateur le voit dans le panneau métadonnées au lieu du
        // silence) — best-effort, jamais bloquant.
        record_event(pool, document_id, "meta_failed", type_code.as_deref()).await;
        // Phase 3 (lecture unique) : doc-ia muet → fallback OCR UNE fois.
        let _ = ocr_fallback_finalize(state, ged, document_id, &chemin, mime).await;
        return false;
    };
    let Some(corps) = docia::poll_analysis(state, &analysis_id, ged.ged_ai_timeout_ms).await else {
        warn!("🤖 meta {document_id} : patience doc-ia épuisée — aucun enrichissement");
        record_event(pool, document_id, "meta_failed", type_code.as_deref()).await;
        let _ = ocr_fallback_finalize(state, ged, document_id, &chemin, mime).await;
        return false;
    };
    let status = corps.get("status").and_then(Value::as_str).unwrap_or("");
    if status != "done" {
        warn!("🤖 meta {document_id} : doc-ia status={status} — aucun enrichissement");
        record_event(pool, document_id, "meta_failed", type_code.as_deref()).await;
        return false;
    }
    let result = corps.get("result").cloned().unwrap_or(Value::Null);

    // Phase 3 (lecture unique) : capture du texte doc-ia — INDÉPENDANTE du
    // succès méta (le premier résultat qui écrit gagne ; classify écrit
    // déjà quand il a tourné). Texte absent/court → fallback OCR une fois.
    if !capture_docia_text(
        state,
        document_id,
        result.get("text").and_then(Value::as_str).unwrap_or(""),
    )
    .await
        && !text_content_present(&state.pool, document_id).await
    {
        let _ = ocr_fallback_finalize(state, ged, document_id, &chemin, mime).await;
    }

    // 4. Mapping de la réponse doc-ia → MetaSuggestion (structure des
    //    gardes d'écriture INCHANGÉE) : fields{key:{value,confidence}}.
    let field_value = |name: &str| -> Option<String> {
        result
            .get("fields")
            .and_then(|f| f.get(name))
            .and_then(|v| v.get("value"))
            .and_then(Value::as_str)
            .map(String::from)
    };
    let suggestion = MetaSuggestion {
        titre_suggere: field_value("titre"),
        date_debut: field_value("date_debut"),
        date_fin: field_value("date_fin"),
        meta: Some(Value::Object(
            schema_keys
                .iter()
                .filter_map(|(key, _)| {
                    field_value(key).map(|value| (key.clone(), Value::String(value)))
                })
                .collect(),
        )),
    };

    // 5. Écritures GARDÉES — chaque UPDATE porte sa propre anti-course.
    let mut wrote = false;

    // Titre : uniquement si le titre courant vaut ENCORE le défaut
    // (filename) — jamais un titre humain, jamais un écrasement concurrent.
    let suggested_titre = suggestion
        .titre_suggere
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    if let Some(suggested) = suggested_titre {
        if suggested != filename {
            match sqlx::query(
                "UPDATE documents SET titre = $2, ai_meta_suggested = TRUE, \
                 ai_meta_keys = ai_meta_keys || '[\"titre\"]'::jsonb, updated_at = NOW() \
                 WHERE id = $1 AND titre = filename",
            )
            .bind(document_id)
            .bind(suggested)
            .execute(pool)
            .await
            {
                Ok(res) if res.rows_affected() == 1 => {
                    wrote = true;
                    info!("🤖 meta : titre suggéré pour {document_id}");
                }
                Ok(_) => {
                    warn!("🤖 meta {document_id} : titre humain — non touché");
                }
                Err(err) => warn!("🤖 meta {document_id} : UPDATE titre : {err}"),
            }
        }
    }

    // Dates : seulement si encore vides (jamais une date humaine).
    let parse_date = |raw: Option<&String>| -> Option<chrono::NaiveDate> {
        raw.as_deref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
    };
    for (field, suggested, column) in [
        (
            "date_debut",
            parse_date(suggestion.date_debut.as_ref()),
            "date_debut",
        ),
        (
            "date_fin",
            parse_date(suggestion.date_fin.as_ref()),
            "date_fin",
        ),
    ] {
        let Some(date) = suggested else { continue };
        let sql = format!(
            "UPDATE documents SET {column} = $2, ai_meta_suggested = TRUE, \
             ai_meta_keys = ai_meta_keys || to_jsonb(ARRAY['{column}']::text[]), \
             updated_at = NOW() \
             WHERE id = $1 AND {column} IS NULL"
        );
        match sqlx::query(&sql)
            .bind(document_id)
            .bind(date)
            .execute(pool)
            .await
        {
            Ok(res) if res.rows_affected() == 1 => {
                wrote = true;
                info!("🤖 meta : {field} suggérée pour {document_id}");
            }
            Ok(_) => warn!("🤖 meta {document_id} : {field} déjà posée — non touchée"),
            Err(err) => warn!("🤖 meta {document_id} : UPDATE {field} : {err}"),
        }
    }

    // Métadonnées : clés du schéma ABSENTES uniquement (jamais une valeur
    // humaine), revalidées (profondeur/taille — miroir PUT/upload). Les
    // clés RÉELLEMENT insérées sont collectées pour le marquage
    // `ai_meta_keys` : concaténation dans le MÊME UPDATE gardé.
    if let Some(values) = suggestion.meta.as_ref().and_then(|v| v.as_object()) {
        let mut merged = match &metadata {
            Some(Value::Object(map)) => map.clone(),
            _ => serde_json::Map::new(),
        };
        let mut changed = false;
        let mut written_keys: Vec<String> = Vec::new();
        for (key, value) in values {
            if !schema_keys.iter().any(|(k, _)| k == key) {
                continue; // hors schéma : le modèle ne fait jamais autorité
            }
            if value.is_null() {
                continue;
            }
            if value.as_str().map(str::trim).unwrap_or("x").is_empty() {
                continue;
            }
            if merged.contains_key(key) {
                continue; // clé déjà posée (humaine ou IA antérieure)
            }
            merged.insert(key.clone(), value.clone());
            written_keys.push(key.clone());
            changed = true;
        }
        if changed {
            let serialized = serde_json::to_string(&Value::Object(merged)).unwrap_or_default();
            let marked = serde_json::to_string(&Value::Array(
                written_keys
                    .iter()
                    .map(|k| Value::String(k.clone()))
                    .collect(),
            ))
            .unwrap_or_default();
            match crate::routes::documents::validate_metadata(
                &serialized,
                ged.ged_metadata_max_bytes,
            ) {
                Ok(valid) => {
                    match sqlx::query(
                        "UPDATE documents SET metadata = $2, ai_meta_suggested = TRUE, \
                         ai_meta_keys = ai_meta_keys || $4::jsonb, updated_at = NOW() \
                         WHERE id = $1 AND metadata IS NOT DISTINCT FROM $3",
                    )
                    .bind(document_id)
                    .bind(&valid)
                    .bind(&metadata)
                    .bind(&marked)
                    .execute(pool)
                    .await
                    {
                        Ok(res) if res.rows_affected() == 1 => {
                            wrote = true;
                            info!("🤖 meta : champs suggérés pour {document_id}");
                        }
                        Ok(_) => warn!(
                            "🤖 meta {document_id} : metadata changée entre-temps — non écrasée"
                        ),
                        Err(err) => warn!("🤖 meta {document_id} : UPDATE metadata : {err}"),
                    }
                }
                Err(msg) => warn!("🤖 meta {document_id} : metadata invalide : {msg}"),
            }
        }
    }

    // 6. Effets RGPD + Meili (au moins un champ écrit) + stockage du
    //    résultat doc-ia SANS le champ `text` (migration 012).
    if wrote {
        if let Err(err) = recompute_for_document(pool, document_id).await {
            error!("🤖 meta {document_id} : recalcul rétention : {err}");
        }
        let mut sans_texte = result.clone();
        if let Some(obj) = sans_texte.as_object_mut() {
            obj.remove("text");
        }
        if let Err(err) = store_suggestion(pool, document_id, "meta", &sans_texte).await {
            warn!("🤖 meta {document_id} : stockage suggestion : {err}");
        }
        let sync_job_id = uuid::Uuid::new_v4().to_string();
        if let Err(err) =
            sqlx::query("INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')")
                .bind(&sync_job_id)
                .bind(document_id)
                .execute(pool)
                .await
        {
            error!("🤖 meta {document_id} : enqueue sync : {err}");
        }
        info!("🤖 meta : suggestions appliquées pour {document_id}");
    }
    // Design 2026-12-14-meta-fail-visibility (fix review Critical 2) : le
    // SUCCÈS de la relance trace aussi — sans cet event, `meta_failed`
    // resterait le dernier event après la remède même et le bandeau
    // « Détection IA indisponible » ne disparaîtrait jamais. Tracé que
    // `wrote` soit vrai ou non (l'IA a répondu : état sain).
    record_event(pool, document_id, "meta_done", type_code.as_deref()).await;
    wrote
}

/// Trace un événement IA (best-effort : échec → `warn!`, jamais bloquant —
/// même sémantique que le reste de l'IA). Consumé par les jobs IA
/// (`suggested`) et par `documents.rs` (`accepted`/`corrected`/`cleared`
/// au PUT humain) — alimente le dashboard `/api/admin/ai/stats`.
pub async fn record_event(
    pool: &sqlx::PgPool,
    document_id: &str,
    event: &str,
    type_code: Option<&str>,
) {
    let id = uuid::Uuid::new_v4().to_string();
    if let Err(err) = sqlx::query(
        "INSERT INTO ai_events (id, document_id, event, type_code) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(&id)
    .bind(document_id)
    .bind(event)
    .bind(type_code)
    .execute(pool)
    .await
    {
        warn!("🤖 event {event} {document_id} : {err}");
    }
}

/// Stocke la réponse doc-ia d'une analyse (design 2026-11-30 — migration
/// 012 `ai_suggestions`) : une ligne par (document, kind), une ré-analyse
/// ÉCRASE la précédente (idempotence spec doc-ia §10). `result` est la
/// réponse SANS le champ `text` (arbitrage du 30/11 : jamais de contenu
/// dérivé du document hors durée de vie RGPD — la table est en CASCADE
/// sur `documents`). Contrairement à `record_event`, l'échec remonte en
/// `Err` : l'appelant (jobs IA) journalise en best-effort sans bloquer.
pub async fn store_suggestion(
    pool: &sqlx::PgPool,
    document_id: &str,
    kind: &str,
    result: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    let id = uuid::Uuid::new_v4().to_string();
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM ai_suggestions WHERE document_id = $1 AND kind = $2")
        .bind(document_id)
        .bind(kind)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO ai_suggestions (id, document_id, kind, result) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(&id)
    .bind(document_id)
    .bind(kind)
    .bind(result)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}
