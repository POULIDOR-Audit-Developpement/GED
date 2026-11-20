import { useState } from 'react'
import { useApiMutation, useAuth } from '@poulidor/hub-socle'
import { downloadDocumentFile } from '../lib/download.js'

// Actions par ligne sur un document (Task 11) : télécharger, archiver/
// désarchiver, supprimer (soft), ouvrir la boîte d'édition / (Task 12) de
// partage. Hook partagé par DocumentsView et PersonDetail (une seule
// implémentation des mutations, invalidation identique).
//
// Invalidation : ['documents'] (listes + compteurs dashboard, préfixe) et
// ['person'] (documents de la fiche). État immuable partout.
export function useDocumentActions({ onInfo } = {}) {
  const { authFetch } = useAuth()
  const [editDoc, setEditDoc] = useState(null)
  const [deleteDoc, setDeleteDoc] = useState(null)
  const [shareDoc, setShareDoc] = useState(null)
  const [actionError, setActionError] = useState(null)

  const statusMutation = useApiMutation({
    endpoint: ({ id, status }) => `/api/documents/${id}/status`,
    method: 'PATCH',
    invalidateKeys: [['documents'], ['person']],
  })
  const deleteMutation = useApiMutation({
    endpoint: ({ id }) => `/api/documents/${id}`,
    method: 'DELETE',
    invalidateKeys: [['documents'], ['person']],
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
    share,
    pending: statusMutation.isPending || deleteMutation.isPending,
    error: actionError || statusMutation.error || deleteMutation.error,
    clearError: () => setActionError(null),
  }
}
