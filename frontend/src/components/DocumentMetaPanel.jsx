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
//   panneau après sauvegarde (aucun câblage supplémentaire) ;
// - carte suggestion d'identité (design 2026-12-02-ged-identites-locales,
//   Task 6, dans le sillage du badge IA live) : suggestion {matches}
//   (homonymes → un bouton par match) ou {candidate} (identité détectée par
//   doc-ia → « Créer et rattacher », formulaire prérempli éditable) ;
//   « Ignorer » supprime la suggestion. Actions manager+ (PUT/DELETE sont
//   MANAGER côté serveur, 403 byte-exact sinon — miroir canWrite du
//   dialogue d'édition) ; un user voit la carte en lecture seule.
// Lecture seule : le bouton Modifier (canWrite côté appelant) rouvre le
// dialogue d'édition EXISTANT ancré « métadonnées » — une seule voie
// d'écriture conservée.

import { useState } from 'react'
import { Check, Pencil, Sparkles, UserRound, X } from 'lucide-react'
import { useAuth } from '@poulidor/hub-socle'
import useDocumentDetail from '../hooks/useDocumentDetail.js'
import useDocumentSuggestions from '../hooks/useDocumentSuggestions.js'
import { formatDate } from '../lib/format.js'

const KIND_LABELS = { client: 'Client', salarie: 'Salarié' }

// Carte suggestion d'identité (Task 6) — rendue dans les DEUX branches du
// panneau (détail chargé ou non) : la suggestion est indépendante du détail.
// Trois cas réels (spec §5.4) : {matches} homonymes → rattachement au clic ;
// {candidate} → création confirmée (formulaire prérempli éditable) ;
// « Ignorer » → DELETE. Aucun état local de succès : chaque action invalide
// ['documents'] + ['document'] — la suggestion purgée côté serveur fait
// disparaître la carte (source de vérité = ai_suggestions).
function IdentitySuggestionCard({ docId }) {
  const suggestions = useDocumentSuggestions(docId)
  const { hasMinRole } = useAuth()
  const canManage = Boolean(hasMinRole?.('manager'))
  // Formulaire « Créer et rattacher » (candidat doc-ia) : null = masqué.
  const [createForm, setCreateForm] = useState(null)

  const list = Array.isArray(suggestions.data) ? suggestions.data : []
  const identity = list.find((entry) => entry?.kind === 'identity')
  if (!identity) return null

  const result = identity.result && typeof identity.result === 'object' ? identity.result : {}
  const matches = Array.isArray(result.matches)
    ? result.matches.filter((match) => match && typeof match.id === 'string')
    : []
  const candidate =
    result.candidate && typeof result.candidate === 'object' ? result.candidate : null

  const submitCreate = (event) => {
    event.preventDefault()
    if (!createForm || suggestions.isPending) return
    suggestions.createAndAttach({
      kind: createForm.kind,
      nom: createForm.nom.trim(),
      prenom: createForm.prenom.trim(),
      dossierRef: createForm.dossierRef.trim(),
    })
  }

  return (
    <div
      style={{
        display: 'flex',
        flexDirection: 'column',
        gap: 'var(--hub-space-2)',
        padding: 'var(--hub-space-3)',
        border: '1px solid var(--hub-color-border)',
        borderRadius: 'var(--radius-hub)',
        marginBottom: 'var(--hub-space-3)',
      }}
    >
      <span
        style={{
          display: 'inline-flex',
          alignItems: 'center',
          gap: 'var(--hub-space-2)',
          fontWeight: 'var(--hub-font-weight-medium)',
        }}
      >
        <UserRound size={16} strokeWidth={1.5} className="hub-icon" aria-hidden="true" />
        {matches.length > 0
          ? 'Plusieurs personnes correspondent'
          : candidate
            ? `Identité détectée : ${[candidate.nom, candidate.prenom].filter(Boolean).join(' ')}`
            : 'Suggestion d’identité'}
      </span>

      {suggestions.error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          Suggestion indisponible : {suggestions.error.message}
        </div>
      )}
      {suggestions.mutationError && (
        <div className="hub-alert hub-alert-danger" role="alert">
          {suggestions.mutationError.message}
        </div>
      )}

      {matches.length > 0 && (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-2)' }}>
          {matches.map((match) => (
            <div
              key={match.id}
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 'var(--hub-space-2)',
                flexWrap: 'wrap',
              }}
            >
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)', flexWrap: 'wrap', minWidth: 0 }}>
                <span className="hub-badge hub-badge--pill">
                  {KIND_LABELS[match.kind] ?? match.kind}
                </span>
                <span>{[match.nom, match.prenom].filter(Boolean).join(' ')}</span>
                {match.dossierRef && (
                  <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
                    Dossier {match.dossierRef}
                  </span>
                )}
              </span>
              {canManage && (
                <button
                  type="button"
                  className="hub-button hub-button-secondary hub-button--sm"
                  onClick={() => suggestions.attach(match)}
                  disabled={suggestions.isPending}
                  title="Rattacher ce document à cette personne"
                >
                  <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-1)' }}>
                    <Check size={14} className="hub-icon" aria-hidden="true" /> Rattacher
                  </span>
                </button>
              )}
            </div>
          ))}
        </div>
      )}

      {candidate && !createForm && canManage && (
        <div>
          <button
            type="button"
            className="hub-button hub-button-secondary hub-button--sm"
            onClick={() =>
              setCreateForm({
                kind: 'client',
                nom: candidate.nom ?? '',
                prenom: candidate.prenom ?? '',
                dossierRef: '',
              })
            }
            disabled={suggestions.isPending}
          >
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-1)' }}>
              <UserRound size={14} className="hub-icon" aria-hidden="true" /> Créer et rattacher
            </span>
          </button>
        </div>
      )}

      {candidate && createForm && (
        <form
          onSubmit={submitCreate}
          aria-label="Créer la fiche détectée et rattacher le document"
          style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-2)' }}
        >
          <label className="hub-field" style={{ marginBottom: 0 }}>
            <span className="hub-label">Type *</span>
            <select
              className="hub-select"
              value={createForm.kind}
              onChange={(event) =>
                setCreateForm((current) => ({ ...current, kind: event.target.value }))
              }
            >
              <option value="client">Client</option>
              <option value="salarie">Salarié</option>
            </select>
          </label>
          <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 'var(--hub-space-2)' }}>
            <label className="hub-field" style={{ marginBottom: 0 }}>
              <span className="hub-label">Nom *</span>
              <input
                className="hub-input"
                value={createForm.nom}
                onChange={(event) =>
                  setCreateForm((current) => ({ ...current, nom: event.target.value }))
                }
              />
            </label>
            <label className="hub-field" style={{ marginBottom: 0 }}>
              <span className="hub-label">Prénom *</span>
              <input
                className="hub-input"
                value={createForm.prenom}
                onChange={(event) =>
                  setCreateForm((current) => ({ ...current, prenom: event.target.value }))
                }
              />
            </label>
          </div>
          <label className="hub-field" style={{ marginBottom: 0 }}>
            <span className="hub-label">Référence dossier (optionnel)</span>
            <input
              className="hub-input"
              value={createForm.dossierRef}
              onChange={(event) =>
                setCreateForm((current) => ({ ...current, dossierRef: event.target.value }))
              }
            />
          </label>
          <div style={{ display: 'flex', gap: 'var(--hub-space-2)', justifyContent: 'flex-end' }}>
            <button
              type="button"
              className="hub-button hub-button-secondary"
              onClick={() => setCreateForm(null)}
              disabled={suggestions.isPending}
            >
              Annuler
            </button>
            <button
              type="submit"
              className="hub-button"
              disabled={suggestions.isPending || !createForm.nom.trim() || !createForm.prenom.trim()}
            >
              {suggestions.isPending ? 'Création…' : 'Créer et rattacher'}
            </button>
          </div>
        </form>
      )}

      {canManage && (
        <div>
          <button
            type="button"
            className="hub-button hub-button-secondary hub-button--sm"
            onClick={() => suggestions.ignore('identity')}
            disabled={suggestions.isPending}
            title="Ignorer la suggestion — aucune identité rattachée"
          >
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-1)' }}>
              <X size={14} className="hub-icon" aria-hidden="true" /> Ignorer
            </span>
          </button>
        </div>
      )}
    </div>
  )
}

