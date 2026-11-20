import { useEffect, useState } from 'react'
import { Search, UploadCloud } from 'lucide-react'
import { useApiQuery } from '@poulidor/hub-socle'
import { useDocumentActions } from '../hooks/useDocumentActions.js'
import BadgeFilter from './BadgeFilter.jsx'
import DocumentActionDialogs from './DocumentActionDialogs.jsx'
import DocumentUpload from './DocumentUpload.jsx'
import DocumentsTable from './DocumentsTable.jsx'
import Pagination from './Pagination.jsx'

// Vue Documents globale (Task 11, spec §6 — cœur d'usage) : liste paginée
// SERVEUR, recherche q (titre/filename/nom personne) + filtres badges
// combinables (type, statut, fiche), actions par ligne (télécharger,
// modifier, archiver/désarchiver, supprimer ; partage FT branché Task 12).
// queryKey hiérarchique ["documents", {…filtres, page}] du plan.
export default function DocumentsView({ canWrite, searchSeed }) {
  const [filters, setFilters] = useState({}) // { q, type_id, status, person_id }
  const [qInput, setQInput] = useState('')
  const [page, setPage] = useState(1)
  const [uploadOpen, setUploadOpen] = useState(false)
  const actions = useDocumentActions()

  // Seed (recherche globale dashboard / lien depuis une fiche ou une
  // échéance) : remplace les filtres et repart à la page 1.
  useEffect(() => {
    if (searchSeed?.nonce === undefined) return
    const seedFilters = searchSeed.filters || {}
    setFilters(seedFilters)
    setQInput(seedFilters.q || '')
    setPage(1)
  }, [searchSeed?.nonce]) // eslint-disable-line react-hooks/exhaustive-deps

  // Recherche q avec anti-rebond (300 ms) — pagination serveur préservée,
  // une requête par saisie stabilisée (perf spec §8).
  const [debouncedQ, setDebouncedQ] = useState('')
  useEffect(() => {
    const timer = setTimeout(() => setDebouncedQ(qInput.trim()), 300)
    return () => clearTimeout(timer)
  }, [qInput])
  useEffect(() => {
    setFilters((previous) => ({ ...previous, q: debouncedQ || undefined }))
    setPage(1)
  }, [debouncedQ])

  const typesQuery = useApiQuery({
    queryKey: ['document-types'],
    endpoint: '/api/document-types',
    auth: true,
  })
  const types = Array.isArray(typesQuery.data) ? typesQuery.data : []

  const listFilters = { ...filters, page }
  const documentsQuery = useApiQuery({
    queryKey: ['documents', listFilters],
    endpoint: '/api/documents',
    params: {
      q: listFilters.q,
      type_id: listFilters.type_id,
      status: listFilters.status,
      person_id: listFilters.person_id,
      page,
      page_size: 20,
    },
    auth: true,
  })

  // Chip fiche : libellé lisible via le cache partagé ['person', id].
  const chipPersonQuery = useApiQuery({
    queryKey: ['person', filters.person_id],
    endpoint: `/api/persons/${filters.person_id}`,
    auth: true,
    enabled: Boolean(filters.person_id),
  })
  const personLabel = chipPersonQuery.data
    ? `${chipPersonQuery.data.nom} ${chipPersonQuery.data.prenom}`
    : undefined

  const changeFilters = (next) => {
    setFilters(next)
    setPage(1)
  }

  const documents = documentsQuery.data?.items ?? []
  const total = documentsQuery.data?.total ?? 0

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-4)' }}>
      <section className="hub-panel hub-panel--padded">
        <div className="hub-toolbar">
          <div className="hub-search-input-wrapper" style={{ maxWidth: 380 }}>
            <span className="hub-search-input-icon" aria-hidden="true">
              <Search size={16} />
            </span>
            <input
              className="hub-input hub-search-input"
              value={qInput}
              onChange={(event) => setQInput(event.target.value)}
              placeholder="Rechercher (titre, fichier, personne)…"
              aria-label="Rechercher un document"
            />
          </div>
          {canWrite && (
            <button type="button" className="hub-button" onClick={() => setUploadOpen(true)}>
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                <UploadCloud size={16} /> Déposer
              </span>
            </button>
          )}
        </div>

        <BadgeFilter
          filters={filters}
          onFiltersChange={changeFilters}
          types={types}
          personLabel={personLabel}
        />

        {actions.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            {actions.error.message}
          </div>
        )}
        {documentsQuery.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            Impossible de charger les documents : {documentsQuery.error.message}
          </div>
        )}

        {documentsQuery.isLoading ? (
          <p style={{ color: 'var(--hub-color-muted)' }}>Chargement des documents…</p>
        ) : (
          <>
            <DocumentsTable
              documents={documents}
              canWrite={canWrite}
              emptyLabel="Aucun document"
              onDownload={actions.download}
              onEdit={actions.openEdit}
              onToggleStatus={actions.toggleStatus}
              onDelete={actions.askDelete}
              onShare={actions.share}
            />
            <Pagination page={page} pageSize={20} total={total} onPage={setPage} />
          </>
        )}
      </section>

      {uploadOpen && (
        <DocumentUpload
          types={types}
          onClose={() => setUploadOpen(false)}
        />
      )}

      <DocumentActionDialogs actions={actions} types={types} />
    </div>
  )
}
