// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Routeurs métier ged-am — passés en `extra` à
//! [`hub_client::app::create_router`] (routes socle d'abord, métier EN
//! DERNIER, miroir de l'assemblage items du squelette).
//!
//! Task 3 : `ged_router` vide ; enrichi par les Tasks 5-9 :
//! - Task 5 : [`persons`] — réduit en Task 7 (plan 2026-11-22) au seul
//!   `GET /api/persons/lookup` (le CRUD fiches est supprimé) ;
//! - Tasks 6-9 : [`document_types`], [`documents`], [`deadlines`], [`ft_shares`].

use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use axum::Router;
use hub_client::state::AppState;
use serde_json::json;

use crate::settings::GedSettings;

pub mod ai_admin;
pub mod deadlines;
pub mod domain;
pub mod document_types;
pub mod documents;
pub mod ft_shares;
pub mod health;
pub mod persons;
pub mod thresholds_admin;

/// Shape d'erreur `{"detail": "..."}` (convention socle) — définie UNE fois
/// ici et réutilisée par tous les modules routes via `use super::` (les
/// helpers `db_error`, qui loggent le contexte, restent copiés par module :
/// pas de refactor transversal, contrat du plan).
pub fn detail_response(status: StatusCode, detail: String) -> Response {
    (status, Json(json!({ "detail": detail }))).into_response()
}

/// Routeur métier GED — fusion des modules métier (Tasks 5-9 : persons,
/// document_types, documents, deadlines, ft_shares) + admin habilitations
/// domaines (Task 3 v2 : cloisonnement RH / médico-social). Passé en
/// `extra` à [`hub_client::app::create_router`] par main.rs (routes socle
/// d'abord, métier EN DERNIER — miroir de l'assemblage items du squelette).
pub fn ged_router(state: Arc<AppState>, ged: Arc<GedSettings>) -> Router {
    persons::persons_router(state.clone())
        .merge(document_types::document_types_router(state.clone()))
        .merge(documents::documents_router(state.clone(), &ged))
        .merge(deadlines::deadlines_router(state.clone()))
        .merge(ft_shares::ft_shares_router(state.clone()))
        .merge(documents::documents_admin_router(state.clone()))
        .merge(ai_admin::ai_admin_router(state.clone()))
        .merge(health::health_deps_router(state.clone()))
        .merge(domain::admin_domains_router(state.clone()))
        // Seuils de rôles runtime (design 2026-12-02-fiche-personne,
        // Task 1) : GET/PUT admin + lecture authentifiée pour le front.
        .merge(thresholds_admin::thresholds_admin_router(state))
        // Settings GED (Task 7b) : injectés en Extension sur TOUT le
        // sous-arbre métier — les handlers qui les lisent extraisent
        // `Extension<Arc<GedSettings>>` (upload/update/delete/search/
        // admin_reindex/health_deps) ; les autres n'y touchent pas.
        .layer(axum::Extension(ged))
}
