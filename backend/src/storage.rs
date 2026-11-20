// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Stockage confiné des documents (Task 4, plan 2026-11-20-ged-am) —
//! spec GED §3 (arborescence `{kind}/{person_id}/{type_code}/{doc_id}_{filename}`
//! sous `UPLOADS_DIR`) et §8 (confinement anti-traversée, même modèle que
//! `StorageManager` socle).
//!
//! Règles de sécurité (Review Focus 1 du plan) :
//! - le chemin est TOUJOURS généré serveur : aucune entrée utilisateur n'est
//!   concaténée telle quelle dans un path — `person_id`/`type_code`/`doc_id`
//!   sont validés strictement (alnum + dash), le nom de fichier passe par
//!   [`sanitize_filename`] (jamais de `/` ni de `..`) ;
//! - [`build_stored_path`] re-vérifie le confinement par canonicalisation :
//!   tout résultat sortant de la base → [`StorageError::PathEscape`] ;
//! - [`write_document`] crée les répertoires parents, [`delete_document`]
//!   est idempotent (absent = OK) ;
//! - [`sha256_hex`] alimente la colonne `sha256 CHAR(64)` (integrité,
//!   spec §8). Consommé par Task 7 (upload/download documents).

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

/// Construit le chemin serveur complet d'un document :
/// `base/{kind}/{person_id}/{type_code}/{doc_id}_{sanitize(original)}`.
///
/// Défensif (spec §8) : `kind` doit valoir `client`, `salarie` — ou
/// `general`, arbo des documents sans fiche (Task 7 : `person_id="none"`,
/// cohérence fixée et pinée par test) — sinon
/// [`StorageError::InvalidFilename`] ; `person_id`/`type_code`/`doc_id`
/// doivent être alnum+dash non vides, sinon [`StorageError::PathEscape`]
/// (tout composant malformé est traité comme une tentative d'évasion) ;
/// enfin le résultat canonique doit rester sous la base canonique — sinon
/// [`StorageError::PathEscape`]. Le nom original n'entre JAMAIS brut :
/// il passe par [`sanitize_filename`].
pub fn build_stored_path(
    base: &Path,
    kind: &str,
    person_id: &str,
    type_code: &str,
    original: &str,
    doc_id: &str,
) -> Result<PathBuf, StorageError> {
    if kind != "client" && kind != "salarie" && kind != "general" {
        return Err(StorageError::InvalidFilename);
    }
    for (label, value) in [
        ("person_id", person_id),
        ("type_code", type_code),
        ("doc_id", doc_id),
    ] {
        if !is_safe_component(value) {
            tracing::warn!("⛔ Composant {label} invalide refusé (confinement)");
            return Err(StorageError::PathEscape);
        }
    }

    let filename = sanitize_filename(original);
    let full = base
        .join(kind)
        .join(person_id)
        .join(type_code)
        .join(format!("{doc_id}_{filename}"));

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
/// (`base/{kind}/{person_id}/{type_code}/` n'existe pas au premier dépôt).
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

    #[test]
    fn stored_path_stays_under_base() {
        let base = std::env::temp_dir().join("ged-storage-unit");
        let path = build_stored_path(&base, "client", "p1", "contrat", "x.pdf", "d1")
            .expect("chemin valide");
        assert!(path.starts_with(&base));
        assert!(build_stored_path(&base, "client", "../p", "contrat", "x.pdf", "d1").is_err());
    }

    /// Documents généraux (Task 7) : kind `general` + person_id `none` —
    /// arbo `{base}/general/none/{type_code}/{doc_id}_{filename}`, toujours
    /// confinée (cohérence fixée une fois, pinée ici).
    #[test]
    fn stored_path_accepts_general_kind() {
        let base = std::env::temp_dir().join("ged-storage-unit-general");
        let path = build_stored_path(&base, "general", "none", "contrat", "info.pdf", "d9")
            .expect("kind general accepté");
        assert_eq!(
            path,
            base.join("general").join("none").join("contrat").join("d9_info.pdf")
        );
        assert!(path.starts_with(&base));
        // kind inconnu (hors client/salarie/general) toujours refusé.
        assert!(build_stored_path(&base, "admin", "none", "contrat", "x.pdf", "d1").is_err());
    }
}
