// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Routeurs métier ged-am — passés en `extra` à
//! [`hub_client::app::create_router`] (routes socle d'abord, métier EN
//! DERNIER, miroir de l'assemblage items du squelette).
//!
//! Task 3 : `ged_router` vide — enrichi par les Tasks 5-9 (persons,
//! document_types, documents, deadlines, ft_shares).

use std::sync::Arc;

use axum::Router;
use hub_client::state::AppState;

/// Routeur métier GED — vide provisoirement (Router::new()).
pub fn ged_router(_state: Arc<AppState>) -> Router {
    Router::new()
}
