// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

// Suggestions IA d'un document (design 2026-12-02-ged-identites-locales,
// Task 6) : lecture GET /api/documents/{id}/suggestions (table
// `ai_suggestions`, USER) + les trois actions de la carte identité —
// - attach(person) : PUT /api/documents/{id} {ext_kind, ext_id} — la purge
//   de la suggestion `identity` est SERVEUR au rattachement (Task 4) ;
// - createAndAttach({kind, nom, prenom, dossierRef}) : POST /api/persons
//   puis le même PUT avec la fiche créée (candidat doc-ia confirmé) ;
// - ignore(kind) : DELETE /api/documents/{id}/suggestions/{kind} (« Ignorer »).
//
// Clé ['documents', documentId, 'suggestions'] (famille hiérarchique du
// plan) : l'invalidation ['documents'] du ticker IA et des éditions existantes
// rafraîchit la carte sans câblage supplémentaire ; chaque action invalide en
// plus ['document'] (singulier — le détail porté au dialogue d'édition suit
// le snapshot ext_*, miroir DocumentEditDialog). PUT/DELETE sont MANAGER
// côté serveur (403 byte-exact sinon) : la carte n'affiche les actions que
// pour manager+ (miroir canWrite de DocumentEditDialog).
import { useApiMutation, useApiQuery } from '@poulidor/hub-socle'

export default function useDocumentSuggestions(documentId) {
  const query = useApiQuery({
    queryKey: ['documents', documentId, 'suggestions'],
    // endpoint toujours défini (useQuery construit l'URL au rendu) ;
    // `enabled: false` sans doc → jamais appelé (miroir useDocumentDetail).
    endpoint: `/api/documents/${documentId ?? '__closed__'}/suggestions`,
    auth: true,
    enabled: Boolean(documentId),
  })

  // Rattachement (match homonyme OU fiche créée) — mêmes invalidations que
  // la sauvegarde du dialogue d'édition (['documents'] + ['document']) :
  // liste, détail et CETTE carte (suggestion purgée serveur) se re-rendent.
  const attach = useApiMutation({
    endpoint: ({ id, body }) => `/api/documents/${id}`,
    method: 'PUT',
    invalidateKeys: [['documents'], ['document']],
  })

  // Création de fiche (candidat doc-ia) — invalidation ['persons'] (admin
  // Personnes, Task 7 + autres recherches en cache).
  const createPerson = useApiMutation({
    endpoint: '/api/persons',
    method: 'POST',
    invalidateKeys: [['persons']],
  })

  // « Ignorer » — la ligne ai_suggestions disparaît, le document est
  // inchangé (aucun rattachement).
  const ignore = useApiMutation({
    endpoint: ({ id, kind }) => `/api/documents/${id}/suggestions/${kind}`,
    method: 'DELETE',
    invalidateKeys: [['documents'], ['document']],
  })

  // POST /api/persons → 201 fiche complète (camelCase) → PUT rattachement.
  // Séquentiel via callbacks (PAS de mutateAsync : aucune promesse rejetée
  // non catchée côté onClick — les erreurs des deux mutations remontent par
  // l'état, exposées ci-dessous en mutationError). Un échec du POST n'attaque
  // jamais le document (onSuccess seulement).
  const createAndAttach = (form) => {
    createPerson.mutate(
      {
        kind: form.kind,
        nom: form.nom,
        prenom: form.prenom,
        dossierRef: form.dossierRef || undefined,
      },
      {
        onSuccess: (created) =>
          attach.mutate({
            id: documentId,
            body: { ext_kind: created.kind, ext_id: created.id },
          }),
      },
    )
  }

  return {
    data: query.data,
    isLoading: query.isLoading,
    error: query.error,
    // Formes .mutate (fire-and-forget) : les erreurs restent dans l'état des
    // mutations (mutationError) — jamais de rejet non géré dans le DOM.
    attach: (person) =>
      attach.mutate({
        id: documentId,
        body: { ext_kind: person.kind, ext_id: person.id },
      }),
    createAndAttach,
    ignore: (kind) => ignore.mutate({ id: documentId, kind }),
    isPending: attach.isPending || createPerson.isPending || ignore.isPending,
    mutationError: attach.error || createPerson.error || ignore.error,
  }
}
