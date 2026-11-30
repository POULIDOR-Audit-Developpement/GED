import { useState } from 'react'
import { useApiMutation, useAuth } from '@poulidor/hub-socle'
import { downloadDocumentFile } from '../lib/download.js'

// Actions par ligne sur un document : télécharger, archiver/désarchiver,
// supprimer (soft), réessayer l'indexation (v2 Task 9 — POST /reindex sur
// les documents search_status='failed', manager+ : bouton gated canWrite
// côté vues), ouvrir la boîte d'édition / (Task 12) de partage. Hook partagé
// par DocumentsView et DeadlinesView (une seule implémentation des
// mutations, invalidation identique).
//
// Invalidation : ['documents'] (listes v1 + recherche v2 ['documents',
// 'search', …] — préfixe commun, y compris les documents rattachés à une
// identité depuis la suppression des fiches, Task 9) et ['document'] /
// ['document-versions'] (détail + chaîne de versions v2 — Review E : ces
// clés ne matchent AUCUN préfixe précédent, le panneau Versions ouvert
// restait périmé après mutation). État immuable partout.
const INVALIDATE_KEYS = [['documents'], ['document'], ['document-versions']]

export function useDocumentActions({ onInfo } = {}) {
  const { authFetch } = useAuth()
  const [editDoc, setEditDoc] = useState(null)
  const [deleteDoc, setDeleteDoc] = useState(null)
  const [shareDoc, setShareDoc] = useState(null)
  const [actionError, setActionError] = useState(null)

  const statusMutation = useApiMutation({
    endpoint: ({ id, status }) => `/api/documents/${id}/status`,
    method: 'PATCH',
    invalidateKeys: INVALIDATE_KEYS,
  })
  const deleteMutation = useApiMutation({
    endpoint: ({ id }) => `/api/documents/${id}`,
    method: 'DELETE',
    invalidateKeys: INVALIDATE_KEYS,
  })
  const reindexMutation = useApiMutation({
    endpoint: ({ id }) => `/api/documents/${id}/reindex`,
    method: 'POST',
    invalidateKeys: INVALIDATE_KEYS,
  })
  // Détection IA manuelle (POST /analyze, manager+) : le backend planifie le
  // bon job selon l'état du document — `classify` sans type, `meta` sinon
  // (jamais de re-classification). Fire-and-forget : le résultat (type posé,
  // champs enrichis) arrive via l'invalidation ['documents'] + le suivi
  // « IA en direct » (watched côté vue, armé AU SUCCÈS seulement — un 409
  // IA off/down doit rester un message d'action, pas un badge mensonger).
  const analyzeMutation = useApiMutation({
    endpoint: ({ id }) => `/api/documents/${id}/analyze`,
    method: 'POST',
    invalidateKeys: INVALIDATE_KEYS,
  })

  const download = async (doc) => {
    setActionError(null)
    try {
      await downloadDocumentFile(authFetch, doc)
    } catch (error) {
      setActionError(error)
    }
  }

  const toggleStatus = (doc) => {
    setActionError(null)
    statusMutation.mutate({
      id: doc.id,
      status: doc.status === 'actif' ? 'archive' : 'actif',
    })
  }

  const remove = (doc) => {
    setActionError(null)
    deleteMutation.mutate(
      { id: doc.id },
      { onSettled: () => setDeleteDoc(null) },
    )
  }

  // Réessai d'indexation d'un document 'failed' (v2 Task 9) — le worker
  // re-planifie extract+sync ; le badge repasse par « Indexation… » au
  // refetch, aucune modale (ruling 4).
  const reindex = (doc) => {
    setActionError(null)
    reindexMutation.mutate({ id: doc.id })
  }

  // Détection IA manuelle (design bouton « Détecter par l'IA » des actions).
  // `onSuccess` = hook du suivi « IA en direct » : la vue y inscrit le
  // document dans `watched` (badge d'étape + polling 2 s) UNE FOIS la
  // planification confirmée — jamais en cas d'échec (erreur affichée).
  const analyze = (doc, { onSuccess } = {}) => {
    setActionError(null)
    analyzeMutation.mutate({ id: doc.id }, { onSuccess })
  }

  // Task 12 branchera ShareFtDialog sur shareDoc ; en attendant on peut
  // fournir onInfo pour afficher un message « bientôt disponible ».
  const share = (doc) => {
    if (onInfo) onInfo(doc)
    else setShareDoc(doc)
  }

  return {
    editDoc,
    openEdit: setEditDoc,
    closeEdit: () => setEditDoc(null),
    deleteDoc,
    askDelete: setDeleteDoc,
    cancelDelete: () => setDeleteDoc(null),
    shareDoc,
    openShare: setShareDoc,
    closeShare: () => setShareDoc(null),
    download,
    toggleStatus,
    remove,
    reindex,
    reindexPending: reindexMutation.isPending,
    analyze,
    analyzePending: analyzeMutation.isPending,
    share,
    pending: statusMutation.isPending || deleteMutation.isPending,
    error:
      actionError ||
      statusMutation.error ||
      deleteMutation.error ||
      reindexMutation.error ||
      analyzeMutation.error,
    clearError: () => setActionError(null),
  }
}
