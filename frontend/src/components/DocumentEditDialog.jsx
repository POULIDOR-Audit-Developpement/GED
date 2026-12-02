import { useEffect, useMemo, useRef, useState } from 'react'
import { Plus, Unlink, UserRound, X } from 'lucide-react'
import { useApiMutation, useApiQuery } from '@poulidor/hub-socle'
import { formatDate, formatDateTime, todayISO } from '../lib/format.js'
import PersonSearchField from './PersonSearchField.jsx'

// Édition des métadonnées d'un document — PUT /api/documents/{id}
// {titre?, date_debut?, date_fin?, notes?, type_id?, status?,
//  retention_until?, metadata?, ext_kind?, ext_id?} (v2 Task 10 + Task 6
// design 2026-11-29-ged-corrections-ia-liste).
//
// Identité (Task 9, plan 2026-11-22-ged-identities-ged-am, EXTENDUE Task 6
// 2026-11-29) : le rattachement est désormais MODIFIABLE ici —
// PersonSearchField (recherche d'identités locales, résolution serveur
// fail-closed)
// + carte identité + bouton « Détacher » (miroir DocumentUpload) ; le
// sélecteur de type se refiltre en direct sur le kind EFFECTIF (général →
// types « tous » uniquement) pour prévenir l'erreur 422 « Type incohérent ».
// Dirty-tracking titre/dates (Task 6) : seuls les champs réellement
// modifiés partent au PUT — le serveur fait tomber `ai_meta_suggested` sur
// présence (dual_option) ; un renvoi systématique ferait tomber le flag
// sans modification (metadata, elle, part toujours : le serveur compare
// les valeurs JSONB). Prop `initialSection="metadata"` (menu contextuel,
// Task 10) : ouvre le dialogue ancré sur la section métadonnées.
//
// Sémantique backend (dual_option) : champ ABSENT = inchangé, null = remis à
// NULL. Le formulaire envoie donc null (jamais "") pour les dates vides —
// et pour type_id quand « Sans type » est explicitement choisi (v3 Task 6 ;
// inchangé depuis le montage = omis, voir initialTypeId). Cohérence
// type/kind re-validée côté serveur. Historique des partages
// FileTransfert (Task 11) : GET /api/ft-shares?document_id= affiché en
// lecture seule si le document a déjà été partagé ; l'ENVOI arrive en
// Task 12 (ShareFtDialog).
//
// v2 (Task 10) :
// - statut de cycle de vie à 4 états (brouillon / en_attente_signature /
//   actif / archive — ruling 8) ;
// - `retention_until` : champ date + pastille « +1 an » (calcule
//   max(valeur actuelle, aujourd'hui) + 1 an dans le champ ; la PERSISTANCE
//   reste l'« Enregistrer » — le serveur exige une date FUTURE, 422 sinon) ;
// - éditeur metadata en paires clé/valeur STRINGS uniquement (ruling 5 — le
//   backend accepte plus, l'UI reste simple) ; aucune paire → null (remise
//   à NULL) ;
// - chaîne de versions en lecture seule (GET /api/documents/{id}/versions)
//   affichée seulement si le document est lié (> 1 maillon — ruling 6).
const KIND_LABELS = { client: 'clients', salarie: 'salariés' }

// Statuts de cycle de vie v2 (contrainte `documents_status_check`,
// ruling 8 — libellés français).
const STATUS_OPTIONS = [
  { value: 'brouillon', label: 'Brouillon' },
  { value: 'en_attente_signature', label: 'En attente de signature' },
  { value: 'actif', label: 'Actif' },
  { value: 'archive', label: 'Archivé' },
]

/// Paires metadata existantes → lignes d'édition (valeurs non-string
/// sérialisées JSON pour affichage ; la sauvegarde en fait des STRINGS,
/// ruling 5). IDs stables (jamais l'index : insertion/suppression).
let metadataRowSeq = 0
const toMetadataRows = (metadata) => {
  if (!metadata || typeof metadata !== 'object' || Array.isArray(metadata)) return []
  return Object.entries(metadata).map(([key, value]) => ({
    id: `meta-${++metadataRowSeq}`,
    key,
    value: typeof value === 'string' ? value : JSON.stringify(value),
  }))
}

