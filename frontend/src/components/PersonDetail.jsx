import { useState } from 'react'
import { ArrowLeft, UploadCloud, X } from 'lucide-react'
import { useApiQuery } from '@poulidor/hub-socle'
import { useDocumentActions } from '../hooks/useDocumentActions.js'
import { formatDate, formatDateTime } from '../lib/format.js'
import DocumentActionDialogs from './DocumentActionDialogs.jsx'
import DocumentUpload from './DocumentUpload.jsx'
import DocumentsTable from './DocumentsTable.jsx'
import PersonForm from './PersonForm.jsx'

// Détail d'une fiche (spec §6 : « fiche détail = documents de la personne »).
// GET /api/persons/{id} → { ...Person, documents: [DocumentItem] } — le tri
// date_fin ASC NULLS LAST puis created_at DESC est IMPOSÉ par l'API, la table
// affiche l'ordre reçu (état immuable, jamais de sort en place).
//
// v2 (Task 10, ruling 6) : bloc « Versions » — icône History d'une ligne du
// tableau → GET /api/documents/{id} (aperçu text_content + metadata lecture)
// et GET /api/documents/{id}/versions (chaîne ASC, {items, root_id}) ; liens
// cliquables pour naviguer dans la chaîne, bouton « Ajouter une
// version/avenant » (manager) → DocumentUpload prérempli avec le DERNIER
// maillon en parent.
const STATUS_LABELS = {
  brouillon: 'Brouillon',
  en_attente_signature: 'En attente de signature',
  actif: 'Actif',
  archive: 'Archivé',
}

/// Metadata en lecture (ruling 5 : l'UI reste en strings ; valeurs non
/// triviales affichées en JSON).
function MetadataReadonly({ metadata }) {
  if (!metadata || typeof metadata !== 'object' || Array.isArray(metadata)) return null
  const entries = Object.entries(metadata)
  if (entries.length === 0) return null
  return (
    <dl style={{ margin: 0, display: 'grid', gridTemplateColumns: 'auto 1fr', gap: 'var(--hub-space-1) var(--hub-space-3)' }}>
      {entries.map(([key, value]) => (
        <div key={key} style={{ display: 'contents' }}>
          <dt style={{ color: 'var(--hub-color-muted)', fontWeight: 'var(--hub-font-weight-medium)' }}>{key}</dt>
          <dd style={{ margin: 0, overflowWrap: 'anywhere' }}>
            {typeof value === 'string' ? value : JSON.stringify(value)}
          </dd>
        </div>
      ))}
    </dl>
  )
}

