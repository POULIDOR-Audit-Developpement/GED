// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Stockage confiné des documents (Task 4 plan v1, Task 2 plan v2
//! 2026-11-22) — spec GED §8 (confinement anti-traversée, même modèle que
//! `StorageManager` socle) et spec v2 §4 (nommage UUID pur partitionné :
//! `{kind}/{person_id}/{type_code}/{YYYY}/{MM}/{doc_id}.{ext}` sous
//! `UPLOADS_DIR`).
//!
//! Règles de sécurité (Review Focus 1 du plan) :
//! - le chemin est TOUJOURS généré serveur : aucune entrée utilisateur n'est
//!   concaténée telle quelle dans un path — `person_id`/`type_code`/`doc_id`
//!   (et l'extension) sont validés strictement (alnum + dash), le nom
//!   original n'entre plus dans le chemin (seul [`safe_extension`] survit,
//!   figé en `[a-z0-9]` ≤ 8 car.) ;
//! - [`build_stored_path`] re-vérifie le confinement par canonicalisation :
//!   tout résultat sortant de la base → [`StorageError::PathEscape`] ;
//! - [`write_document`] crée les répertoires parents (jusqu'à `{MM}/`),
//!   [`delete_document`] est idempotent (absent = OK) ;
//! - [`sha256_hex`] alimente la colonne `sha256 CHAR(64)` (integrité,
//!   spec §8) ;
//! - [`sanitize_filename`] reste pub pour le fallback Content-Disposition du
//!   download. Les fichiers v1 (`{doc_id}_{filename}`) restent lisibles sans
//!   migration : `stored_path` en base reste la source de vérité du
//!   download. Consommé par les routes documents.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------
// Erreurs
// ---------------------------------------------------------------------------

/// Erreurs du module stockage (signatures exactes du plan Task 4).
#[derive(Debug)]
pub enum StorageError {
    /// Nom de fichier ou composant métier inacceptable (ex. `kind` hors
    /// `{client, salarie}`).
    InvalidFilename,
    /// Tentative de sortie du répertoire de stockage (traversée, composant
    /// invalide, canonicalisation hors base) — refus défensif.
    PathEscape,
    /// Erreur système d'E/S (création de répertoires, écriture, suppression).
    Io(String),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageError::InvalidFilename => write!(f, "Nom de fichier invalide"),
            StorageError::PathEscape => {
                write!(f, "Chemin hors du répertoire de stockage (confinement)")
            }
            StorageError::Io(detail) => write!(f, "Erreur stockage : {detail}"),
        }
    }
}

impl std::error::Error for StorageError {}

// ---------------------------------------------------------------------------
// sanitize_filename — nom affichable/stockable, jamais dangereux
// ---------------------------------------------------------------------------

/// Nettoie un nom de fichier fourni par l'utilisateur : garde uniquement
/// `[A-Za-z0-9._-]` (le reste → `_`), collapse les `_` ET les `.` consécutifs
/// (aucun `..` ne peut survivre — double extension piégée comprise), et
/// retombe sur `"document"` si le résultat est vide/dégénéré (`.`). Le
/// résultat ne contient JAMAIS `/`, `\` ni `..` (piné par test_storage).
pub fn sanitize_filename(name: &str) -> String {
    let filtered: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();

    // Collapse des `.` puis des `_` consécutifs : `..` → `.`, `__` → `_`
    // (les deux passes en un seul parcours d'état).
    let mut out = String::with_capacity(filtered.len());
    let mut prev_dot = false;
    let mut prev_underscore = false;
    for c in filtered.chars() {
        match c {
            '.' => {
                if !prev_dot {
                    out.push(c);
                }
                prev_dot = true;
                prev_underscore = false;
            }
            '_' => {
                if !prev_underscore {
                    out.push(c);
                }
                prev_underscore = true;
                prev_dot = false;
            }
            _ => {
                out.push(c);
                prev_dot = false;
                prev_underscore = false;
            }
        }
    }

    // Vide, réduit à un seul `.` (impossible à créer sur POSIX) ou composé
    // uniquement de séparateurs remplacés (aucun caractère utile conservé)
    // → fallback "document" (contrat « refuse/vide » du plan Task 4).
    if out.is_empty() || out == "." || out.chars().all(|c| c == '_') {
        "document".to_string()
    } else {
        out
    }
}

