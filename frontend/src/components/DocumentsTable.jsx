import { Fragment, useEffect, useRef, useState } from 'react'
import { Archive, Check, Download, FileText, History, MoreHorizontal, Pencil, RotateCw, Send, Sparkles, Tag, Trash2 } from 'lucide-react'
import { useApiMutation } from '@poulidor/hub-socle'
import { formatBytes, formatDate, daysUntil, isOverdue, isRetentionWarning } from '../lib/format.js'
import { isViewableDocument } from '../lib/pdf.js'
import MetaChips from './MetaChips.jsx'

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
  const { canWrite, onVersions, onToggleStatus, onShare, onDelete, onDownload, onEdit, onAnalyze } = handlers
  const entries = []
  // Mode compact (viewer) : Télécharger et Modifier rejoignent le menu en
  // tête — plus de boutons inline dans la ligne (retour utilisateur 30/11).
  if (onDownload) {
    entries.push({ Icon: Download, label: 'Télécharger', onClick: () => onDownload(doc) })
  }
  if (canWrite && onEdit) {
    entries.push({ Icon: Pencil, label: 'Modifier', onClick: () => onEdit(doc) })
  }
  if (canWrite && onAnalyze) {
    entries.push({
      Icon: Sparkles,
      // Détection IA manuelle : libellé par ÉTAT du document — sans type,
      // classification doc-ia (métadonnées en cascade côté worker) ; déjà
      // typé, relance des métadonnées SEULEMENT (le type humain/IA n'est
      // jamais remplacé — garde v1). L'endpoint planifie le bon job.
      label: doc.type_id ? 'Relancer les métadonnées IA' : 'Détecter par l\'IA',
      onClick: () => onAnalyze(doc),
    })
  }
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
function ActionsMenu({ entries, label = 'Autres actions', title = 'Autres actions' }) {
  const [open, setOpen] = useState(false)
  const [pos, setPos] = useState(null)
  const anchorRef = useRef(null)

  const toggle = () => {
    // Position FIXE viewport (même pattern que le menu contextuel clic droit,
    // plus bas) calculée à l'ouverture : le popover est rendu dans le
    // conteneur de table `overflow-x: auto`, qui clippait le menu en
    // `absolute` (retour utilisateur 13/12 : menu « … » coupé + ascenseur
    // parasite). Ouverture vers le bas, bascule au-dessus du bouton si le
    // bas de viewport est trop court ; clamp horizontal 8px.
    if (!open && anchorRef.current) {
      const rect = anchorRef.current.getBoundingClientRect()
      const height = entries.length * 36 + 8
      let top = rect.bottom + 4
      if (top + height > window.innerHeight - 8) top = Math.max(8, rect.top - height - 4)
      setPos({ top, left: Math.max(8, Math.min(rect.right - 240, window.innerWidth - 248)) })
    }
    setOpen((value) => !value)
  }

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
        title={title}
        onClick={toggle}
      >
        <MoreHorizontal size={14} />
      </button>
      {open && pos && (
        <div
          className="ged-actions-menu-popover"
          role="menu"
          style={{ position: 'fixed', top: pos.top, left: pos.left, right: 'auto' }}
        >
          {entries.map((entry) => (
            <MenuItem
              key={entry.label}
              Icon={entry.Icon}
              label={entry.label}
              danger={entry.danger}
              onClick={() => {
                setOpen(false)
                entry.onClick()
              }}
            />
          ))}
        </div>
      )}
    </div>
  )
}

/// Item de menu (menu « … » ET menu contextuel clic droit — même style).
function MenuItem({ Icon, label, danger = false, onClick }) {
  return (
    <button
      type="button"
      role="menuitem"
      className={`hub-button hub-button--sm ged-actions-menu-item${danger ? ' ged-actions-menu-item--danger' : ''}`}
      onClick={onClick}
    >
      {Icon && <Icon size={14} className="hub-icon" aria-hidden="true" />}
      {label}
    </button>
  )
}

/// Badge d'étape du worker (IA en direct) : 3 points animés seuls
/// (opacité uniquement — charte perf parc). Retour utilisateur 01/12 :
/// les en-têtes de colonnes portent déjà l'info → plus de libellé visible ;
/// il subsiste en `title` (survol) et `aria-label` (lecteurs d'écran).
/// Deux emplacements (design 2026-12-01-ia-live-badge, choix Visual
/// Companion) : colonne Type en phase `extract` (il remplace « Sans type ») ;
/// colonne Métadonnées en phase `meta` (tête des étiquettes, via `leading`
/// de MetaChips).
function AiWork({ label }) {
  return (
    <span
      className="ged-ai-work"
      role="status"
      aria-live="polite"
      title={label}
      aria-label={label}
    >
      <i aria-hidden="true" />
      <i aria-hidden="true" />
      <i aria-hidden="true" />
    </span>
  )
}