/// Lignes d'édition → objet metadata (paires à clé vide ignorées) ; aucune
/// paire → null (remise à NULL côté backend).
const buildMetadata = (rows) => {
  const pairs = rows
    .map((row) => [row.key.trim(), typeof row.value === 'string' ? row.value.trim() : row.value])
    .filter(([key]) => key.length > 0)
  return pairs.length > 0 ? Object.fromEntries(pairs) : null
}

/// Aujourd'hui (ou la date de base) + 1 an en « YYYY-MM-DD » — même
/// construction locale que todayISO() (toISOString serait décalé d'un jour
/// en fuseau UTC+X pour les dates limites).
const plusOneYearISO = (baseISO) => {
  const base = baseISO && baseISO > todayISO() ? new Date(`${baseISO}T00:00:00`) : new Date()
  base.setFullYear(base.getFullYear() + 1)
  const month = String(base.getMonth() + 1).padStart(2, '0')
  const day = String(base.getDate()).padStart(2, '0')
  return `${base.getFullYear()}-${month}-${day}`
}

export default function DocumentEditDialog({ doc, types = [], onClose, initialSection = null }) {
  // Dirty-tracking titre/dates (Task 6) : snapshot au montage — le PUT
  // n'envoie un champ QUE s'il a changé (miroir retentionDirty).
  const initialTitre = doc.titre
  const initialDateDebut = doc.date_debut ?? ''
  const initialDateFin = doc.date_fin ?? ''
  // Identité initiale portée par le document (clés camelCase v1, snake_case
  // hits /search) — référence « inchangé » pour l'envoi ext_*.
  const initialIdentity = {
    kind: doc.extKind ?? doc.ext_kind ?? null,
    extId: doc.extId ?? doc.ext_id ?? null,
  }
  const [titre, setTitre] = useState(doc.titre)
  const [dateDebut, setDateDebut] = useState(doc.date_debut ?? '')
  const [dateFin, setDateFin] = useState(doc.date_fin ?? '')
  const [notes, setNotes] = useState(doc.notes ?? '')
  // v3 Task 6 : type nullable — référence « inchangé » mémorisée au
  // montage : le PUT n'envoie type_id QUE si l'utilisateur a changé le
  // select (inchangé = omis → jamais d'effacement accidentel) ; « Sans
  // type » choisi explicitement part en null (efface le type, contrat
  // backend Task 3).
  // Nuance hit /search dont le type_code est introuvable dans la liste des
  // types → type_id non résolu ('') : le select affiche « Sans type » sans
  // que ce soit un choix de l'utilisateur — le PUT reste omis tant que le
  // select n'est pas touché (inchangé = inchangé côté backend).
  const initialTypeId = doc.type_id ?? ''
  const [typeId, setTypeId] = useState(initialTypeId)
  const [status, setStatus] = useState(doc.status ?? 'actif')
  const [retentionUntil, setRetentionUntil] = useState(doc.retention_until ?? '')
  // Backend PUT strict-future (422 « doit être une date future ») : la clé
  // n'est envoyée QUE si l'utilisateur a édité le champ / utilisé
  // « Prolonger » — sinon omise, la valeur existante reste inchangée même
  // si déjà dépassée (sinon tout edit d'un doc préavisé serait bloqué).
  const [retentionDirty, setRetentionDirty] = useState(false)
  // Champs suggérés du type (design 2026-11-29, section E) : les clés du
  // meta_schema du type préremplissent l'éditeur (ordre du schéma,
  // placeholder = libellé), suivies des paires existantes/personnalisées
  // (jamais perdues). Les paires à clé vide restent ignorées à la sauvegarde.
  const docType = types.find((type) => type.id === doc.type_id)
  const schemaKeys = Array.isArray(docType?.meta_schema)
    ? docType.meta_schema.filter((field) => field?.key)
    : []
  const [metaRows, setMetaRows] = useState(() => {
    const existing = toMetadataRows(doc.metadata)
    const rows = schemaKeys.map((field) => {
      const hit = existing.find((row) => row.key === field.key)
      return { id: `meta-${++metadataRowSeq}`, key: field.key, value: hit?.value ?? '' }
    })
    const rest = existing.filter((row) => !schemaKeys.some((field) => field.key === row.key))
    return [...rows, ...rest]
  })

  // Identité (Task 6 design 2026-11-29 : MODIFIABLE ici) — {kind, extId,
  // nom, prenom} | null (null = document général). Initialisée depuis
  // l'item (personName) ; `PersonSearchField` (résolution serveur
  // fail-closed) ou « Détacher » la change en direct.
  const [identity, setIdentity] = useState(() => {
    const kind = doc.extKind ?? doc.ext_kind ?? null
    const extId = doc.extId ?? doc.ext_id ?? null
    if (!kind || !extId) return null
    const nom = (doc.personName || doc.person_name || '').trim()
    return { kind, extId, nom, prenom: '' }
  })

  // Historique des envois FileTransfert du document (lecture seule, Task 11 —
  // l'envoi et le suivi arrivent en Task 12 via ShareFtDialog).
  const ftSharesQuery = useApiQuery({
    queryKey: ['ft-shares', doc.id],
    endpoint: '/api/ft-shares',
    params: { document_id: doc.id },
    auth: true,
  })
  const ftShares = Array.isArray(ftSharesQuery.data) ? ftSharesQuery.data : []

  // Chaîne de versions (v2 Task 10, ruling 6) : affichée en lecture seule
  // SEULEMENT si le document est lié (> 1 maillon).
  const versionsQuery = useApiQuery({
    queryKey: ['document-versions', doc.id],
    endpoint: `/api/documents/${doc.id}/versions`,
    auth: true,
  })
  const versionItems = Array.isArray(versionsQuery.data?.items) ? versionsQuery.data.items : []

  // Kind EFFECTIF de l'identité (NOUVELLE si changée ici, sinon portée par
  // le document) : null = document général (types « tous » uniquement —
  // cohérence re-validée serveur).
  const effectiveKind = identity?.kind ?? null

  // Changement d'identité (recherche ou détachement) : le type courant ne
  // reste sélectionné que s'il reste valide pour le NOUVEAU kind — sinon
  // retombe sur « Sans type » (sinon 422 « Type incohérent » au PUT ;
  // miroir DocumentUpload.changeIdentity).
  const changeIdentity = (next) => {
    setIdentity(next)
    const kind = next?.kind ?? null
    setTypeId((current) => {
      const type = types.find((item) => item.id === current)
      const stillAllowed =
        !current ||
        Boolean(
          type &&
            type.actif &&
            (!kind || type.applies_to === 'both' || type.applies_to === kind),
        )
      return stillAllowed ? current : ''
    })
  }

  // Ancrage métadonnées (initialSection="metadata" — menu contextuel
  // Task 10) : scroll + focus sur la première paire, une seule fois au
  // montage (aucune animation).
  const metadataSectionRef = useRef(null)
  useEffect(() => {
    if (initialSection === 'metadata') {
      metadataSectionRef.current?.scrollIntoView({ block: 'center' })
      metadataSectionRef.current?.querySelector('input')?.focus()
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  const allowedTypes = useMemo(
    () =>
      types.filter(
        (type) =>
          type.actif &&
          (!effectiveKind ||
            type.applies_to === 'both' ||
            type.applies_to === effectiveKind),
      ),
    [types, effectiveKind],
  )

  const updateDoc = useApiMutation({
    endpoint: ({ id, body }) => `/api/documents/${id}`,
    method: 'PUT',
    // Review E round 2 : + ['document'] / ['document-versions'] — même
    // famille que le fix des hooks (clés v2 sans préfixe commun, sinon le
    // panneau Versions ouvert affiche metadata/statut/rétention périmés).
    // Task 9 : ['person'] supprimée avec le CRUD fiches.
    invalidateKeys: [['documents'], ['document'], ['document-versions']],
    mutationOptions: { onSuccess: onClose },
  })

  // Re-validation AFFICHÉE avant l'appel (le serveur reste l'arbitre) :
  // type sans identité doit être « both » ; type/kind distincts → 422.
  const selectedType = types.find((type) => type.id === typeId)
  const coherenceWarning = (() => {
    if (!selectedType) return null
    if (effectiveKind === null && selectedType.applies_to !== 'both') {
      return 'Document général : seuls les types « tous » sont acceptés — choisissez un autre type.'
    }
    if (effectiveKind && selectedType.applies_to !== 'both' && selectedType.applies_to !== effectiveKind) {
      return `Type incohérent : ce type ne s'applique pas aux identités ${KIND_LABELS[effectiveKind] ?? effectiveKind}.`
    }
    return null
  })()

  const submit = (event) => {
    event.preventDefault()
    if (!titre.trim()) return
    // Dirty-tracking (Task 6) : titre/dates partent au PUT SEULEMENT s'ils
    // ont changé (dual_option serveur : présent = voulu → fait tomber
    // ai_meta_suggested). metadata part toujours — le serveur compare les
    // valeurs JSONB. Identité : ENSEMBLE ou absents ; détachement = null/null.
    const titreChanged = titre.trim() !== initialTitre
    const identityChanged =
      (identity?.kind ?? null) !== initialIdentity.kind ||
      (identity?.extId ?? null) !== initialIdentity.extId
    updateDoc.mutate({
      id: doc.id,
      body: {
        ...(titreChanged ? { titre: titre.trim() } : {}),
        // v3 Task 6 : type_id envoyé SEULEMENT si l'utilisateur a changé le
        // select (inchangé = omis — on ne remplace jamais le type par une
        // valeur non demandée) ; '' = « Sans type » → null explicite
        // (efface le type, contrat backend Task 3).
        ...(typeId !== initialTypeId ? { type_id: typeId || null } : {}),
        ...(dateDebut !== initialDateDebut ? { date_debut: dateDebut || null } : {}),
        ...(dateFin !== initialDateFin ? { date_fin: dateFin || null } : {}),
        notes: notes.trim() || null,
        status,
        metadata: buildMetadata(metaRows),
        // retention_until : conditionnelle — voir commentaire sur
        // retentionDirty (backend 422 sur toute valeur fournie passée).
        ...(retentionDirty ? { retention_until: retentionUntil || null } : {}),
        ...(identityChanged
          ? { ext_kind: identity?.kind ?? null, ext_id: identity?.extId ?? null }
          : {}),
      },
    })
  }

  return (
    <div className="hub-modal-backdrop" onClick={updateDoc.isPending ? undefined : onClose}>
      <div
        className="hub-modal hub-modal--lg"
        role="dialog"
        aria-modal="true"
        aria-label="Modifier le document"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="hub-modal-header">
          <h2 className="hub-modal-title">Modifier « {doc.titre} »</h2>
        </div>
        <div className="hub-modal-body">
          {updateDoc.error && (
            <div className="hub-alert hub-alert-danger" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
              {updateDoc.error.message}
            </div>
          )}

          {/* Design 2026-11-30-refonte-vues-ged : 2 colonnes — gauche
              « Document » (identité), droite « Dates & cycle de vie » ;
              métadonnées/notes/sections conditionnelles pleine largeur.
              Sous 640 px : retour 1 colonne (CSS .ged-modal-grid).
              Logique/états/dirty-tracking inchangés. */}
          <div className="ged-modal-grid">
            <div className="ged-modal-col">
              <p className="ged-sec-title">Document</p>

              <label className="hub-field">
            <span
              className="hub-label"
              title={
                doc.aiMetaSuggested
                  ? "Titre et dates proposés par l'IA — modifiez pour valider"
                  : undefined
              }
            >
              Titre *
            </span>
            <input className="hub-input" value={titre} onChange={(event) => setTitre(event.target.value)} />
          </label>

          <div className="hub-field">
            <span className="hub-label">Identité liée (optionnel)</span>
            {identity ? (
              <div
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 'var(--hub-space-2)',
                  padding: 'var(--hub-space-2) var(--hub-space-3)',
                  border: '1px solid var(--hub-color-border)',
                  borderRadius: 'var(--radius-hub)',
                  flexWrap: 'wrap',
                }}
              >
                <span
                  style={{
                    display: 'inline-flex',
                    alignItems: 'center',
                    gap: 'var(--hub-space-2)',
                    minWidth: 0,
                    flexWrap: 'wrap',
                  }}
                >
                  <UserRound size={16} strokeWidth={1.5} className="hub-icon" aria-hidden="true" />
                  <span style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>
                    {[identity.nom, identity.prenom].filter(Boolean).join(' ') || identity.extId}
                  </span>
                  <span className="hub-badge hub-badge--pill">
                    {identity.kind === 'client' ? 'Client' : 'Salarié'}
                  </span>
                </span>
                <button
                  type="button"
                  className="hub-button hub-button-secondary hub-button--sm"
                  onClick={() => changeIdentity(null)}
                  title="Détacher l'identité — le document deviendra général"
                >
                  <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                    <Unlink size={14} className="hub-icon" /> Détacher
                  </span>
                </button>
              </div>
            ) : (
              <>
                <PersonSearchField onSelected={changeIdentity} />
                <p style={{ margin: '4px 0 0', color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
                  Sans identité liée, seuls les types « tous » sont acceptés (document général).
                </p>
              </>
            )}
          </div>

          <label className="hub-field">
            <span className="hub-label">Type de document</span>
            <select className="hub-select" value={typeId} onChange={(event) => setTypeId(event.target.value)}>
              {/* v3 Task 6 : « Sans type » TOUJOURS rendu et sélectionnable
                  (type nullable) — choisi explicitement, il part en null au
                  PUT (efface le type) ; inchangé depuis le montage = omis
                  (voir initialTypeId). */}
              <option value="">Sans type</option>
              {allowedTypes.map((type) => (
                <option key={type.id} value={type.id}>
                  {type.libelle} ({type.applies_to === 'both' ? 'tous' : KIND_LABELS[type.applies_to]})
                </option>
              ))}
            </select>
          </label>
          {coherenceWarning && (
            <div className="hub-alert hub-alert-warning" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
              {coherenceWarning}
            </div>
          )}
            </div>

            <div className="ged-modal-col">
              <p className="ged-sec-title">Dates &amp; cycle de vie</p>

          {/* Revue 30/11 (Important #1) : empilement simple — deux inputs
              date côte à côte (min-content ≈ 169 px chacun) ne tiennent pas
              dans une colonne de 334 px (modale 720). Chaque champ pleine
              largeur ; la purge garde date + « +1 an » sur une ligne. */}
          <label className="hub-field">
            <span className="hub-label">Date de début</span>
            <input type="date" className="hub-input" value={dateDebut} onChange={(event) => setDateDebut(event.target.value)} />
          </label>
          <label className="hub-field">
            <span className="hub-label">Date de fin (échéance)</span>
            <input type="date" className="hub-input" value={dateFin} onChange={(event) => setDateFin(event.target.value)} />
          </label>

          <label className="hub-field">
            <span className="hub-label">Statut</span>
            <select
              className="hub-select"
              value={status}
              onChange={(event) => setStatus(event.target.value)}
              aria-label="Statut du document"
            >
              {STATUS_OPTIONS.map((option) => (
                <option key={option.value} value={option.value}>
                  {option.label}
                </option>
              ))}
            </select>
          </label>
          <div className="hub-field">
            <span className="hub-label">Fin de conservation (purge RGPD)</span>
            <div style={{ display: 'flex', gap: 'var(--hub-space-2)' }}>
              <input
                type="date"
                className="hub-input"
                style={{ minWidth: 0 }}
                value={retentionUntil}
                onChange={(event) => {
                  setRetentionDirty(true)
                  setRetentionUntil(event.target.value)
                }}
                aria-label="Fin de conservation"
              />
              <button
                type="button"
                className="hub-button hub-button-secondary hub-button--sm"
                style={{ whiteSpace: 'nowrap' }}
                onClick={() => {
                  setRetentionDirty(true)
                  setRetentionUntil(plusOneYearISO(retentionUntil))
                }}
                aria-label="Prolonger d'un an (+1 an)"
                title="Prolonger d'un an — préremplit aujourd'hui + 1 an (à enregistrer ensuite)"
              >
                +1 an
              </button>
            </div>
            <p style={{ margin: '4px 0 0', color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
              {retentionUntil
                ? `Purge automatique après le ${formatDate(retentionUntil)} (doit être future).`
                : 'Vide : plus de date de purge (conservation indéfinie).'}
            </p>
          </div>
            </div>

            <div className="ged-modal-full">
              <p className="ged-sec-title">Métadonnées</p>

          <div className="hub-field" ref={metadataSectionRef}>
            <span className="hub-label">Métadonnées (paires clé/valeur)</span>
            {metaRows.map((row) => (
              <div
                key={row.id}
                style={{ display: 'flex', gap: 'var(--hub-space-2)', marginBottom: 'var(--hub-space-2)' }}
              >
                <input
                  className="hub-input"
                  value={row.key}
                  placeholder="clé"
                  aria-label="Clé de métadonnée"
                  maxLength={64}
                  onChange={(event) =>
                    setMetaRows((previous) =>
                      previous.map((item) => (item.id === row.id ? { ...item, key: event.target.value } : item)),
                    )
                  }
                />
                <input
                  className="hub-input"
                  value={row.value}
                  placeholder={
                    schemaKeys.find((field) => field.key === row.key)?.label ?? 'valeur'
                  }
                  aria-label="Valeur de métadonnée"
                  onChange={(event) =>
                    setMetaRows((previous) =>
                      previous.map((item) => (item.id === row.id ? { ...item, value: event.target.value } : item)),
                    )
                  }
                />
                <button
                  type="button"
                  className="hub-icon-button"
                  aria-label="Retirer cette paire"
                  title="Retirer cette paire"
                  onClick={() => setMetaRows((previous) => previous.filter((item) => item.id !== row.id))}
                >
                  <X size={14} />
                </button>
              </div>
            ))}
            <button
              type="button"
              className="hub-button hub-button-secondary hub-button--sm"
              onClick={() =>
                setMetaRows((previous) => [...previous, { id: `meta-${++metadataRowSeq}`, key: '', value: '' }])
              }
            >
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                <Plus size={14} /> Ajouter une paire
              </span>
            </button>
            <p style={{ margin: '4px 0 0', color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
              Paires clé/valeur texte (clé ≤ 64 caractères). Sans paire, les métadonnées sont effacées.
            </p>
          </div>
            </div>

            <div className="ged-modal-full">
              <p className="ged-sec-title">Notes</p>

          <label className="hub-field">
            <span className="hub-label">Notes</span>
            <textarea className="hub-input" rows={3} value={notes} onChange={(event) => setNotes(event.target.value)} />
          </label>
            </div>

          {versionItems.length > 1 && (
            <div className="ged-modal-full" style={{ marginTop: 'var(--hub-space-3)' }}>
              <p className="hub-stat-card-label">
                Chaîne de versions ({versionItems.length} documents, du plus ancien au plus récent)
              </p>
              <ul style={{ listStyle: 'none', margin: 0, padding: 0 }}>
                {versionItems.map((item) => (
                  <li
                    key={item.id}
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      gap: 'var(--hub-space-2)',
                      padding: 'var(--hub-space-2) 0',
                      borderBottom: '1px solid var(--hub-color-border)',
                    }}
                  >
                    <span style={{ minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis' }}>
                      {item.titre}
                      <span style={{ color: 'var(--hub-color-muted)', marginLeft: 8, fontSize: 'var(--hub-font-size-xs)' }}>
                        {item.filename} · {formatDateTime(item.created_at)}
                      </span>
                    </span>
                    {item.id === doc.id && (
                      <span className="hub-badge hub-badge--pill">Cette version</span>
                    )}
                  </li>
                ))}
              </ul>
            </div>
          )}

          {ftShares.length > 0 && (
            <div className="ged-modal-full" style={{ marginTop: 'var(--hub-space-3)' }}>
              <p className="hub-stat-card-label">Partages FileTransfert</p>
              <div style={{ overflowX: 'auto' }}>
                <table className="hub-table hub-table--compact">
                  <thead>
                    <tr>
                      <th>Destination</th>
                      <th>Statut</th>
                      <th>Envoyé le</th>
                      <th>Par</th>
                    </tr>
                  </thead>
                  <tbody>
                    {ftShares.map((share) => (
                      <tr key={share.id}>
                        <td>{share.destination_label || '—'}</td>
                        <td>
                          <span className="hub-badge hub-badge--pill">{share.status}</span>
                        </td>
                        <td>{formatDateTime(share.created_at)}</td>
                        <td>{share.shared_by}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          )}
          </div>
        </div>
        <div className="hub-modal-footer">
          <button type="button" className="hub-button hub-button-secondary" onClick={onClose} disabled={updateDoc.isPending}>
            Annuler
          </button>
          <button
            type="button"
            className="hub-button"
            onClick={submit}
            disabled={updateDoc.isPending || !titre.trim()}
          >
            {updateDoc.isPending ? 'Enregistrement…' : 'Enregistrer'}
          </button>
        </div>
      </div>
    </div>
  )
}
