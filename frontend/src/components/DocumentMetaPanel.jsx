// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

// Panneau métadonnées du viewer (design 2026-11-30-ged-meta-panel-
// indexation, Task 5) — lecture seule, sous la prévisualisation :
// - Fiche : titre + dates (les mêmes champs que le job IA `meta`) ;
// - Champs du type : clés de `metadata` dans l'ORDRE du `meta_schema`
//   (libellés du schéma, fallback clé brute hors schéma) ;
// - badge « ✦ IA » par champ quand la clé ∈ `aiMetaKeys` (origine IA) ;
//   l'absence de badge = valeur saisie/modifiée par un humain (code
//   couleur design §12) ;
// - données via useDocumentDetail (GET détail, JAMAIS les hits Meili) ;
//   l'invalidation ['document'] du dialogue d'édition rafraîchit le
//   panneau après sauvegarde (aucun câblage supplémentaire).
// Lecture seule : le bouton Modifier (canWrite côté appelant) rouvre le
// dialogue d'édition EXISTANT ancré « métadonnées » — une seule voie
// d'écriture conservée.

import { Pencil, Sparkles } from 'lucide-react'
import useDocumentDetail from '../hooks/useDocumentDetail.js'
import { formatDate } from '../lib/format.js'

const FICHE_FIELDS = [
  { key: 'titre', label: 'Titre', field: 'titre' },
  { key: 'date_debut', label: 'Date début', field: 'date_debut' },
  { key: 'date_fin', label: 'Date fin', field: 'date_fin' },
]

export default function DocumentMetaPanel({ docId, types = [], onEditMetadata = null }) {
  const detail = useDocumentDetail(docId)

  if (!detail.data) {
    return (
      <aside className="ged-meta-panel" aria-label="Métadonnées du document">
        <div className="ged-meta-panel-head">
          <span className="ged-meta-panel-title">Métadonnées</span>
          {onEditMetadata && (
            <button type="button" className="hub-button hub-button-secondary hub-button--sm" onClick={onEditMetadata}>
              <Pencil size={12} /> Modifier
            </button>
          )}
        </div>
        {detail.isLoading && (
          <p style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
            Chargement des métadonnées…
          </p>
        )}
        {detail.isError && (
          <div className="hub-alert hub-alert-danger" role="alert">Métadonnées indisponibles.</div>
        )}
      </aside>
    )
  }

  const item = detail.data
  // Clés d'origine IA (backfill 010 / écritures du job meta) — Set pour
  // lookup O(1) par ligne.
  const aiKeys = new Set(
    (Array.isArray(item.aiMetaKeys) ? item.aiMetaKeys : []).filter((k) => typeof k === 'string'),
  )
  // Schéma du type : ordre + libellés (types déjà chargés côté DocumentsView).
  const schema = Array.isArray(
    types.find((type) => type.id === item.type_id)?.meta_schema,
  )
    ? types.find((type) => type.id === item.type_id).meta_schema.filter((field) => field?.key)
    : []
  const labels = new Map(schema.map((field) => [field.key, field.label ?? field.key]))

  const metadata = item.metadata && typeof item.metadata === 'object' && !Array.isArray(item.metadata)
    ? item.metadata
    : {}
  // Ordre d'affichage : schéma d'abord (ordre du type), extras ensuite
  // (clés hors schéma posées manuellement — jamais cachées).
  const orderedKeys = [
    ...schema.map((field) => field.key).filter((key) => key in metadata),
    ...Object.keys(metadata).filter((key) => !labels.has(key)),
  ]
  const hasSchema = schema.length > 0
  const typed = Boolean(item.type_id)

  const FieldRow = ({ label, value, isAi }) => (
    <div className="ged-meta-row">
      <span className="ged-meta-key">{label}</span>
      <span className="ged-meta-value">
        {value}
        {isAi && (
          <span
            className="hub-badge ged-ai-badge"
            title="Valeur suggérée par l'IA (jamais écrasée par une nouvelle extraction)"
            style={{ marginLeft: 'var(--hub-space-2)' }}
          >
            <Sparkles size={10} aria-hidden="true" /> IA
          </span>
        )}
      </span>
    </div>
  )

  return (
    <aside className="ged-meta-panel" aria-label="Métadonnées du document">
      <div className="ged-meta-panel-head">
        <span className="ged-meta-panel-title">Métadonnées</span>
        {onEditMetadata && (
          <button type="button" className="hub-button hub-button-secondary hub-button--sm" onClick={onEditMetadata}>
            <Pencil size={12} /> Modifier
          </button>
        )}
      </div>

      <div className="ged-meta-section">Fiche</div>
      {FICHE_FIELDS.map(({ key, label, field }) => (
        <FieldRow
          key={key}
          label={label}
          value={field.startsWith('date') ? (item[field] ? formatDate(item[field]) : '—') : item[field]}
          isAi={aiKeys.has(key)}
        />
      ))}

      <div className="ged-meta-section">Champs du type</div>
      {orderedKeys.length > 0 ? (
        orderedKeys.map((key) => (
          <FieldRow
            key={key}
            label={labels.get(key) ?? key}
            value={String(metadata[key] ?? '')}
            isAi={aiKeys.has(key)}
          />
        ))
      ) : (
        <p style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
          {Object.keys(metadata).length === 0 && !hasSchema
            ? typed
              ? 'Ce type ne définit pas de champs à extraire.'
              : 'Document sans type : aucune métadonnée typée.'
            : 'Aucune métadonnée extraite.'}
        </p>
      )}
    </aside>
  )
}
