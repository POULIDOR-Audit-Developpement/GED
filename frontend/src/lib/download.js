// Téléchargement d'un document — GET /api/documents/{id}/download exige le
// Bearer (resource server JWKS) : window.open ne porterait PAS le token et
// renverrait 401. Choix documenté du plan Task 11 (« window.open OU fetch
// blob ») → fetch blob authentifié via authFetch du socle (401 → refresh
// automatique), puis téléchargement local via object URL révoqué.
export async function downloadDocumentFile(authFetch, doc) {
  const response = await authFetch(`/api/documents/${doc.id}/download`)
  if (!response.ok) {
    let detail = `Erreur ${response.status}`
    try {
      const body = await response.json()
      if (body?.detail) detail = typeof body.detail === 'string' ? body.detail : detail
    } catch {
      // corps non JSON : garder le message de statut
    }
    throw new Error(`Téléchargement impossible : ${detail}`)
  }
  const blob = await response.blob()
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = url
  link.download = doc.filename || doc.titre || 'document'
  document.body.appendChild(link)
  link.click()
  link.remove()
  URL.revokeObjectURL(url)
}