// ---------------------------------------------------------------------------
// safe_extension — extension sûre du nommage UUID pur
// ---------------------------------------------------------------------------

/// Extension « sûre » d'un nom original, pour le nommage UUID pur (spec v2
/// §4 : `{doc_id}.{ext}`) : partie après le DERNIER `.`, minuscule, filtrée
/// `[a-z0-9]`, au plus 8 caractères. Vide/dégénérée → `"bin"` : aucun point,
/// point final, dotfile (`.hidden` — la partie avant le dernier point est
/// vide, traiter tout le nom comme extension serait absurde) ou caractères
/// utiles insuffisants. Le nom original n'entre JAMAIS dans le chemin.
pub fn safe_extension(original: &str) -> String {
    let ext = match original.rsplit_once('.') {
        // Dotfile (".hidden") : rien avant le dernier point → fallback.
        Some((stem, ext)) if !stem.is_empty() => ext,
        _ => return "bin".to_string(),
    };
    let filtered: String = ext
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    if filtered.is_empty() || filtered.len() > 8 {
        "bin".to_string()
    } else {
        filtered
    }
}

// ---------------------------------------------------------------------------
// build_stored_path — chemin serveur, confiné, déterministe
// ---------------------------------------------------------------------------

/// Composant d'id strictement sûr : alnum ASCII + dash, non vide (défensif —
/// ces composants viennent de la base ou du body, jamais du filesystem).
fn is_safe_component(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Canonicalise le plus profond ancêtre EXISTANT de `path` et y ré-accroche
/// les composants restants (légaux : validés en amont). Permet de vérifier le
/// confinement même quand la base (ou ses sous-dossiers) n'existe pas encore.
fn canonical_ancestor(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() {
            break;
        }
        if let Ok(canon) = fs::canonicalize(ancestor) {
            let mut result = canon;
            if let Ok(suffix) = path.strip_prefix(ancestor) {
                for component in suffix.components() {
                    result.push(component);
                }
            }
            return result;
        }
    }
    path.to_path_buf()
}

/// Construit le chemin serveur complet d'un document (nommage UUID pur,
/// spec v2 §4) :
/// `base/{kind}/{person_id}/{type_code}/{YYYY}/{MM}/{doc_id}.{ext}` —
/// partition année/mois du dépôt (`on_date`, `%Y` zéro-pad 4, `%m` pad 2),
/// nom = id serveur + extension sûre [`safe_extension`]. Les validations de
/// confinement v1 sont conservées à l'identique.
///
/// Défensif (spec §8) : `kind` doit valoir `client`, `salarie` — ou
/// `general`, arbo des documents sans fiche (`person_id="none"`,
/// cohérence fixée et pinée par test) — sinon
/// [`StorageError::InvalidFilename`] ; `person_id`/`type_code`/`doc_id`
/// doivent être alnum+dash non vides — l'extension aussi (l'appelant
/// contractuel est [`safe_extension`], mais toute valeur hors alnum est
/// traitée comme une tentative d'évasion) — sinon
/// [`StorageError::PathEscape`] ; enfin le résultat canonique doit rester
/// sous la base canonique — sinon [`StorageError::PathEscape`].
pub fn build_stored_path(
    base: &Path,
    kind: &str,
    person_id: &str,
    type_code: &str,
    doc_id: &str,
    ext: &str,
    on_date: chrono::NaiveDate,
) -> Result<PathBuf, StorageError> {
    if kind != "client" && kind != "salarie" && kind != "general" {
        return Err(StorageError::InvalidFilename);
    }
    for (label, value) in [
        ("person_id", person_id),
        ("type_code", type_code),
        ("doc_id", doc_id),
        ("ext", ext),
    ] {
        if !is_safe_component(value) {
            tracing::warn!("⛔ Composant {label} invalide refusé (confinement)");
            return Err(StorageError::PathEscape);
        }
    }

    // %Y zero-pad 4, %m zero-pad 2 (chrono) — partition {YYYY}/{MM}/.
    let full = base
        .join(kind)
        .join(person_id)
        .join(type_code)
        .join(on_date.format("%Y/%m").to_string())
        .join(format!("{doc_id}.{ext}"));

    // Confinement final : le résultat canonique doit rester sous la base
    // canonique (ceinture + bretelles — les composants sont déjà validés).
    let canon_base = canonical_ancestor(base);
    let canon_full = canonical_ancestor(&full);
    if !canon_full.starts_with(&canon_base) {
        return Err(StorageError::PathEscape);
    }
    Ok(full)
}

