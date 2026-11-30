// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Client IA v1 (design 2026-11-29-ged-ia-classification) — classification
//! du type d'un document à la première extraction, best-effort ABSOLU :
//! toute panne/timeout/réponse malformée → `false` + `warn!`, JAMAIS
//! d'échec d'ingestion (miroir sémantique Meili `degraded`).
//!
//! Construction PAR POINT D'USAGE (miroir `meili.rs`) :
//! [`classify_document`] construit son client depuis `GedSettings` — pas
//! de global, isolation des tests (`GED_AI_URL` distinct par wiremock).
//!
//! Le modèle ne fait JAMAIS autorité : le `type_code` renvoyé est cherché
//! dans le catalogue chargé (filtré par cohérence `ext_kind`, miroir
//! `check_coherence`) et l'UPDATE est gardé par `AND type_id IS NULL`
//! (anti-course : n'écrase jamais un type posé entre-temps). Succès →
//! `recompute_for_document` : le typage IA déclenche les MÊMES effets RGPD
//! que le typage manuel.

use std::collections::HashMap;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tracing::{error, info, warn};

use hub_client::state::AppState;

use crate::docia;
use crate::routes::documents::recompute_for_document;
use crate::settings::GedSettings;

/// Consigne système : réponse STRICTE en JSON, un seul type.
const SYSTEM_PROMPT: &str = "Tu classifies un document GED parmi une liste de types. \
Réponds UNIQUEMENT avec un JSON {\"type_code\": \"<code>\"}, sans aucun autre texte.";

/// Consigne système du job `meta` (Task 5) : extraction STRICTE titre/dates
/// + champs du schéma du type — null quand absent, rien d'inventé.
const META_SYSTEM_PROMPT: &str = "Tu extrais les métadonnées d'un document GED déjà classé. \
Réponds UNIQUEMENT avec un JSON {\"titre_suggere\": \"<titre>\"|null, \"date_debut\": \
\"YYYY-MM-DD\"|null, \"date_fin\": \"YYYY-MM-DD\"|null, \"meta\": {\"<clé>\": \"<valeur>\"|null}} \
— sans aucun autre texte. Si une information est absente ou incertaine, mets null. N'invente rien.";

/// Suggestion attendue du modèle — parse strict, tout écart → abandon.
#[derive(Debug, Deserialize)]
struct TypeSuggestion {
    type_code: String,
}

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

/// Réponse d'un appel chat normalisé (Task 4) — `Rejected` porte le statut
/// HTTP pour distinguer le rejet d'image 4xx (fallback texte seul) du
/// 5xx/timeout (arrêt sans retry).
enum ChatReply {
    Ok(serde_json::Value),
    Rejected(reqwest::StatusCode),
    Error(String),
}

async fn send_chat(client: &AiClient, payload: &serde_json::Value) -> ChatReply {
    match client
        .http
        .post(format!("{}/v1/chat/completions", client.url))
        .json(payload)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => match resp.json::<serde_json::Value>().await {
            Ok(body) => ChatReply::Ok(body),
            Err(err) => ChatReply::Error(format!("réponse non JSON : {err}")),
        },
        Ok(resp) => ChatReply::Rejected(resp.status()),
        // Timeout/connexion : `Error` — jamais de retry (Review Focus 4 :
        // pas de double attente quand le GPU est saturé).
        Err(err) => ChatReply::Error(err.to_string()),
    }
}

/// Budgets de tokens de réponse (review finale, fix critique) : la
/// classification répond court (`{"type_code": …}` ≈ 10 tokens) mais le
/// job `meta` renvoie titre/dates + clés du schéma — un budget partagé de
/// 50 tronquait les réponses réelles en plein JSON (parse impossible,
/// feature silencieusement morte). Distincts et épinglés par test.
const CLASSIFY_MAX_TOKENS: u32 = 50;
const META_MAX_TOKENS: u32 = 300;

/// Payload chat — contenu utilisateur TEXTE SEUL, ou TABLEAU vision
/// `[texte, image_url data:base64]` quand une image 1ʳᵉ page est fournie
/// (Task 4, design 2026-11-29-ged-corrections-ia-liste).
fn chat_payload(
    model: &str,
    system_prompt: &str,
    user_prompt: &str,
    image: Option<&(String, Vec<u8>)>,
    max_tokens: u32,
) -> serde_json::Value {
    let user_content = match image {
        Some((mime, bytes)) => {
            use base64::Engine as _;
            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            json!([
                {"type": "text", "text": user_prompt},
                {
                    "type": "image_url",
                    "image_url": {"url": format!("data:{mime};base64,{encoded}")}
                },
            ])
        }
        None => json!(user_prompt),
    };
    json!({
        "model": model,
        "temperature": 0,
        "max_tokens": max_tokens,
        "messages": [
            {"role": "system", "content": system_prompt},
            {"role": "user", "content": user_content},
        ],
    })
}