/// Menu contextuel CLIC DROIT (Task 10, design 2026-11-29-ged-corrections-
/// ia-liste) — mêmes entrées que le menu « … » (menuEntries) + deux
/// raccourcis en tête : « Modifier le type » (RETYPE rapide : PUT type_id
/// immédiat, types permis pour le kind effectif — la règle types↔identités
/// reste intacte) et « Modifier les métadonnées » (dialogue d'édition ancré
/// via `onEditMetadata`). Position FIXE au curseur (clamp viewport),
/// fermeture mousedown-extérieur / Échap ; le menu natif n'est empêché QUE
/// sur les lignes (ailleurs, clic droit navigateur).
function ContextMenu({ x, y, doc, types, entries, onEditMetadata, onClose }) {
  const [mode, setMode] = useState('root')
  const anchorRef = useRef(null)
  const retype = useApiMutation({
    endpoint: ({ id }) => `/api/documents/${id}`,
    method: 'PUT',
    invalidateKeys: [['documents'], ['document'], ['document-versions']],
  })

  useEffect(() => {
    const onPointer = (event) => {
      if (!anchorRef.current?.contains(event.target)) onClose()
    }
    const onKey = (event) => {
      if (event.key === 'Escape') onClose()
    }
    document.addEventListener('mousedown', onPointer)
    document.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onPointer)
      document.removeEventListener('keydown', onKey)
    }
  }, [onClose])

  // Kind EFFECTIF porté par le document (cohérence types↔identités —
  // général → types « tous » uniquement, miroir upload/édition).
  const kind = doc.extKind ?? doc.ext_kind ?? null
  const allowedTypes = types.filter(
    (type) =>
      type.actif && (!kind || type.applies_to === 'both' || type.applies_to === kind),
  )
  const top = Math.min(y, Math.max(8, window.innerHeight - 80 - entries.length * 36))
  const left = Math.min(x, Math.max(8, window.innerWidth - 280))

  const retypeTo = (typeId) => {
    // Fermeture au SUCCÈS seulement (review finale, fix Important) : une
    // 422/403 (ex. type hors domaine habilité) doit rester AFFICHÉE dans
    // le sous-menu — `onSettled` fermait le menu avant tout rendu d'erreur.
    retype.mutate(
      { id: doc.id, body: { type_id: typeId } },
      { onSuccess: () => onClose() },
    )
  }

  return (
    <div
      ref={anchorRef}
      className="ged-actions-menu-popover"
      role="menu"
      style={{ left, top, position: 'fixed' }}
    >
      {mode === 'root' ? (
        <>
          {types.length > 0 && (
            <MenuItem Icon={Pencil} label="Modifier le type" onClick={() => setMode('type')} />
          )}
          {onEditMetadata && (
            <MenuItem
              Icon={Tag}
              label="Modifier les métadonnées"
              onClick={() => {
                onClose()
                onEditMetadata(doc)
              }}
            />
          )}
          {entries.length > 0 && (
            <div
              style={{
                height: 1,
                background: 'var(--hub-color-border)',
                margin: 'var(--hub-space-1) var(--hub-space-2)',
              }}
              aria-hidden="true"
            />
          )}
          {entries.map((entry) => (
            <MenuItem
              key={entry.label}
              Icon={entry.Icon}
              label={entry.label}
              danger={entry.danger}
              onClick={() => {
                onClose()
                entry.onClick()
              }}
            />
          ))}
        </>
      ) : (
        <>
          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 'var(--hub-space-2)',
              padding: 'var(--hub-space-1) var(--hub-space-2)',
              color: 'var(--hub-color-muted)',
              fontSize: 'var(--hub-font-size-xs)',
              fontWeight: 'var(--hub-font-weight-semibold)',
              textTransform: 'uppercase',
            }}
          >
            Type du document
            <button
              type="button"
              className="hub-button hub-button-secondary hub-button--sm"
              aria-label="Retour"
              onClick={() => setMode('root')}
            >
              ←
            </button>
          </div>
          {retype.error && (
            <div
              className="hub-alert hub-alert-danger"
              role="alert"
              style={{ margin: 'var(--hub-space-1)', fontSize: 'var(--hub-font-size-xs)' }}
            >
              {retype.error.message}
            </div>
          )}
          <MenuItem
            label="Sans type"
            onClick={() => retypeTo(null)}
            danger={false}
          />
          {allowedTypes.map((type) => (
            <MenuItem
              key={type.id}
              Icon={type.id === (doc.type_id ?? undefined) ? Check : undefined}
              label={`${type.libelle} (${type.applies_to === 'both' ? 'tous' : kind === 'client' && type.applies_to === 'client' ? 'clients' : type.applies_to === 'salarie' ? 'salariés' : 'tous'})`}
              onClick={() => retypeTo(type.id)}
            />
          ))}
        </>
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
  onAnalyze,
  reindexPending = false,
  processing = new Map(),
  aiFailedIds = undefined,
  types = [],
  onEditMetadata = null,
  compact = false,
}) {
  const items = Array.isArray(documents) ? documents : []
  // Menu contextuel clic droit (Task 10) : {x, y, doc} | null.
  const [contextMenu, setContextMenu] = useState(null)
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
            <th className="ged-col-document">Document</th>
            <th className="ged-col-type">Type</th>
            <th>Métadonnées</th>
            <th className="ged-col-echeance">Échéance</th>            <th className="ged-col-retention">Rétention</th>
            <th className="ged-col-statut">Statut</th>
            <th className="ged-col-indexation">Indexation</th>
            <th className="ged-col-actions">Actions</th>
          </tr>
        </thead>
        <tbody>
          {items.map((doc) => {
            const overdue = isOverdue(doc.date_fin)
            const days = daysUntil(doc.date_fin)
            // IA en direct : phase du document surveillé ('extract'|'meta'),
            // null = repos (lib/aiLive — calcul DocumentsView).
            const phase = processing.get(doc.id) ?? null
            const personLabel =
              (doc.personName || doc.person_name || '').trim()
            const openDoc = () => {
              if (onView && isViewableDocument(doc)) onView(doc)
              else onOpen?.(doc)
            }
            const entries = compact
              ? menuEntries(doc, {
                  canWrite,
                  onAnalyze,
                  onVersions,
                  onToggleStatus,
                  onShare,
                  onDelete,
                  onDownload: onDownload ? () => onDownload(doc) : undefined,
                  onEdit: onEdit ? () => onEdit(doc) : undefined,
                })
              : menuEntries(doc, { canWrite, onAnalyze, onVersions, onToggleStatus, onShare, onDelete })
            return (
              <tr
                key={doc.id}
                className={`ged-doc-row${overdue ? ' ged-row-overdue' : ''}`}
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
                onContextMenu={(event) => {
                  // Menu contextuel (Task 10) : manager+ uniquement, menu
                  // natif empêché UNIQUEMENT ici (le clic droit ailleurs
                  // reste celui du navigateur — Review Focus 5).
                  if (!canWrite) return
                  if (event.target.closest('button, a, input, select, textarea')) return
                  event.preventDefault()
                  setContextMenu({ x: event.clientX, y: event.clientY, doc })
                }}
                style={{ cursor: onView || onOpen ? 'pointer' : undefined }}
              >
                <td className="ged-col-document">
                  <div className="ged-doc-title" style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>{doc.titre}</div>
                  <div className="ged-doc-sub" style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-xs)' }}>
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
                  {/* v3 Task 6 : type nullable — étiquette « Sans type » quand null.
                      Design 2026-11-30-refonte-vues-ged : indicateur IA discret
                      (survol : « Type proposé par l'IA » ; toute modification
                      humaine du type fait tomber aiSuggested côté API) et les
                      métadonnées (MetaChips) vivent dans leur colonne dédiée.
                      Design 2026-12-14-type-meta-mini-fiche : l'indicateur IA
                      devient l'icône Sparkles (motif « ✦ IA » du panneau
                      viewer, plus de dot rond). IA en direct (designs
                      2026-11-30 puis 2026-12-01-ia-live-badge, choix Visual
                      Companion) : le badge d'étape (points animés, libellé au
                      survol — retour 01/12 : les en-têtes de colonnes
                      suffisent) REMPLACE « Sans type » ICI (c'est le type qui
                      se détermine) ; il vit dans la colonne Métadonnées en
                      phase `meta`, à la place des étiquettes. */}
                  <div className="ged-type-cell">
                    {phase === 'extract' ? (
                      <AiWork label="Extraction du texte…" />
                    ) : (
                      <span className="ged-type-line">
                        <span
                          className={`ged-type-chip${doc.type_libelle ? '' : ' ged-type-chip--none'}`}
                          title={doc.aiSuggested && doc.type_libelle
                            ? 'Type proposé par l\'IA — modifiez le type pour valider'
                            : undefined}
                        >
                          <span className="ged-type-chip-label">
                            {doc.type_libelle || 'Sans type'}
                          </span>
                        </span>
                        {doc.aiSuggested && doc.type_libelle && (
                          <span
                            className="ged-ia-spark"
                            title="Type proposé par l'IA — modifiez le type pour valider"
                          >
                            {/* Pas de prop size : .hub-icon force 1rem en CSS,
                                qui prime sur les attributs SVG — la taille
                                réelle (12px) est portée par .ged-ia-spark. */}
                            <Sparkles className="hub-icon" aria-hidden="true" />
                          </span>
                        )}
                      </span>
                    )}
                  </div>
                </td>
                <td className="ged-col-meta">
                  <MetaChips
                    doc={doc}
                    types={types}
                    maxVisible={compact ? 1 : undefined}
                    leading={phase === 'meta' ? <AiWork label="Métadonnées en cours…" /> : null}
                  />
                </td>
                <td className="ged-col-echeance">
                  {doc.date_fin ? (
                    <span style={{ display: 'inline-flex', gap: 'var(--hub-space-2)', alignItems: 'center' }}>
                      {formatDate(doc.date_fin)}
                      {/* Mode compact (viewer) : badges d'alerte retirés — la
                         date seule, densité maximale (retour utilisateur
                         30/11) ; visibles en mode normal et dans le panneau.
                         13/12 : le badge « En retard » est retiré PARTOUT —
                         la ligne entière porte l'alerte (fond rouge doux,
                         `.ged-row-overdue`) ; « J-X » et « Bientôt purgeable »
                         restent (info actionnable, pas de doublon). */}
                      {!compact && !overdue && days !== null && days <= 30 && (
                        <span className="hub-badge hub-badge-warning">J-{days}</span>
                      )}
                    </span>
                  ) : (
                    '—'
                  )}
                </td>
                <td className="ged-col-retention">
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
                <td className="ged-col-statut">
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
                <td className="ged-col-indexation" onClick={(event) => event.stopPropagation()}>
                  {/* Design 2026-12-17 : échec IA visible (dernier event =
                      meta_failed/classify_failed, ticker ai_failed) — badge
                      statique muted, même formulation que le panneau. */}
                  {aiFailedIds?.has(doc.id) && (
                    <span
                      className="hub-badge ged-badge-muted"
                      title="Détection IA indisponible — relancez via « Détecter par l'IA » plus tard"
                    >
                      IA indisponible
                    </span>
                  )}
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
                <td className="ged-col-actions" onClick={(event) => event.stopPropagation()}>
                  <div style={{ display: 'flex', gap: 'var(--hub-space-1)', alignItems: 'center' }}>
                    {/* Mode compact (viewer) : TOUTES les actions dans le menu
                        « … » (Télécharger et Modifier en tête) — une seule
                        icône par ligne (retour utilisateur 30/11). */}
                    {!compact && (
                      <button
                        type="button"
                        className="hub-button hub-button-secondary hub-button--sm"
                        aria-label={`Télécharger ${doc.titre}`}
                        {...actionProps(onDownload ? () => onDownload(doc) : undefined, 'Télécharger')}
                      >
                        <Download size={14} />
                      </button>
                    )}
                    {canWrite && !compact && (
                      <button
                        type="button"
                        className="hub-button hub-button-secondary hub-button--sm"
                        aria-label={`Modifier ${doc.titre}`}
                        {...actionProps(onEdit ? () => onEdit(doc) : undefined, 'Modifier')}
                      >
                        <Pencil size={14} className="hub-icon" aria-hidden="true" />
                      </button>
                    )}
                    {(canWrite || compact) && (
                      <ActionsMenu
                        entries={entries}
                        label={compact ? `Actions pour ${doc.titre}` : `Autres actions pour ${doc.titre}`}
                        title={compact ? 'Actions' : 'Autres actions'}
                      />
                    )}
                  </div>
                </td>
              </tr>
            )
          })}
        </tbody>
      </table>
      {contextMenu && (
        <ContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          doc={contextMenu.doc}
          types={types}
          entries={menuEntries(contextMenu.doc, {
            canWrite,
            onVersions,
            onToggleStatus,
            onShare,
            onDelete,
          })}
          onEditMetadata={onEditMetadata}
          onClose={() => setContextMenu(null)}
        />
      )}
    </div>
  )
}
