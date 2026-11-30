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
use serde_json::json;
use tracing::{error, info, warn};

use crate::routes::documents::recompute_for_document;
use crate::settings::GedSettings;

/// Consigne système : réponse STRICTE en JSON, un seul type.
const SYSTEM_PROMPT: &str = "Tu classifies un document GED parmi une liste de types. \
Réponds UNIQUEMENT avec un JSON {\"type_code\": \"<code>\"}, sans aucun autre texte.";

/// Suggestion attendue du modèle — parse strict, tout écart → abandon.
#[derive(Debug, Deserialize)]
struct TypeSuggestion {
    type_code: String,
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

/// Payload chat — contenu utilisateur TEXTE SEUL, ou TABLEAU vision
/// `[texte, image_url data:base64]` quand une image 1ʳᵉ page est fournie
/// (Task 4, design 2026-11-29-ged-corrections-ia-liste).
fn chat_payload(
    model: &str,
    user_prompt: &str,
    image: Option<&(String, Vec<u8>)>,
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
        "max_tokens": 50,
        "messages": [
            {"role": "system", "content": SYSTEM_PROMPT},
            {"role": "user", "content": user_content},
        ],
    })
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
    document_id: &str,
    image: Option<&(String, Vec<u8>)>,
) -> bool {
    // 1. Ligne document : absent / déjà typé / sans texte utile → rien.
    let row = sqlx::query_as::<_, (Option<String>, Option<String>, Option<String>)>(
        "SELECT type_id, ext_kind, text_content FROM documents WHERE id = $1",
    )
    .bind(document_id)
    .fetch_optional(pool)
    .await;
    let (type_id, ext_kind, text) = match row {
        Ok(Some(r)) => r,
        Ok(None) => return false,
        Err(err) => {
            warn!("🤖 IA {document_id} : lecture document : {err}");
            return false;
        }
    };
    if type_id.is_some() || text.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return false;
    }

    // 2. Catalogue actif, filtré par cohérence ext_kind (miroir
    //    `check_coherence` : général → seuls `both`).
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

    // 3. Prompt : liste `code — libellé` + extrait de texte borné.
    let mut list = String::new();
    for (_, code, libelle, _) in &catalogue {
        if allowed.contains_key(code.as_str()) {
            list.push_str(&format!("- {code} — {libelle}\n"));
        }
    }
    let user_prompt = format!(
        "Types possibles :\n{}\n\nTexte du document :\n{}",
        list,
        truncate_bytes(text.as_deref().unwrap_or(""), ged.ged_ai_max_text_bytes),
    );

    // 4. Appel IA (API OpenAI-compatible, déterministe) — image 1ʳᵉ page
    //    jointe quand disponible (Task 4) ; fallback TEXTE SEUL UNIQUEMENT
    //    sur rejet d'image 4xx (modèle texte seul, déploiement non migré) ;
    //    timeout/5xx = arrêt sans retry (Review Focus 4 : pas de double
    //    attente GPU).
    let client = AiClient::from_settings(ged);
    let body = match send_chat(&client, &chat_payload(&client.model, &user_prompt, image)).await {
        ChatReply::Ok(body) => body,
        // Fallback TEXTE SEUL UNIQUEMENT sur rejet d'IMAGE 4xx (modèle
        // texte seul) — 5xx/timeout ne retyent JAMAIS (Review Focus 4).
        ChatReply::Rejected(status) if image.is_some() && status.is_client_error() => {
            warn!(
                "🤖 IA {document_id} : image refusée ({status}) — retry texte seul"
            );
            match send_chat(&client, &chat_payload(&client.model, &user_prompt, None)).await {
                ChatReply::Ok(body) => body,
                ChatReply::Rejected(status) => {
                    warn!("🤖 IA {document_id} : statut {status} (retry) — sans type");
                    return false;
                }
                ChatReply::Error(err) => {
                    warn!("🤖 IA {document_id} : appel (retry) : {err}");
                    return false;
                }
            }
        }
        ChatReply::Rejected(status) => {
            warn!("🤖 IA {document_id} : statut {status}");
            return false;
        }
        ChatReply::Error(err) => {
            warn!("🤖 IA {document_id} : appel : {err}");
            return false;
        }
    };

    // 5. Parse strict du message assistant.
    let content = body["choices"][0]["message"]["content"].as_str().unwrap_or("");
    let suggestion: TypeSuggestion = match extract_json_object(content)
        .and_then(|j| serde_json::from_str(j).ok())
    {
        Some(s) => s,
        None => {
            warn!("🤖 IA {document_id} : réponse inexploitable : {content}");
            return false;
        }
    };

    // 6. Revalidation : le code doit être une clé du catalogue filtré.
    let Some(&type_db_id) = allowed.get(suggestion.type_code.as_str()) else {
        warn!(
            "🤖 IA {document_id} : code hors catalogue : {}",
            suggestion.type_code
        );
        return false;
    };

    // 7. UPDATE gardé (anti-course) + rétention RGPD (identique au typage
    //    manuel — le doc IA-typé doit être purgé comme un doc humain-typé).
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
            // Event `suggested` (dashboard IA) — best-effort (record_event
            // logge lui-même, ne bloque jamais).
            record_event(pool, document_id, "suggested", Some(&suggestion.type_code)).await;
            info!(
                "🤖 IA : type {} proposé pour {document_id}",
                suggestion.type_code
            );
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

/// Trace un événement IA (best-effort : échec → `warn!`, jamais bloquant —
/// même sémantique que le reste de l'IA). Consumé par
/// [`classify_document`] (worker, event `suggested`) et par le PUT
/// documents (events `accepted`/`corrected`/`cleared`).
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