/// Un appel chat VISION avec fallback TEXTE SEUL sur rejet 4xx (Task 4) —
/// partagé par la classification et le job `meta`. `None` = échec (déjà
/// loggé) ; timeout/5xx ne retyent JAMAIS (Review Focus 4 : pas de double
/// attente quand le GPU est saturé).
async fn vision_chat(
    client: &AiClient,
    system_prompt: &str,
    user_prompt: &str,
    image: Option<&(String, Vec<u8>)>,
    document_id: &str,
    max_tokens: u32,
) -> Option<serde_json::Value> {
    match send_chat(
        client,
        &chat_payload(&client.model, system_prompt, user_prompt, image, max_tokens),
    )
    .await
    {
        ChatReply::Ok(body) => Some(body),
        ChatReply::Rejected(status) if image.is_some() && status.is_client_error() => {
            warn!("🤖 IA {document_id} : image refusée ({status}) — retry texte seul");
            match send_chat(
                client,
                &chat_payload(&client.model, system_prompt, user_prompt, None, max_tokens),
            )
            .await
            {
                ChatReply::Ok(body) => Some(body),
                ChatReply::Rejected(status) => {
                    warn!("🤖 IA {document_id} : statut {status} (retry) — sans suggestion");
                    None
                }
                ChatReply::Error(err) => {
                    warn!("🤖 IA {document_id} : appel (retry) : {err}");
                    None
                }
            }
        }
        ChatReply::Rejected(status) => {
            warn!("🤖 IA {document_id} : statut {status}");
            None
        }
        ChatReply::Error(err) => {
            warn!("🤖 IA {document_id} : appel : {err}");
            None
        }
    }
}

/// Client IA (url, modèle) — requêtes JSON via reqwest (rustls, même spec
/// que MeiliClient) ; timeout porté par le client (best-effort).
pub struct AiClient {
    http: reqwest::Client,
    url: String,
    model: String,
}

impl AiClient {
    pub fn from_settings(ged: &GedSettings) -> AiClient {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_millis(ged.ged_ai_timeout_ms))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        AiClient {
            http,
            url: ged.ged_ai_url.trim_end_matches('/').to_string(),
            model: ged.ged_ai_model.clone(),
        }
    }
}

/// Coupe à `max` octets en reculant jusqu'à une frontière de caractère
/// (UTF-8 : jamais de char tronqué au milieu).
fn truncate_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Extrait le premier objet JSON d'une réponse modèle (tolère les fences
/// ` ```json … ``` ` et le prose autour — l'invalidité reste rejetée par le
/// parse strict en aval).
fn extract_json_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    if end < start {
        None
    } else {
        Some(&raw[start..=end])
    }
}