// ---------------------------------------------------------------------------
// Écriture / suppression / empreinte
// ---------------------------------------------------------------------------

/// Écrit les octets du document à `full`, en créant les répertoires parents
/// (`base/{kind}/{person_id}/{type_code}/{YYYY}/{MM}/` n'existe pas au
/// premier dépôt).
pub fn write_document(full: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|err| StorageError::Io(err.to_string()))?;
    }
    fs::write(full, bytes).map_err(|err| StorageError::Io(err.to_string()))
}

/// Supprime le fichier — idempotent : absent = OK (purge best-effort Task 7,
/// le fichier peut déjà avoir disparu du volume hôte).
pub fn delete_document(full: &Path) -> Result<(), StorageError> {
    if !full.exists() {
        return Ok(());
    }
    fs::remove_file(full).map_err(|err| StorageError::Io(err.to_string()))
}

/// Empreinte SHA-256 hexadécimale minuscule (64 caractères — `CHAR(64)` en
/// base, spec §8 : intégrité vérifiable).
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

// ---------------------------------------------------------------------------
// Tests unitaires internes (miroir des pins d'intégration)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_collapses_and_falls_back() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "._._etc_passwd");
        assert_eq!(sanitize_filename(""), "document");
        assert_eq!(sanitize_filename("///"), "document");
        assert!(!sanitize_filename("a..b").contains(".."));
    }

    /// Extension sûre (nommage UUID pur) : dernier point, minuscule,
    /// `[a-z0-9]` seul, ≤ 8 caractères, fallback `"bin"` sinon.
    #[test]
    fn safe_extension_filters_and_falls_back() {
        assert_eq!(safe_extension("Contrat Dupont (2026).PDF"), "pdf");
        assert_eq!(safe_extension("arch.tar.gz"), "gz");
        assert_eq!(safe_extension(".hidden"), "bin");
        assert_eq!(safe_extension("sans_point"), "bin");
        assert_eq!(safe_extension("a.très_long.extension_xxxxxxxxx"), "bin");
        assert_eq!(safe_extension("photo.J#G"), "jg", "caractères hors [a-z0-9] filtrés");
    }

    #[test]
    fn stored_path_stays_under_base() {
        let base = std::env::temp_dir().join("ged-storage-unit");
        let d = chrono::NaiveDate::from_ymd_opt(2026, 11, 15).expect("date");
        let path = build_stored_path(&base, "client", "p1", "contrat", "d1", "pdf", d)
            .expect("chemin valide");
        assert!(path.starts_with(&base));
        assert!(
            build_stored_path(&base, "client", "../p", "contrat", "d1", "pdf", d).is_err()
        );
    }

    /// Documents généraux (Task 7) : kind `general` + person_id `none` —
    /// arbo `{base}/general/none/{type_code}/{YYYY}/{MM}/{doc_id}.{ext}`,
    /// toujours confinée (cohérence fixée une fois, pinée ici — pin miroir
    /// test_storage : `2026/11/d9.pdf`).
    #[test]
    fn stored_path_accepts_general_kind() {
        let base = std::env::temp_dir().join("ged-storage-unit-general");
        let d = chrono::NaiveDate::from_ymd_opt(2026, 11, 15).expect("date");
        let path = build_stored_path(&base, "general", "none", "contrat", "d9", "pdf", d)
            .expect("kind general accepté");
        assert_eq!(
            path,
            base.join("general")
                .join("none")
                .join("contrat")
                .join("2026/11")
                .join("d9.pdf")
        );
        assert!(path.starts_with(&base));
        // kind inconnu (hors client/salarie/general) toujours refusé.
        assert!(
            build_stored_path(&base, "admin", "none", "contrat", "d1", "pdf", d).is_err()
        );
    }
}
