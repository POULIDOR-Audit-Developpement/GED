// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Tests du split « lecture unique » (design 2026-12-20-lecture-unique,
//! Task 1) : `extract_text` ne lance JAMAIS tesseract — pdftotext seul →
//! `Text` (≥ 20 car.) ou `Scan` (< 20 car.), `image/*` → `Scan`, mime
//! non supporté → `Skipped`. Le fallback OCR vit dans
//! [`ged_am::extraction::ocr_fallback`] (appelé par le worker / les jobs
//! IA, pas ici — l'intégration est couverte par test_worker/test_ai_classify).

mod common;

use common::{minimal_pdf, scan_pdf};
use ged_am::extraction::{extract_text, ExtractOutcome};
use ged_am::settings::GedSettings;
use std::path::Path;

fn ged() -> GedSettings {
    GedSettings::defaults()
}

/// PDF numérique (texte ≥ 20 car.) → `Text` — chemin historique inchangé.
#[tokio::test]
async fn text_pdf_yields_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("t.pdf");
    std::fs::write(
        &path,
        minimal_pdf("Numerique doc test contenu 1234567890 AB"),
    )
    .expect("écriture");
    let outcome = extract_text(&path, "application/pdf", &ged())
        .await
        .expect("extraction");
    match outcome {
        ExtractOutcome::Text(text) => {
            assert!(text.contains("Numerique"), "texte extrait : {text}")
        }
        other => panic!("attendu Text, obtenu {other:?}"),
    }
}

/// PDF sans couche texte (scan simulé) → `Scan` — pdftotext exit 0 mais
/// < 20 caractères : PAS d'OCR dans extract (le test ne serait pas rapide
/// et déterministe sinon — l'OCR part en fallback côté worker/jobs IA).
#[tokio::test]
async fn textless_pdf_yields_scan() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("scan.pdf");
    std::fs::write(&path, scan_pdf()).expect("écriture");
    let outcome = extract_text(&path, "application/pdf", &ged())
        .await
        .expect("extraction");
    assert!(
        matches!(outcome, ExtractOutcome::Scan),
        "attendu Scan, obtenu {outcome:?}"
    );
}

/// `image/*` → `Scan` (scan-like par nature — plus de tesseract direct
/// dans extract ; le fallback OCR le couvre en IA-off).
#[tokio::test]
async fn image_yields_scan() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("img.png");
    std::fs::write(&path, b"\x89PNG fake bytes").expect("écriture");
    let outcome = extract_text(&path, "image/png", &ged())
        .await
        .expect("extraction");
    assert!(
        matches!(outcome, ExtractOutcome::Scan),
        "attendu Scan, obtenu {outcome:?}"
    );
}

/// Mime non supporté → `Skipped` (inchangé).
#[tokio::test]
async fn unsupported_yields_skipped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("f.zip");
    std::fs::write(&path, b"PK fake").expect("écriture");
    let outcome = extract_text(&path, "application/zip", &ged())
        .await
        .expect("extraction");
    assert!(matches!(outcome, ExtractOutcome::Skipped));
}

/// Garde : la troncature `ged_text_max_bytes` s'applique toujours au texte
/// (miroir du comportement historique, frontière UTF-8).
#[tokio::test]
async fn text_pdf_truncates_to_max_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("big.pdf");
    let long = "x".repeat(5000);
    std::fs::write(&path, minimal_pdf(&long)).expect("écriture");
    let settings = GedSettings::from_map(&common::map(&[("GED_TEXT_MAX_BYTES", "512")]));
    let outcome = extract_text(&path, "application/pdf", &settings)
        .await
        .expect("extraction");
    match outcome {
        ExtractOutcome::Text(text) => {
            assert!(text.len() <= 512 + 8, "tronqué : {}", text.len())
        }
        other => panic!("attendu Text, obtenu {other:?}"),
    }
}

/// Garde chemins : extract_text accepte un `&Path` sous un répertoire
/// temporaire (aucune reconstruction depuis l'entrée utilisateur — contrats
/// du module).
#[test]
fn scan_pdf_fixture_is_textless() {
    // Sanity du fixture : moins de 20 caractères visibles par pdftotext
    // (synchrone, rapide — le vrai chemin async est couvert ci-dessus).
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("scan.pdf");
    std::fs::write(&path, scan_pdf()).expect("écriture");
    let output = std::process::Command::new("pdftotext")
        .arg("-enc")
        .arg("UTF-8")
        .arg(&path)
        .arg("-")
        .output()
        .expect("pdftotext présent");
    assert!(output.status.success(), "exit 0 requis");
    let chars = String::from_utf8_lossy(&output.stdout).chars().count();
    assert!(chars < 20, "scan simulé < 20 car. : {chars}");
}

/// Garde : Path requis par la signature publique (miroir worker).
#[allow(dead_code)]
fn _path_type_check(_p: &Path) {}
