// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Sonde stockage — existence, écriture, lecture bornée par dossier déclaré.
//!
//! Cas déclencheur (26/12/2026, app GED de référence) : des fichiers existants
//! en `600` d'un autre UID dans un dossier au bon propriétaire — un test
//! d'écriture seul ne voit rien ; la sonde ouvre un échantillon de fichiers
//! existants. Toute déclaration en échec → `status != ok`, la route
//! `/api/health` répond 503 `degraded` (voir `core.rs`).
//!
//! Parité stricte avec `hub_socle/storage_probe.py` (contrat testé).

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::config::Config;

pub const PROBE_CACHE_TTL_SECS: u64 = 10;
pub const MAX_SAMPLE_FILES: usize = 5;
pub const MAX_WALK_DEPTH: usize = 2;
pub const CANDIDATE_DIRS: &[&str] = &[
    "/app/storage",
    "/app/uploads",
    "/app/data",
    "/app/certs",
    "/app/DATA",
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DirProbe {
    pub path: String,
    pub writable: Option<bool>,
    pub readable: Option<bool>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StorageStatus {
    pub status: String,
    pub detail: Option<String>,
    pub dirs: Vec<DirProbe>,
}

fn norm(path: &str) -> String {
    path.trim().trim_end_matches('/').to_string()
}

pub fn parse_probe_dirs(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let n = norm(part);
        if !n.is_empty() && !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

pub fn declared_dirs(cfg: &Config) -> Vec<PathBuf> {
    let mut out = vec![PathBuf::from(norm(&cfg.uploads_dir))];
    for d in parse_probe_dirs(&cfg.storage_probe_dirs) {
        let p = PathBuf::from(&d);
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// Candidats = chemins **conteneur** : sondés seulement quand l'app tourne
/// dans son conteneur (cwd = /app). Sur un hôte de dev, des /app parasites
/// ne doivent pas dégrader la santé des tests.
pub fn candidate_dirs() -> Vec<PathBuf> {
    match std::env::current_dir() {
        Ok(cwd) if cwd == Path::new("/app") => CANDIDATE_DIRS.iter().map(PathBuf::from).collect(),
        _ => Vec::new(),
    }
}

fn read_sample(path: &Path) -> std::io::Result<()> {
    std::fs::File::open(path)?;
    Ok(())
}

/// Options du montage couvrant `path` (point de montage le plus long de
/// /proc/mounts préfixant le chemin) — vide si introuvable.
fn mount_options(path: &Path) -> String {
    let mounts = match std::fs::read_to_string("/proc/mounts") {
        Ok(s) => s,
        Err(_) => return String::new(),
    };
    let mut best_len = 0usize;
    let mut best_opts = String::new();
    for line in mounts.lines() {
        let mut parts = line.split_whitespace();
        let _dev = parts.next();
        let mp = match parts.next() {
            Some(p) => p,
            None => continue,
        };
        let _fstype = parts.next();
        let opts = match parts.next() {
            Some(o) => o,
            None => continue,
        };
        if path.starts_with(mp) && mp.len() > best_len {
            best_len = mp.len();
            best_opts = opts.to_string();
        }
    }
    best_opts
}

fn mount_is_ro(path: &Path) -> bool {
    mount_options(path).split(',').any(|o| o == "ro")
}

/// Lecture bornée : ≤ MAX_SAMPLE_FILES fichiers réguliers, ≤ MAX_WALK_DEPTH
/// niveaux — `None` si aucun fichier à échantillonner.
fn sample_readable(path: &Path) -> (Option<bool>, Option<String>) {
    let mut readable: Option<bool> = None;
    let mut error: Option<String> = None;
    let mut sampled = 0usize;
    let mut stack = vec![(path.to_path_buf(), 0usize)];
    'outer: while let Some((dir, depth)) = stack.pop() {
        let rd = match std::fs::read_dir(&dir) {
            Ok(r) => r,
            Err(e) => return (Some(false), Some(e.to_string())),
        };
        for entry in rd.flatten() {
            let ft = match entry.file_type() {
                Ok(f) => f,
                Err(_) => continue,
            };
            if ft.is_dir() {
                if depth < MAX_WALK_DEPTH {
                    stack.push((entry.path(), depth + 1));
                }
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            match read_sample(&entry.path()) {
                Ok(_) => {
                    readable = Some(true);
                    sampled += 1;
                }
                Err(e) => {
                    readable = Some(false);
                    error = Some(e.to_string());
                }
            }
            if sampled >= MAX_SAMPLE_FILES || readable == Some(false) {
                break 'outer;
            }
        }
    }
    (readable, error)
}

pub fn probe_dir(path: &Path) -> DirProbe {
    let display = path.display().to_string();
    if !path.is_dir() {
        return DirProbe {
            path: display,
            writable: None,
            readable: None,
            error: Some("absent".into()),
        };
    }
    let ro_declared = mount_is_ro(path);
    // Écriture : fichier temporaire créé puis supprimé (jamais de
    // create_dir_all) — sautée sur un montage DÉCLARÉ read-only (compose
    // rw=False : contrainte déclarée, pas une dérive ; ex. /app/DATA).
    let mut writable: Option<bool> = None;
    let mut write_error: Option<String> = None;
    if !ro_declared {
        match tempfile::Builder::new()
            .prefix(".storage_probe_")
            .tempfile_in(path)
        {
            Ok(f) => {
                drop(f);
                writable = Some(true);
            }
            Err(e) => {
                writable = Some(false);
                write_error = Some(e.to_string());
            }
        }
    }
    if writable == Some(false) {
        return DirProbe {
            path: display,
            writable,
            readable: None,
            error: write_error,
        };
    }
    let (readable, error) = sample_readable(path);
    DirProbe {
        path: display,
        writable,
        readable,
        error: if write_error.is_some() {
            write_error
        } else {
            error
        },
    }
}

pub fn summarize(dirs: Vec<DirProbe>) -> StorageStatus {
    let mut status = "ok".to_string();
    let mut detail: Option<String> = None;
    for d in &dirs {
        if d.error.as_deref() == Some("absent") {
            status = "absent".into();
            detail = Some(format!("{}: absent", d.path));
            break;
        }
        if d.writable == Some(false) {
            status = "unwritable".into();
            detail = Some(format!(
                "{}: {}",
                d.path,
                d.error.clone().unwrap_or_default()
            ));
            break;
        }
        if d.readable == Some(false) {
            status = "unreadable".into();
            detail = Some(format!(
                "{}: {}",
                d.path,
                d.error.clone().unwrap_or_default()
            ));
            break;
        }
    }
    StorageStatus {
        status,
        detail,
        dirs,
    }
}

pub fn probe_storage(cfg: &Config) -> StorageStatus {
    let mut dirs: Vec<DirProbe> = declared_dirs(cfg).iter().map(|d| probe_dir(d)).collect();
    // Candidats dédupliqués contre les déclarés (UPLOADS_DIR = /app/uploads
    // est déjà couvert).
    let declared: Vec<String> = dirs.iter().map(|d| d.path.clone()).collect();
    for cand in candidate_dirs() {
        if cand.is_dir() {
            let display = cand.display().to_string();
            if !declared.contains(&display) {
                dirs.push(probe_dir(&cand));
            }
        }
    }
    summarize(dirs)
}

/// Cache 10 s + journal au premier calcul et à chaque changement de statut.
pub struct StorageProbe {
    cache: Mutex<Option<(Instant, StorageStatus)>>,
    evaluations: AtomicUsize,
}

impl Default for StorageProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageProbe {
    pub fn new() -> Self {
        Self {
            cache: Mutex::new(None),
            evaluations: AtomicUsize::new(0),
        }
    }

    pub fn get(&self, cfg: &Config) -> StorageStatus {
        {
            let guard = self.cache.lock().expect("storage_probe cache");
            if let Some((at, status)) = guard.as_ref() {
                if at.elapsed() < Duration::from_secs(PROBE_CACHE_TTL_SECS) {
                    return status.clone();
                }
            }
        }
        let status = probe_storage(cfg);
        self.evaluations.fetch_add(1, Ordering::Relaxed);
        let status_now = status.status.clone();
        let mut guard = self.cache.lock().expect("storage_probe cache");
        let changed = guard
            .as_ref()
            .map(|(_, prev)| *prev != status)
            .unwrap_or(true);
        *guard = Some((Instant::now(), status.clone()));
        drop(guard);
        if changed {
            if status_now == "ok" {
                tracing::info!("✅ Stockage sain");
            } else {
                tracing::warn!("⚠️ Stockage dégradé : {:?}", status.detail);
            }
        }
        status
    }

    /// Nombre d'évaluations réelles (test du cache).
    #[cfg(test)]
    pub fn evaluations(&self) -> usize {
        self.evaluations.load(Ordering::Relaxed)
    }

    /// Invalide le cache (test du TTL).
    #[cfg(test)]
    pub fn expire(&self) {
        *self.cache.lock().expect("storage_probe cache") = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_probe_dirs_strips_and_splits() {
        assert_eq!(
            parse_probe_dirs(" /a , /b ,, "),
            vec!["/a".to_string(), "/b".to_string()]
        );
        assert!(parse_probe_dirs("").is_empty());
    }

    #[test]
    fn probe_dir_ok() {
        let tmp = tempfile::tempdir().expect("tmp");
        std::fs::write(tmp.path().join("f.txt"), "x").expect("write");
        let r = probe_dir(tmp.path());
        assert_eq!(
            (r.writable, r.readable, r.error.as_deref()),
            (Some(true), Some(true), None)
        );
    }

    #[test]
    fn probe_dir_absent() {
        let r = probe_dir(Path::new("/nonexistent/probe-dir"));
        assert_eq!((r.writable, r.readable), (None, None));
        assert_eq!(r.error.as_deref(), Some("absent"));
    }

    #[test]
    fn summarize_reports_unreadable() {
        let dirs = vec![DirProbe {
            path: "/app/uploads".into(),
            writable: Some(true),
            readable: Some(false),
            error: Some("Permission denied (os error 13)".into()),
        }];
        let st = summarize(dirs);
        assert_eq!(st.status, "unreadable");
        assert!(st.detail.as_deref().unwrap().contains("Permission denied"));
    }

    #[test]
    fn probe_storage_dedup_candidates_vs_declared() {
        let tmp = tempfile::tempdir().expect("tmp");
        let cfg = Config::from_map(
            &[("UPLOADS_DIR".to_string(), tmp.path().display().to_string())]
                .into_iter()
                .collect(),
        );
        let st = probe_storage(&cfg);
        let count = st
            .dirs
            .iter()
            .filter(|d| d.path == tmp.path().display().to_string())
            .count();
        assert_eq!(count, 1);
    }

    #[test]
    fn storage_probe_caches_for_ttl() {
        let tmp = tempfile::tempdir().expect("tmp");
        let cfg = Config::from_map(
            &[("UPLOADS_DIR".to_string(), tmp.path().display().to_string())]
                .into_iter()
                .collect(),
        );
        let probe = StorageProbe::new();
        let first = probe.get(&cfg);
        let _ = probe.get(&cfg);
        assert_eq!(probe.evaluations(), 1);
        probe.expire();
        let _ = probe.get(&cfg);
        assert_eq!(probe.evaluations(), 2);
        assert_eq!(probe.get(&cfg), first);
    }
}