function VersionsPanel({ documentId, canWrite, onSelectVersion, onAddVersion, onClose }) {
  const detailQuery = useApiQuery({
    queryKey: ['document', documentId],
    endpoint: `/api/documents/${documentId}`,
    auth: true,
  })
  const versionsQuery = useApiQuery({
    queryKey: ['document-versions', documentId],
    endpoint: `/api/documents/${documentId}/versions`,
    auth: true,
  })
  const detail = detailQuery.data
  const chain = Array.isArray(versionsQuery.data?.items) ? versionsQuery.data.items : []
  const latest = chain.length > 0 ? chain[chain.length - 1] : null

  return (
    <section className="hub-panel hub-panel--padded">
      <div className="hub-toolbar" style={{ minHeight: 'auto' }}>
        <h2 style={{ fontSize: 'var(--hub-font-size-lg)', margin: 0 }}>Versions</h2>
        {canWrite && (
          <button
            type="button"
            className="hub-button"
            onClick={() => onAddVersion(latest)}
            disabled={!latest}
            title="Déposer une nouvelle version / un avenant chaîné après le dernier maillon"
          >
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
              <UploadCloud size={16} /> Ajouter une version/avenant
            </span>
          </button>
        )}
        <button
          type="button"
          className="hub-button hub-button-secondary hub-button--sm"
          onClick={onClose}
          aria-label="Fermer le bloc versions"
        >
          <X size={14} />
        </button>
      </div>

      {detailQuery.error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          Impossible de charger le document : {detailQuery.error.message}
        </div>
      )}
      {versionsQuery.error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          Impossible de charger la chaîne de versions : {versionsQuery.error.message}
        </div>
      )}

      {versionsQuery.isLoading ? (
        <p style={{ color: 'var(--hub-color-muted)' }}>Chargement de la chaîne de versions…</p>
      ) : (
        <ol style={{ listStyle: 'none', margin: '0 0 var(--hub-space-3)', padding: 0 }}>
          {chain.map((item) => (
            <li key={item.id} style={{ padding: 'var(--hub-space-2) 0', borderBottom: '1px solid var(--hub-color-border)' }}>
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 'var(--hub-space-2)' }}>
                <button
                  type="button"
                  className="hub-search-badge-reset"
                  onClick={() => onSelectVersion(item.id)}
                  aria-current={item.id === documentId ? 'true' : undefined}
                  style={{ fontWeight: item.id === documentId ? 'var(--hub-font-weight-medium)' : undefined }}
                  title="Afficher ce maillon"
                >
                  {item.titre}
                </button>
                {item.id === documentId && (
                  <span className="hub-badge hub-badge--pill">Affiché</span>
                )}
              </div>
              <div style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-xs)' }}>
                {item.filename} · déposé le {formatDateTime(item.created_at)} · {STATUS_LABELS[item.status] ?? item.status}
              </div>
            </li>
          ))}
        </ol>
      )}

      {detailQuery.isLoading ? (
        <p style={{ color: 'var(--hub-color-muted)' }}>Chargement du document…</p>
      ) : detail ? (
        <div className="ged-detail-grid">
          <div>
            <p className="hub-stat-card-label">Fichier</p>
            <p style={{ margin: 0 }}>{detail.filename}</p>
          </div>
          <div>
            <p className="hub-stat-card-label">Statut</p>
            <p style={{ margin: 0 }}>{STATUS_LABELS[detail.status] ?? detail.status}</p>
          </div>
          <div>
            <p className="hub-stat-card-label">Fin de conservation</p>
            <p style={{ margin: 0 }}>{formatDate(detail.retention_until)}</p>
          </div>
          <div style={{ gridColumn: '1 / -1' }}>
            <p className="hub-stat-card-label">Métadonnées</p>
            <MetadataReadonly metadata={detail.metadata} />
            {!detail.metadata && <p style={{ margin: 0, color: 'var(--hub-color-muted)' }}>—</p>}
          </div>
          <div style={{ gridColumn: '1 / -1' }}>
            <p className="hub-stat-card-label">Aperçu du texte (extraction)</p>
            {detail.text_content ? (
              <p
                style={{
                  margin: 0,
                  whiteSpace: 'pre-wrap',
                  maxHeight: 200,
                  overflowY: 'auto',
                  border: '1px solid var(--hub-color-border)',
                  borderRadius: 'var(--radius-hub)',
                  padding: 'var(--hub-space-3)',
                  background: 'var(--hub-color-surface-muted)',
                }}
              >
                {detail.text_content}
              </p>
            ) : (
              <p style={{ margin: 0, color: 'var(--hub-color-muted)' }}>
                Aucun texte extrait pour l'instant (indexation en cours, format non extractible ou extraction en échec).
              </p>
            )}
          </div>
        </div>
      ) : null}
    </section>
  )
}

export default function PersonDetail({ personId, onBack, canWrite }) {
  const [uploadOpen, setUploadOpen] = useState(false)
  const [uploadParent, setUploadParent] = useState(null)
  const [editOpen, setEditOpen] = useState(false)
  const [versionsDocId, setVersionsDocId] = useState(null)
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

  const openUpload = (parent = null) => {
    setUploadParent(parent)
    setUploadOpen(true)
  }
  const closeUpload = () => {
    setUploadOpen(false)
    setUploadParent(null)
  }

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
              <button type="button" className="hub-button" onClick={() => openUpload()}>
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
          onReindex={actions.reindex}
          reindexPending={actions.reindexPending}
          onVersions={(doc) => setVersionsDocId(doc.id)}
        />
      </section>

      {versionsDocId && (
        <VersionsPanel
          documentId={versionsDocId}
          canWrite={canWrite}
          onSelectVersion={setVersionsDocId}
          onAddVersion={(latest) => openUpload(latest)}
          onClose={() => setVersionsDocId(null)}
        />
      )}

      {uploadOpen && (
        <DocumentUpload
          person={person}
          parentDocument={uploadParent}
          types={types}
          onClose={closeUpload}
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
