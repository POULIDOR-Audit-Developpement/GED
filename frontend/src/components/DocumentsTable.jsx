import { Fragment, useEffect, useRef, useState } from 'react'
import { Archive, Bot, Download, FileText, History, MoreHorizontal, Pencil, RotateCw, Send, Trash2 } from 'lucide-react'
import { formatBytes, formatDate, daysUntil, isOverdue, isRetentionWarning } from '../lib/format.js'
import { isViewableDocument } from '../lib/pdf.js'

// Rendu sûr de l'extrait de recherche (snippet Meili, Task 1 viewer PDF) :
// split sur les seules balises littérales <mark>/</mark> produites par
// Meili — jamais dangerouslySetInnerHTML, le texte reste échappé par
// React (Review Focus 4). Les occurrences balisées portent la classe
// HUBCSS `hub-highlight-mark` (fond jaune token).
function renderSnippet(snippet) {
  return snippet.split(/<\/?mark>/).map((part, index) =>
    index % 2 === 1
      ? <mark key={index} className="hub-highlight-mark">{part}</mark>
      : <Fragment key={index}>{part}</Fragment>,
  )
}

// Tableau des documents — shape DocumentItem du backend (identité externe
// embarquée ext_kind/ext_id/extNom/extPrenom + personName concaténé, Task 5
// plan 2026-11-22-ged-identities-ged-am ; stored_path jamais exposé).
// Réutilisée par DocumentsView (liste v1 OU hits /documents/search) et
// DeadlinesView.
//
// LISTE COMPACTE (Task 9, design 2026-11-29-ged-corrections-ia-liste) :
// - clic sur la LIGNE = visualiser (`onView` si visualisable, sinon
//   `onOpen` — « Voir dans les documents » de DeadlinesView) ; clavier
//   Enter/Espace ; `stopPropagation` + garde `closest('button, …')` pour
//   qu'un clic d'action n'ouvre PAS le viewer (Review Focus 5) ;
// - les DEUX boutons « œil » disparaissent (redondants avec le clic-ligne) ;
// - actions compactes : Télécharger + Modifier (canWrite) inline, le reste
//   dans un menu « … » en popover SANS lib (fermeture clic-extérieur/Échap) ;
// - colonnes 9 → 7 : « Taille » et « Déposé » fusionnées dans le
//   sous-titre de la cellule Document — plus d'ascenseur horizontal.
//
// v2 (Task 9) : colonne « Rétention » (date + badge warning « bientôt
// purgeable », calcul CLIENT via isRetentionWarning, ruling 2) et colonne
// « Indexation » (search_status : pending « Indexation… » neutre, failed
// rouge + bouton « réessayer » manager+ → POST /api/documents/{id}/reindex,
// skipped « Non texte », indexed rien — ruling 4). Les hits Meilisearch
// n'embarquent pas tous les champs v1 (person_name en snake_case, pas
// size_bytes/uploaded_by/type_id) : affichage et actions tolérants — le
// type_id manquant est résolu côté vue avant ouverture du dialogue d'édition.
// v2 (Task 10) : action `onVersions` (icône History) optionnelle — l'entrée
// avenant vivait dans PersonDetail (supprimé, Task 9 plan 2026-11-22-ged-
// identities-ged-am) ; la prop reste branchable par une vue future.

/// Entrées du menu « … » (Task 9) — centralisées ICI et réutilisées par le
/// menu contextuel clic droit (Task 10) : une seule liste, même ordre.
/// `canWrite` gate les écritures ; les handlers absents disparaissent
/// (désactivés = « bientôt disponible » historique conservé pour les deux
/// boutons primaires uniquement).
export function menuEntries(doc, handlers) {
  const { canWrite, onVersions, onToggleStatus, onShare, onDelete } = handlers
  const entries = []
  if (canWrite && onVersions) {
    entries.push({ Icon: History, label: 'Versions / avenants', onClick: () => onVersions(doc) })
  }
  if (canWrite && onToggleStatus) {
    entries.push({
      Icon: Archive,
      label: doc.status === 'actif' ? 'Archiver' : 'Désarchiver',
      onClick: () => onToggleStatus(doc),
    })
  }
  if (canWrite && onShare) {
    entries.push({ Icon: Send, label: 'Envoyer via FileTransfert', onClick: () => onShare(doc) })
  }
  if (canWrite && onDelete) {
    entries.push({ Icon: Trash2, label: 'Supprimer', danger: true, onClick: () => onDelete(doc) })
  }
  return entries
}

