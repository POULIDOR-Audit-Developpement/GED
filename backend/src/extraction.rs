// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Extraction de texte embarquée (Task 6, plan 2026-11-22-ged-am-v2,
//! spec v2 §6) — poppler/tesseract en PROCESSUS FILS : aucun service
//! externe, aucune dépendance crate, installés par le Dockerfile
//! (`poppler-utils`, `tesseract-ocr`, `tesseract-ocr-fra`).
//!
//! - PDF (`application/pdf`) : `pdftotext -enc UTF-8 <fichier> -` ;
//!   heuristique « scan » : texte trim < 20 caractères → OCR (pdftoppm
//!   rasterise à `ged_ocr_dpi` puis tesseract page par page avec la langue
//!   `ged_ocr_lang`, sorties concaténées) ;
//! - `image/*` : tesseract direct ;
//! - tout autre mime → [`ExtractOutcome::Skipped`] (le worker pose
//!   `search_status='skipped'`) ;
//! - chaque subprocess est borné à 30 s (`tokio::time::timeout`,
//!   `kill_on_drop` tue le fils resté bloqué) et le texte final est tronqué
//!   à `ged_text_max_bytes` (frontière de caractère UTF-8 respectée).
//!
//! Sécurité : invocation SANS shell (arg-list — aucun ingrédient du chemin
//! ou de la config n'est interprété) ; les chemins sont résolus côté worker
//! sous UPLOADS_DIR, jamais reconstruits depuis l'entrée utilisateur.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::settings::GedSettings;

/// Timeout d'UN subprocess d'extraction (30 s, spec v2 §6).
const PROCESS_TIMEOUT: Duration = Duration::from_secs(30);
/// Seuil « PDF natif vs scan » : texte trim en-deçà → tentative d'OCR.
pub const SCAN_TEXT_THRESHOLD: usize = 20;

/// Résultat d'extraction « lecture unique » (design 2026-12-20-lecture-
/// unique) : `Text` = texte local obtenu (PDF numérique) ; `Scan` = document
/// scan-like (pdftotext < seuil, ou `image/*`) → le texte attend viendra de
/// doc-ia (vision) si l'IA est sollicitable, sinon fallback OCR côté
/// worker/jobs IA ; `Skipped` = mime non extractible.
#[derive(Debug)]
pub enum ExtractOutcome {
    Text(String),
    Scan,
    Skipped,
}

/// Extrait le texte d'un document stocké — lecture unique : JAMAIS de
/// tesseract ici. PDF → `pdftotext` seul (≥ [`SCAN_TEXT_THRESHOLD`] car. =
/// `Text`, en-deçà = `Scan`) ; `image/*` → `Scan` (scan-like par nature) ;
/// autres mimes → `Skipped`. Tout incident (binaire absent, fichier
/// illisible, timeout, code non nul) remonte en `Err(String)`.
pub async fn extract_text(
    path: &Path,
    mime: &str,
    settings: &GedSettings,
) -> Result<ExtractOutcome, String> {
    match mime {
        "application/pdf" => {
            // PDF natif : pdftotext écrit le texte sur stdout (`-`).
            // PLUS AUCUN OCR ici (lecture unique) : en-deçà du seuil =
            // scan → le texte viendra de doc-ia, ou fallback
            // [`ocr_fallback`] côté worker/jobs IA.
            let direct = run_capture({
                let mut command = tokio::process::Command::new("pdftotext");
                command.arg("-enc").arg("UTF-8").arg(path).arg("-");
                command
            })
            .await?;
            if direct.trim().chars().count() < SCAN_TEXT_THRESHOLD {
                Ok(ExtractOutcome::Scan)
            } else {
                Ok(ExtractOutcome::Text(
                    truncate_text(&direct, settings.ged_text_max_bytes).to_string(),
                ))
            }
        }
        image if image.starts_with("image/") => {
            // Image : scan-like par nature — texte doc-ia (vision) ou
            // fallback OCR [`ocr_fallback`]. Jamais de tesseract direct ici.
            let _ = settings;
            Ok(ExtractOutcome::Scan)
        }
        // Office, archives, vidéos… : pas d'extraction v2.
        _ => Ok(ExtractOutcome::Skipped),
    }
}

