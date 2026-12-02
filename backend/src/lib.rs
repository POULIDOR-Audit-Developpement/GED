// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! `ged-am` — GED documents clients et salariés.
//!
//! Lib exposant le routeur métier ([`routes`]) ; le binaire `main.rs`
//! assemble socle + métier (usage piné ruling G4 : register en fond, serve
//! immédiat). App fine générée par INITIALISE v2 `--backend rust` (copie
//! tokenisée du squelette, tests recopiés au fil des tâches).

pub mod ai;
pub mod docia;
pub mod extraction;
pub mod identity;
pub mod meili;
pub mod meta_defaults;
pub mod persons;
pub mod routes;
pub mod settings;
pub mod storage;
pub mod thresholds;
pub mod worker;