/// Popover du menu « … » — sans lib : état local, fermeture clic-extérieur
/// (mousedown) et Échap, tokens HUBCSS (styles dans styles/index.css).
function ActionsMenu({ entries, label = 'Autres actions' }) {
  const [open, setOpen] = useState(false)
  const anchorRef = useRef(null)

  useEffect(() => {
    if (!open) return undefined
    const onPointer = (event) => {
      if (!anchorRef.current?.contains(event.target)) setOpen(false)
    }
    const onKey = (event) => {
      if (event.key === 'Escape') setOpen(false)
    }
    document.addEventListener('mousedown', onPointer)
    document.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onPointer)
      document.removeEventListener('keydown', onKey)
    }
  }, [open])

  if (entries.length === 0) return null
  return (
    <div className="ged-actions-menu-anchor" ref={anchorRef}>
      <button
        type="button"
        className="hub-button hub-button-secondary hub-button--sm"
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        title="Autres actions"
        onClick={() => setOpen((value) => !value)}
      >
        <MoreHorizontal size={14} />
      </button>
      {open && (
        <div className="ged-actions-menu-popover" role="menu">
          {entries.map((entry) => (
            <button
              key={entry.label}
              type="button"
              role="menuitem"
              className={`hub-button hub-button--sm ged-actions-menu-item${entry.danger ? ' ged-actions-menu-item--danger' : ''}`}
              onClick={() => {
                setOpen(false)
                entry.onClick()
              }}
            >
              <entry.Icon size={14} className="hub-icon" aria-hidden="true" />
              {entry.label}
            </button>
          ))}
        </div>
      )}
    </div>
  )
}

