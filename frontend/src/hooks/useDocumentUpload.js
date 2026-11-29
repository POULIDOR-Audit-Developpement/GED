import { useCallback, useState } from 'react'
import { useQueryClient } from '@tanstack/react-query'
import { useAuth, useConfig } from '@poulidor/hub-socle'
import { formatApiError } from '@poulidor/hub-socle'

// Upload multipart POST /api/documents — Task 11.
//
// DÉCISION DOCUMENTÉE (plan Task 11 : « useApiMutation OU fetch direct pour
// le multipart si le hook impose JSON — suivre les conventions du socle ») :
// `useApiMutation` du socle sérialise le body avec JSON.stringify et pose
// Content-Type: application/json — un FormData passerait en "{}". L'upload
// passe donc par un fetch direct qui REPRODUIT les conventions du socle
// (useApiQuery/useApiMutation) : Bearer depuis useAuth, retry 401 via
// refreshAccessToken, erreurs normalisées par formatApiError.
//
// XHR (et non fetch) pour la progression réelle : xhr.upload.onprogress
// alimente une barre d'état CSS (largeur %, aucune animation décorative).
export function useDocumentUpload({ invalidateKeys = [] } = {}) {
  const config = useConfig()
  const { token, refreshAccessToken } = useAuth()
  const queryClient = useQueryClient()
  const [uploading, setUploading] = useState(false)
  const [progress, setProgress] = useState(0)

  // Review E : les clés de détail/chaîne versions v2 (['document', id],
  // ['document-versions', id]) ne matchent aucun préfixe appelant — un
  // panneau Versions ouvert pendant un dépôt d'avenant restait périmé.
  // Toujours invalidées en plus des clés de l'appelant.
  const allInvalidateKeys = [...invalidateKeys, ['document'], ['document-versions']]

  const upload = useCallback(
    async ({ files, fields = {} }) => {
      if (!Array.isArray(files) || files.length === 0) {
        throw new Error('Sélectionnez au moins un fichier.')
      }
      if (!token) throw new Error('Connexion requise.')

      // Parties nommées `files` (contrat backend Task 7) + champs texte ;
      // les valeurs vides sont omises (dates/notes optionnelles). v2
      // (Task 10) : `parent_document_id` (chaînage de version) et
      // `metadata` (objet → part JSON string, validée côté serveur) — le
      // multipart transporte TOUT en texte, un objet est sérialisé.
      const formData = new FormData()
      for (const file of files) formData.append('files', file)
      for (const [key, value] of Object.entries(fields)) {
        if (value === undefined || value === null || value === '') continue
        formData.append(key, typeof value === 'object' ? JSON.stringify(value) : value)
      }

      const send = (bearer) =>
        new Promise((resolve, reject) => {
          const xhr = new XMLHttpRequest()
          xhr.open('POST', `${config.apiUrl}/api/documents`)
          xhr.setRequestHeader('Authorization', `Bearer ${bearer}`)
          xhr.upload.onprogress = (event) => {
            if (event.lengthComputable) {
              setProgress(Math.round((event.loaded / event.total) * 100))
            }
          }
          xhr.onload = () => resolve(xhr)
          xhr.onerror = () => reject(new Error('Erreur réseau pendant l’envoi.'))
          xhr.send(formData)
        })

      setUploading(true)
      setProgress(0)
      try {
        let xhr = await send(token)
        // Même mécanique de rafraîchissement que les hooks socle (401 →
        // refresh → retry une fois, token relu du localStorage).
        if (xhr.status === 401) {
          const refreshed = await refreshAccessToken()
          if (refreshed) {
            const newToken = localStorage.getItem(
              config.storageKeys?.accessToken || 'hub_token',
            )
            xhr = await send(newToken)
          }
        }

        let body = null
        try {
          body = JSON.parse(xhr.responseText)
        } catch {
          body = null
        }
        if (xhr.status < 200 || xhr.status >= 300) {
          throw new Error(formatApiError(body?.detail, `Erreur ${xhr.status}`))
        }

        // 201 = enveloppe {items, skipped} (dépôt en masse, design
        // 2026-11-29-ged-upload-bulk) : retourner le body BRUT — le
        // composant consomme items (créés) ET skipped (doublons ignorés).
        for (const key of allInvalidateKeys) {
          queryClient.invalidateQueries({ queryKey: key })
        }
        return body
      } finally {
        setUploading(false)
        setProgress(0)
      }
    },
    [config.apiUrl, config.storageKeys?.accessToken, allInvalidateKeys, queryClient, refreshAccessToken, token],
  )

  return { upload, uploading, progress }
}
