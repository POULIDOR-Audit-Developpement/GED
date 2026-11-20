import { useState } from 'react'
import { ArrowLeft, UploadCloud } from 'lucide-react'
import { useApiQuery } from '@poulidor/hub-socle'
import { useDocumentActions } from '../hooks/useDocumentActions.js'
import { formatDate } from '../lib/format.js'
import DocumentActionDialogs from './DocumentActionDialogs.jsx'
import DocumentUpload from './DocumentUpload.jsx'
import DocumentsTable from './DocumentsTable.jsx'
import PersonForm from './PersonForm.jsx'

// Détail d'une fiche (spec §6 : « fiche détail = documents de la personne »).
// GET /api/persons/{id} → { ...Person, documents: [DocumentItem] } — le tri
// date_fin ASC NULLS LAST puis created_at DESC est IMPOSÉ par l'API, la table
// affiche l'ordre reçu (état immuable, jamais de sort en place).
//
// Task 11 : bouton dépôt → DocumentUpload prérempli (person_id + kind,
// sélecteur de types filtré), actions documents branchées (téléchargement,
// édition, archivage, suppression ; partage FT branché Task 12).
export default function PersonDetail({ personId, onBack, canWrite }) {
  const [uploadOpen, setUploadOpen] = useState(false)
  const [editOpen, setEditOpen] = useState(false)
  const actions = useDocumentActions()

  const personQuery = useApiQuery({
    queryKey: ['person', personId],
    endpoint: `/api/persons/${personId}`,
    auth: true,
  })
  const typesQuery = useApiQuery({
    queryKey: ['document-types'],
    endpoint: '/api/document-types',
    auth: true,
  })
  const types = Array.isArray(typesQuery.data) ? typesQuery.data : []

  if (personQuery.isLoading) {
    return <p style={{ color: 'var(--hub-color-muted)' }}>Chargement de la fiche…</p>
  }
  if (personQuery.error) {
    return (
      <div className="hub-alert hub-alert-danger" role="alert">
        Impossible de charger la fiche : {personQuery.error.message}
      </div>
    )
  }

  const person = personQuery.data
  const kindLabel = person.kind === 'client' ? 'Client' : 'Salarié'

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-4)' }}>
      <div className="hub-page-header">
        <button
          type="button"
          className="hub-page-header-back"
          onClick={onBack}
          aria-label="Retour aux fiches"
        >
          <ArrowLeft size={18} />
        </button>
        <div className="hub-page-header-heading">
          <div className="hub-page-header-titlerow">
            <h1 className="hub-page-header-title">
              {person.nom} {person.prenom}
            </h1>
            <span className="hub-page-header-badge">
              <span className="hub-badge hub-badge--pill">{kindLabel}</span>
            </span>
            <span className="hub-page-header-badge">
              {person.actif ? (
                <span className="hub-badge hub-badge-success">Active</span>
              ) : (
                <span className="hub-badge">Archivée</span>
              )}
            </span>
          </div>
          <div className="hub-page-header-meta">
            Dossier {person.dossier_ref || '—'} · créée le {formatDate(person.created_at)} · mise à
            jour le {formatDate(person.updated_at)}
          </div>
        </div>
        <div className="hub-page-header-actions">
          {canWrite && (
            <>
              <button type="button" className="hub-button" onClick={() => setUploadOpen(true)}>
                <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                  <UploadCloud size={16} /> Déposer un document
                </span>
              </button>
              <button
                type="button"
                className="hub-button hub-button-secondary"
                onClick={() => setEditOpen(true)}
              >
                Modifier la fiche
              </button>
            </>
          )}
        </div>
      </div>

      {actions.error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          {actions.error.message}
        </div>
      )}

      <section className="hub-panel hub-panel--padded">
        <h2 style={{ fontSize: 'var(--hub-font-size-lg)', margin: 0 }}>Informations</h2>
        <div className="ged-detail-grid">
          <div>
            <p className="hub-stat-card-label">Type de fiche</p>
            <p style={{ margin: 0 }}>{kindLabel}</p>
          </div>
          <div>
            <p className="hub-stat-card-label">Référence dossier</p>
            <p style={{ margin: 0 }}>{person.dossier_ref || '—'}</p>
          </div>
          <div style={{ gridColumn: '1 / -1' }}>
            <p className="hub-stat-card-label">Notes</p>
            <p style={{ margin: 0, whiteSpace: 'pre-wrap' }}>{person.notes || '—'}</p>
          </div>
        </div>
      </section>

      <section className="hub-panel hub-panel--padded">
        <h2 style={{ fontSize: 'var(--hub-font-size-lg)', margin: '0 0 var(--hub-space-3)' }}>
          Documents de la fiche
        </h2>
        <DocumentsTable
          documents={person.documents}
          canWrite={canWrite}
          emptyLabel="Aucun document pour cette fiche"
          onDownload={actions.download}
          onEdit={actions.openEdit}
          onToggleStatus={actions.toggleStatus}
          onDelete={actions.askDelete}
          onShare={actions.share}
        />
      </section>

      {uploadOpen && (
        <DocumentUpload
          person={person}
          types={types}
          onClose={() => setUploadOpen(false)}
        />
      )}

      <DocumentActionDialogs actions={actions} types={types} />

      {editOpen && (
        <PersonForm
          kind={person.kind}
          person={person}
          onClose={() => setEditOpen(false)}
          onSaved={() => setEditOpen(false)}
        />
      )}
    </div>
  )
}