export default function DocumentsTable({
  documents,
  canWrite = false,
  emptyLabel = 'Aucun document',
  onOpen,
  onView,
  onVersions,
  onDownload,
  onEdit,
  onToggleStatus,
  onDelete,
  onShare,
  onReindex,
  reindexPending = false,
}) {
  const items = Array.isArray(documents) ? documents : []
  if (items.length === 0) {
    return (
      <div className="hub-empty-state">
        <div className="hub-empty-state-icon" aria-hidden="true">
          <FileText size={24} strokeWidth={1.5} />
        </div>
        <div>
          <p className="hub-empty-state-title">{emptyLabel}</p>
          <p className="hub-empty-state-description">
            Les documents déposés apparaîtront ici.
          </p>
        </div>
      </div>
    )
  }

  const actionProps = (handler, label) =>
    handler ? { onClick: handler, title: label } : { disabled: true, title: 'Bientôt disponible' }

  return (
    <div style={{ overflowX: 'auto' }}>
      <table className="hub-table hub-table--compact">
        <thead>
          <tr>
            <th>Document</th>
            <th>Type</th>
            <th>Échéance</th>
            <th>Rétention</th>
            <th>Statut</th>
            <th>Indexation</th>
            <th>Actions</th>
          </tr>
        </thead>
        <tbody>
          {items.map((doc) => {
            const overdue = isOverdue(doc.date_fin)
            const days = daysUntil(doc.date_fin)
            const personLabel =
              (doc.personName || doc.person_name || '').trim()
            const openDoc = () => {
              if (onView && isViewableDocument(doc)) onView(doc)
              else onOpen?.(doc)
            }
            const entries = menuEntries(doc, { canWrite, onVersions, onToggleStatus, onShare, onDelete })
            return (
              <tr
                key={doc.id}
                className="ged-doc-row"
                tabIndex={0}
                title="Cliquer pour visualiser"
                onClick={(event) => {
                  // Les boutons de la ligne (actions, réessayer indexation)
                  // ne déclenchent PAS l'ouverture du viewer (Review Focus 5).
                  if (event.target.closest('button, a, input, select, textarea')) return
                  openDoc()
                }}
                onKeyDown={(event) => {
                  if (event.target !== event.currentTarget) return
                  if (event.key === 'Enter' || event.key === ' ') {
                    event.preventDefault()
                    openDoc()
                  }
                }}
                style={{ cursor: onView || onOpen ? 'pointer' : undefined }}
              >
                <td>
                  <div style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>{doc.titre}</div>
                  <div style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-xs)' }}>
                    {[
                      personLabel || 'Document général',
                      doc.filename,
                      typeof doc.size_bytes === 'number' ? formatBytes(doc.size_bytes) : null,
                      doc.uploaded_by || null,
                      formatDate(doc.created_at),
                    ]
                      .filter(Boolean)
                      .join(' · ')}
                  </div>
                  {typeof doc.snippet === 'string' && doc.snippet.length > 0 && (
                    <div className="ged-snippet">{renderSnippet(doc.snippet)}</div>
                  )}
                </td>
                <td>
                  {/* v3 Task 6 : type nullable — badge « Sans type » quand null.
                      IA v1 : icône Bot quand le type a été posé par la
                      classification (title explicatif ; toute modification
                      humaine du type fait tomber aiSuggested côté API). */}
                  <span
                    className="hub-badge hub-badge--pill"
                    title={doc.aiSuggested && doc.type_libelle
                      ? 'Type proposé par l\'IA — modifiez le type pour valider'
                      : undefined}
                  >
                    {doc.type_libelle || 'Sans type'}
                    {doc.aiSuggested && doc.type_libelle && (
                      <Bot size={14} className="hub-icon" aria-hidden="true" />
                    )}
                  </span>
                </td>
                <td>
                  {doc.date_fin ? (
                    <span style={{ display: 'inline-flex', gap: 'var(--hub-space-2)', alignItems: 'center' }}>
                      {formatDate(doc.date_fin)}
                      {overdue && (
                        <span className="hub-badge hub-badge-danger">En retard</span>
                      )}
                      {!overdue && days !== null && days <= 30 && (
                        <span className="hub-badge hub-badge-warning">J-{days}</span>
                      )}
                    </span>
                  ) : (
                    '—'
                  )}
                </td>
                <td>
                  {doc.retention_until ? (
                    <span style={{ display: 'inline-flex', gap: 'var(--hub-space-2)', alignItems: 'center' }}>
                      {formatDate(doc.retention_until)}
                      {isRetentionWarning(doc.retention_until) && (
                        <span
                          className="hub-badge hub-badge-warning"
                          title="Purge RGPD automatique programmée (≤ 30 jours)"
                        >
                          Bientôt purgeable
                        </span>
                      )}
                    </span>
                  ) : (
                    '—'
                  )}
                </td>
                <td>
                  {doc.status === 'actif' ? (
                    <span className="hub-badge hub-badge-success">Actif</span>
                  ) : doc.status === 'en_attente_signature' ? (
                    <span className="hub-badge">En attente de signature</span>
                  ) : doc.status === 'brouillon' ? (
                    <span className="hub-badge ged-badge-muted">Brouillon</span>
                  ) : (
                    <span className="hub-badge">Archivé</span>
                  )}
                </td>
                <td onClick={(event) => event.stopPropagation()}>
                  {doc.search_status === 'pending' && (
                    <span className="hub-badge ged-badge-muted" title="Extraction du texte en cours">
                      Indexation…
                    </span>
                  )}
                  {doc.search_status === 'skipped' && (
                    <span className="hub-badge ged-badge-muted" title="Format sans texte extractible (ex. scan sans OCR exploitable)">
                      Non texte
                    </span>
                  )}
                  {doc.search_status === 'failed' && (
                    <span style={{ display: 'inline-flex', gap: 'var(--hub-space-1)', alignItems: 'center' }}>
                      <span className="hub-badge hub-badge-danger" title="Extraction du texte impossible">
                        Échec
                      </span>
                      {canWrite && onReindex && (
                        <button
                          type="button"
                          className="hub-button hub-button-secondary hub-button--sm"
                          aria-label={`Réessayer l'indexation de ${doc.titre}`}
                          title="Réessayer l'extraction (réindexation)"
                          onClick={() => onReindex(doc)}
                          disabled={reindexPending}
                        >
                          <RotateCw size={14} />
                        </button>
                      )}
                    </span>
                  )}
                </td>
                <td onClick={(event) => event.stopPropagation()}>
                  <div style={{ display: 'flex', gap: 'var(--hub-space-1)', alignItems: 'center' }}>
                    <button
                      type="button"
                      className="hub-button hub-button-secondary hub-button--sm"
                      aria-label={`Télécharger ${doc.titre}`}
                      {...actionProps(onDownload ? () => onDownload(doc) : undefined, 'Télécharger')}
                    >
                      <Download size={14} />
                    </button>
                    {canWrite && (
                      <button
                        type="button"
                        className="hub-button hub-button-secondary hub-button--sm"
                        aria-label={`Modifier ${doc.titre}`}
                        {...actionProps(onEdit ? () => onEdit(doc) : undefined, 'Modifier')}
                      >
                        <Pencil size={14} />
                      </button>
                    )}
                    {canWrite && (
                      <ActionsMenu entries={entries} label={`Autres actions pour ${doc.titre}`} />
                    )}
                  </div>
                </td>
              </tr>
            )
          })}
        </tbody>
      </table>
    </div>
  )
}