const FICHE_FIELDS = [
  { key: 'titre', label: 'Titre', field: 'titre' },
  { key: 'date_debut', label: 'Date début', field: 'date_debut' },
  { key: 'date_fin', label: 'Date fin', field: 'date_fin' },
]

export default function DocumentMetaPanel({ docId, types = [], aiFailedIds = undefined, onEditMetadata = null }) {
  const detail = useDocumentDetail(docId)

  // Design 2026-12-14-meta-fail-visibility + 2026-12-17 (miroir ticker
  // `ai_failed`) : relance/ingestion IA échouée (dernier event =
  // meta_failed ou classify_failed, épuré des ids actifs côté
  // DocumentsView) — le bandeau remplace le silence du job best-effort.
  // Disparaît dès qu'un job repart (exclu côté vue) ou qu'un event plus
  // récent remplace l'échec (relance réussie / action humaine).
  const aiFailedBanner = aiFailedIds?.has(docId) ? (
    <div className="hub-alert hub-alert-warning" role="status">
      Détection IA indisponible — relancez via « Détecter par l'IA » plus tard.
    </div>
  ) : null
  // Design 2026-12-17 : le dépôt a été fait AVEC opt-out (case « Détection
  // IA » décochée) — explique l'absence de suggestion ✦ sans alerter à tort.
  // Design 2026-12-20-ged-phase2 : dépôt par une app du parc (header
  // `X-App-Slug`) — la provenance devient lisible par les gestionnaires
  // (l'intent initial : `uploaded_by` est un client_id machine illisible).
  const sourceNotice = detail.data?.sourceApp ? (
    <p style={{ margin: 0, color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
      Déposé par {detail.data.sourceApp} (M2M)
    </p>
  ) : null
  const optOutNotice = detail.data?.aiOptOut ? (
    <p style={{ margin: 0, color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
      Détection IA désactivée au dépôt — relance possible via « Détecter par l'IA ».
    </p>
  ) : null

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
        {aiFailedBanner}
        {sourceNotice}
        {optOutNotice}
        {/* Task 6 : carte suggestion d'identité — indépendante du détail,
            rendue dès que ai_suggestions porte une suggestion identity. */}
        <IdentitySuggestionCard docId={docId} />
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
      {aiFailedBanner}
      {sourceNotice}
      {optOutNotice}

      {/* Task 6 : carte suggestion d'identité — au-dessus des sections
          métadonnées (sillage du badge IA live). */}
      <IdentitySuggestionCard docId={docId} />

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