/// Classifie UN document (best-effort) : pose `type_id` + `ai_suggested`
/// si le modèle renvoie un code du catalogue filtré. `true` = type posé.
/// `image` = 1ʳᵉ page rasterisée (Task 4 : `None` = texte seul ; un rejet
/// 4xx amont retente une fois en texte seul, timeout/5xx = arrêt). Ne
/// retourne JAMAIS d'erreur : tout écart est loggé et vaut `false`.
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
        .map(|(_, code, libelle, _)| {
            json!({"code": code, "label": libelle, "description": null})
        })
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
        return false;
    };

    // 5. Polling jusqu'à un état terminal — patience TOTALE =
    //    GED_AI_TIMEOUT_MS (défaut 60 s, valeur prod). error/skipped :
    //    aucun enrichissement (comportement miroir actuel : classification
    //    non appliquée → pas de job `meta`).
    let Some(corps) = docia::poll_analysis(state, &analysis_id, ged.ged_ai_timeout_ms).await
    else {
        warn!("🤖 IA {document_id} : patience doc-ia épuisée — aucun enrichissement");
        return false;
    };
    let status = corps.get("status").and_then(Value::as_str).unwrap_or("");
    if status != "done" {
        warn!("🤖 IA {document_id} : doc-ia status={status} — aucun enrichissement");
        return false;
    }
    let result = corps.get("result").cloned().unwrap_or(Value::Null);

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
            if let Err(err) = store_suggestion(pool, document_id, "classify", &sans_texte).await
            {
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
    uploads_dir: &str,
    document_id: &str,
) -> bool {
    // 1. Document typé + texte utile (sinon rien à suggérer) + snapshot du
    //    type (code/libellé pour le prompt, meta_schema pour les clés).
    let row = sqlx::query_as::<
        _,
        (
            Option<String>,            // d.type_id
            Option<String>,            // t.code
            Option<String>,            // t.libelle
            Option<Value>,             // t.meta_schema
            String,                    // d.filename (défaut du titre)
            String,                    // d.titre
            Option<String>,            // d.text_content
            Option<Value>,             // d.metadata
            Option<String>,            // d.stored_path
            Option<String>,            // d.mime_type
        ),
    >(
        "SELECT d.type_id, t.code, t.libelle, t.meta_schema, d.filename, d.titre, \
         d.text_content, d.metadata, d.stored_path, d.mime_type \
         FROM documents d LEFT JOIN document_types t ON t.id = d.type_id WHERE d.id = $1",
    )
    .bind(document_id)
    .fetch_optional(pool)
    .await;
    let (type_id, type_code, type_libelle, meta_schema, filename, titre, text, metadata, stored_path, mime_type) =
        match row {
            Ok(Some(r)) => r,
            Ok(None) => return false,
            Err(err) => {
                warn!("🤖 meta {document_id} : lecture document : {err}");
                return false;
            }
        };
    let Some(type_id) = type_id else {
        return false; // sans type : pas de job meta (enfile par le worker)
    };
    // Vision sans OCR (v2.1) : texte vide toléré SI l'image 1ʳᵉ page est
    // disponible (rasterisation PDF ou lecture image directe) ; ni l'un ni
    // l'autre → rien à envoyer au modèle.
    let has_text = !text.as_deref().map(str::trim).unwrap_or("").is_empty();
    if !has_text && stored_path.is_none() {
        return false;
    }

    // 2. Prompt : type + champs suggérés du schéma + extrait de texte borné.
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
    let mut prompt = format!(
        "Type du document : {} — {}\n",
        type_code.as_deref().unwrap_or("?"),
        type_libelle.as_deref().unwrap_or("?")
    );
    if schema_keys.is_empty() {
        prompt.push_str("Aucun champ supplémentaire à extraire.\n");
    } else {
        let list: Vec<String> = schema_keys
            .iter()
            .map(|(key, label)| format!("{key} ({label})"))
            .collect();
        prompt.push_str(&format!(
            "Champs à extraire dans \"meta\" : {}\n",
            list.join(", ")
        ));
    }
    if has_text {
        prompt.push_str(&format!(
            "\nTexte du document :\n{}",
            truncate_bytes(text.as_deref().unwrap_or(""), ged.ged_ai_max_text_bytes),
        ));
    } else {
        prompt.push_str(
            "\nAucun texte extractible (document scanné) — extrais les métadonnées à partir de l'image.",
        );
    }

    // 3. Appel vision (image 1ʳᵉ page quand rasterisable, miroir Task 4) —
    //    chemin serveur canonique (UPLOADS_DIR + stored_path, miroir worker).
    let client = AiClient::from_settings(ged);
    let image = match stored_path.as_deref() {
        Some(stored) => {
            let full = std::path::Path::new(uploads_dir).join(stored);
            let mime = mime_type.as_deref().unwrap_or("application/octet-stream");
            crate::extraction::first_page_image(&full.to_string_lossy(), mime).await
        }
        None => None,
    };
    let Some(body) = vision_chat(
        &client,
        META_SYSTEM_PROMPT,
        &prompt,
        image.as_ref(),
        document_id,
        META_MAX_TOKENS,
    )
    .await
    else {
        return false;
    };

    // 4. Parse strict du message assistant.
    let content = body["choices"][0]["message"]["content"].as_str().unwrap_or("");
    let suggestion: MetaSuggestion = match extract_json_object(content)
        .and_then(|j| serde_json::from_str(j).ok())
    {
        Some(s) => s,
        None => {
            warn!("🤖 meta {document_id} : réponse inexploitable : {content}");
            return false;
        }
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
        ("date_debut", parse_date(suggestion.date_debut.as_ref()), "date_debut"),
        ("date_fin", parse_date(suggestion.date_fin.as_ref()), "date_fin"),
    ] {
        let Some(date) = suggested else { continue };
        let sql = format!(
            "UPDATE documents SET {column} = $2, ai_meta_suggested = TRUE, \
             ai_meta_keys = ai_meta_keys || to_jsonb(ARRAY['{column}']::text[]), \
             updated_at = NOW() \
             WHERE id = $1 AND {column} IS NULL"
        );
        match sqlx::query(&sql).bind(document_id).bind(date).execute(pool).await {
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
    // `ai_meta_keys` (design 2026-11-30) : concaténation dans le MÊME
    // UPDATE gardé (atomicité gratuite — une garde qui rate ne marque pas).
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
            let serialized = serde_json::to_string(&Value::Object(merged))
                .unwrap_or_default();
            let marked = serde_json::to_string(&Value::Array(
                written_keys.iter().map(|k| Value::String(k.clone())).collect(),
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

    // 6. Effets RGPD + Meili (au moins un champ écrit) — miroir v1.
    if wrote {
        if let Err(err) = recompute_for_document(pool, document_id).await {
            error!("🤖 meta {document_id} : recalcul rétention : {err}");
        }
        let sync_job_id = uuid::Uuid::new_v4().to_string();
        if let Err(err) = sqlx::query(
            "INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')",
        )
        .bind(&sync_job_id)
        .bind(document_id)
        .execute(pool)
        .await
        {
            error!("🤖 meta {document_id} : enqueue sync : {err}");
        }
        info!("🤖 meta : suggestions appliquées pour {document_id}");
    }
    wrote
}

/// Trace un événement IA (best-effort : échec → `warn!`, jamais bloquant —
/// même sémantique que le reste de l'IA). Consumé par
pub async fn record_event(pool: &sqlx::PgPool, document_id: &str, event: &str, type_code: Option<&str>) {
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
