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
const SCAN_TEXT_THRESHOLD: usize = 20;

/// Résultat d'extraction : texte (PDF natif ou scan OCR) ou mime non
/// extractible.
#[derive(Debug)]
pub enum ExtractOutcome {
    Text(String),
    Skipped,
}

/// Extrait le texte d'un document stocké — jamais d'erreur de panic : tout
/// incident (binaire absent, fichier illisible, timeout, code non nul)
/// remonte en `Err(String)` et le worker en fait un retry.
pub async fn extract_text(
    path: &Path,
    mime: &str,
    settings: &GedSettings,
) -> Result<ExtractOutcome, String> {
    let text = match mime {
        "application/pdf" => {
            // PDF natif : pdftotext écrit le texte sur stdout (`-`).
            let direct = run_capture({
                let mut command = tokio::process::Command::new("pdftotext");
                command.arg("-enc").arg("UTF-8").arg(path).arg("-");
                command
            })
            .await?;
            if direct.trim().chars().count() < SCAN_TEXT_THRESHOLD {
                // Heuristique scan : (presque) pas de couche texte → OCR.
                ocr_pdf(path, settings).await?
            } else {
                direct
            }
        }
        image if image.starts_with("image/") => {
            // Image : tesseract direct sur le fichier.
            run_capture({
                let mut command = tokio::process::Command::new("tesseract");
                command.arg(path).arg("-").arg("-l").arg(&settings.ged_ocr_lang);
                command
            })
            .await?
        }
        // Office, archives, vidéos… : pas d'extraction v2.
        _ => return Ok(ExtractOutcome::Skipped),
    };
    Ok(ExtractOutcome::Text(truncate_text(
        &text,
        settings.ged_text_max_bytes,
    )
    .to_string()))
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
            command.arg(&page).arg("-").arg("-l").arg(&settings.ged_ocr_lang);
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

// ---------------------------------------------------------------------------
/// Image de la 1ʳᵉ page d'un document pour les appels IA VISION (Task 4,
/// design 2026-11-29-ged-corrections-ia-liste) :
/// - `application/pdf` : rasterisation basse résolution de la page 1 via
///   `pdftoppm -png -r 100` (poppler, déjà requis pour l'OCR) ;
/// - `image/*` : octets du fichier tels quels (déjà une image) ;
/// - autre mime / échec (pdftoppm absent, PDF corrompu, lecture impossible)
///   → `None` : l'appelant retombe sur le texte seul (best-effort, jamais
///   d'échec de job).
pub async fn first_page_image(storage_path: &str, mime_type: &str) -> Option<(String, Vec<u8>)> {
    if mime_type.starts_with("image/") {
        return tokio::fs::read(storage_path)
            .await
            .ok()
            .map(|bytes| (mime_type.to_string(), bytes));
    }
    if mime_type != "application/pdf" {
        return None;
    }
    let dir = std::env::temp_dir().join(format!(
        "ged-raster-{}",
        uuid::Uuid::new_v4().simple()
    ));
    tokio::fs::create_dir_all(&dir).await.ok()?;
    let output_prefix = dir.join("page");
    // Borne 30 s miroir de [`run_capture`] (review finale, fix Important) :
    // un PDF pathologique (bombe à la décompression) ne doit JAMAIS bloquer
    // le worker — `kill_on_drop` tue le fils au timeout, pas d'orphelin.
    let mut command = tokio::process::Command::new("pdftoppm");
    command
        .args(["-png", "-f", "1", "-l", "1", "-r", "100"])
        .arg(storage_path)
        .arg(&output_prefix)
        .kill_on_drop(true);
    let ran = match tokio::time::timeout(PROCESS_TIMEOUT, command.output()).await {
        // Timeout : cleanup du tmpdir + `None` (fallback texte seul côté
        // appelant — le worker n'attend jamais plus de 30 s le raster).
        Err(_elapsed) => {
            let _ = tokio::fs::remove_dir_all(&dir).await;
            return None;
        }
        Ok(inner) => inner,
    };
    let png = match ran {
        Ok(out) if out.status.success() => {
            // pdftoppm nomme la sortie `page-1.png` (suffixe selon version :
            // jamais supposé, on prend le premier .png du tmpdir).
            let mut entries = tokio::fs::read_dir(&dir).await.ok()?;
            let mut found = None;
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                if path.extension().map(|e| e == "png").unwrap_or(false) {
                    found = tokio::fs::read(&path)
                        .await
                        .ok()
                        .map(|bytes| ("image/png".to_string(), bytes));
                    break;
                }
            }
            found
        }
        _ => None,
    };
    let _ = tokio::fs::remove_dir_all(&dir).await;
    png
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
