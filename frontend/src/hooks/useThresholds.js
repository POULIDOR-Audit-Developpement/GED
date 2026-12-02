// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

// Seuils de rôles RUNTIME (design 2026-12-02-fiche-personne, Task 3) —
// lecture des valeurs effectives `GET /api/thresholds` (route
// authentifiée VIEWER depuis b6c66ca — lisible même sous seuils abaissés :
// un viewer doit voir les bons boutons si `persons_lookup` passe sous son
// rôle ; option A pinnée côté backend). Le front ne devine JAMAIS un seuil
// (anti-goal spec §2) : les actions gated (Modifier/Désactiver une fiche,
// Déposer pour cette personne) ne s'affichent que si le rôle de
// l'utilisateur passe le seuil courant ; tant que les valeurs ne sont pas
// chargées tout est fail-closed (boutons cachés), et le serveur reste
// l'arbitre — ses 403 s'affichent banalement (banner).
import { useApiQuery } from '@poulidor/hub-socle'

// Hiérarchie des rôles hub (miroir AuthContext.hasMinRole du socle).
const ROLE_LEVELS = { viewer: 1, user: 2, manager: 3, admin: 4 }

/// « Le rôle `role` passe-t-il le seuil `minRole` ? » — même sémantique que
/// hasMinRole du socle. Rôle ou seuil inconnu (chargement, clé inattendue)
/// → false : jamais d'ouverture silencieuse côté client.
export function atLeast(role, minRole) {
  if (!role || !minRole) return false
  const roleLevel = ROLE_LEVELS[role]
  const minLevel = ROLE_LEVELS[minRole]
  if (roleLevel === undefined || minLevel === undefined) return false
  return roleLevel >= minLevel
}

/// Valeurs effectives des 4 seuils — `{persons_lookup, documents_upload,
/// documents_edit, persons_crud}` (gate_name des rôles) ou null pendant le
/// chargement. Cache partagé `['thresholds']` : les vues qui gated des
/// boutons partagent la même requête ; l'écriture admin (ThresholdsAdmin,
/// PUT) invalide cette clé → effet immédiat dans toute l'app.
export default function useThresholds() {
  const query = useApiQuery({
    queryKey: ['thresholds'],
    endpoint: '/api/thresholds',
    auth: true,
  })
  return query.data ?? null
}
