// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

// Détail d'un document (GET /api/documents/{id}) pour le panneau
// métadonnées du viewer (design 2026-11-30, Task 5) : les hits Meili ne
// portent NI metadata NI aiMetaKeys — le panneau relit TOUJOURS le détail
// (données fraîches, une seule source de vérité ; cloisonnement domaine
// déjà servi par la route).
//
// Clé ['document', id] (SINGULIER, miroir DocumentEditDialog.jsx:228) :
// les invalidations existantes ['document'] de la sauvegarde du dialogue
// rafraîchissent le panneau automatiquement après édition — aucun
// invalidation nouvelle à câbler.
import { useApiQuery } from '@poulidor/hub-socle'

export default function useDocumentDetail(docId) {
  return useApiQuery({
    queryKey: ['document', docId],
    // endpoint toujours défini (useQuery construit l'URL au rendu) ;
    // `enabled: false` quand pas de doc → jamais appelé.
    endpoint: `/api/documents/${docId ?? '__closed__'}`,
    auth: true,
    enabled: Boolean(docId),
  })
}