/// Fallback OCR (lecture unique — design 2026-12-20) : l'OCR historique
/// (pdftoppm rasterise à `ged_ocr_dpi` puis tesseract page par page avec la
/// langue `ged_ocr_lang`, sorties concaténées ; tesseract direct pour les
/// `image/*`), appelé UNIQUEMENT par le worker / les jobs IA quand doc-ia
/// ne fournit pas de texte (IA off, opt-out, service muet, texte vide).
pub async fn ocr_fallback(
    path: &Path,
    mime: &str,
    settings: &GedSettings,
) -> Result<String, String> {
    let text = match mime {
        "application/pdf" => ocr_pdf(path, settings).await?,
        image if image.starts_with("image/") => {
            run_capture({
                let mut command = tokio::process::Command::new("tesseract");
                command
                    .arg(path)
                    .arg("-")
                    .arg("-l")
                    .arg(&settings.ged_ocr_lang);
                command
            })
            .await?
        }
        _ => return Err(format!("mime {mime} : pas d'OCR applicable")),
    };
    Ok(truncate_text(&text, settings.ged_text_max_bytes).to_string())
}

/// OCR d'un PDF « scan » : rasterisation `pdftoppm -r {dpi} -png` dans un
/// tempdir PUIS tesseract page par page (tri NUMÉRIQUE du suffixe —
/// `page-10` après `page-2`), sorties concaténées.
async fn ocr_pdf(path: &Path, settings: &GedSettings) -> Result<String, String> {
    let tmp = tempfile::tempdir().map_err(|err| format!("tempdir OCR impossible : {err}"))?;
    let prefix = tmp.path().join("page");
    run_capture({
        let mut command = tokio::process::Command::new("pdftoppm");
        command
            .arg("-r")
            .arg(settings.ged_ocr_dpi.to_string())
            .arg("-png")
            .arg(path)
            .arg(&prefix);
        command
    })
    .await?;

    let mut pages: Vec<(u32, PathBuf)> = Vec::new();
    let entries = std::fs::read_dir(tmp.path())
        .map_err(|err| format!("lecture tempdir OCR impossible : {err}"))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("entrée tempdir OCR illisible : {err}"))?;
        let page = entry.path();
        if page.extension().and_then(|ext| ext.to_str()) == Some("png") {
            let index = page
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.rsplit_once('-'))
                .and_then(|(_, number)| number.parse::<u32>().ok())
                .unwrap_or(0);
            pages.push((index, page));
        }
    }
    pages.sort_by_key(|(index, _)| *index);
    if pages.is_empty() {
        return Err("pdftoppm : aucune page rasterisée".to_string());
    }

    let mut out = String::new();
    for (_, page) in pages {
        let text = run_capture({
            let mut command = tokio::process::Command::new("tesseract");
            command
                .arg(&page)
                .arg("-")
                .arg("-l")
                .arg(&settings.ged_ocr_lang);
            command
        })
        .await?;
        out.push_str(text.trim());
        out.push('\n');
    }
    Ok(out)
}

/// Exécute un subprocess (arg-list, SANS shell) borné à 30 s :
/// `kill_on_drop` fait tuer le fils quand le future est abandonné au
/// timeout (jamais de processus orphelin). Lancement impossible / statut
/// non nul / timeout → `Err(String)` avec la stderr poppler/tesseract —
/// l'appelant ne panic JAMAIS (Review Focus 1).
async fn run_capture(mut command: tokio::process::Command) -> Result<String, String> {
    let program = command.as_std().get_program().to_string_lossy().to_string();
    command.kill_on_drop(true);
    let output = tokio::time::timeout(PROCESS_TIMEOUT, command.output())
        .await
        .map_err(|_| format!("{program} : timeout de 30 s dépassé"))?
        .map_err(|err| format!("{program} : lancement impossible ({err})"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "{program} : code {:?} — {}",
            output.status.code(),
            stderr.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Tronque à `max_bytes` OCTETS en respectant la frontière de caractère
/// UTF-8 (jamais de panic `&str[..n]` sur un octet de continuation). Réf
/// partagée : les producteurs de documents Meilisearch tronquent avec la
/// même fonction (`ged_text_max_bytes`).
pub fn truncate_text(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

// Tests unitaires internes (miroir storage.rs)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_respects_char_boundary() {
        // "é" = 2 octets en UTF-8 : 5 octets tombe en plein caractère.
        let text = "ééééé";
        assert_eq!(truncate_text(text, usize::MAX), text);
        assert_eq!(truncate_text(text, 6), "ééé");
        assert_eq!(truncate_text(text, 5), "éé");
        assert_eq!(truncate_text(text, 1), "");
        assert_eq!(truncate_text(text, 0), "");
        // ASCII simple : coupure sèche au nombre d'octets.
        assert_eq!(truncate_text("abcdefgh", 4), "abcd");
    }
}
