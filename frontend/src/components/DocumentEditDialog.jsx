import { useMemo, useState } from 'react'
import { Plus, X } from 'lucide-react'
import { useApiMutation, useApiQuery, useAuth } from '@poulidor/hub-socle'
import { formatDate, formatDateTime, todayISO } from '../lib/format.js'

// Édition des métadonnées d'un document — PUT /api/documents/{id}
// {titre?, date_debut?, date_fin?, notes?, person_id?, type_id?,
//  status?, retention_until?, metadata?} (v2 Task 10).
//
// Sémantique backend (dual_option) : champ ABSENT = inchangé, null = remis à
// NULL. Le formulaire envoie donc null (jamais "") pour les dates/fiche
// vides. Cohérence type/kind re-validée côté serveur ; le sélecteur de type
// est déjà filtré par le kind de la fiche (rechargée via ['person', id] —
// cache partagé avec PersonDetail) pour prévenir l'erreur 422 « Type
// incohérent ». Historique des partages FileTransfert (Task 11) : GET
// /api/ft-shares?document_id= affiché en lecture seule si le document a déjà
// été partagé ; l'ENVOI arrive en Task 12 (ShareFtDialog).
//
// v2 (Task 10) :
// - statut de cycle de vie à 4 états (brouillon / en_attente_signature /
//   actif / archive — ruling 8) ;
// - `retention_until` : champ date + bouton « Prolonger d'un an » (calcule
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

export default function DocumentEditDialog({ doc, types = [], onClose }) {
  const { authFetch } = useAuth()
  const [titre, setTitre] = useState(doc.titre)
  const [dateDebut, setDateDebut] = useState(doc.date_debut ?? '')
  const [dateFin, setDateFin] = useState(doc.date_fin ?? '')
  const [notes, setNotes] = useState(doc.notes ?? '')
  // Hit /search dont le type_code est introuvable dans la liste des types →
  // type_id non résolu (« ») : le select affiche le placeholder « — »
  // (disabled, sinon il montrerait silencieusement la 1re option) et le
  // PUT omet type_id (absent = inchangé côté backend).
  const [typeId, setTypeId] = useState(doc.type_id ?? '')
  const [personId, setPersonId] = useState(doc.person_id ?? '')
  const [status, setStatus] = useState(doc.status ?? 'actif')
  const [retentionUntil, setRetentionUntil] = useState(doc.retention_until ?? '')
  // Backend PUT strict-future (422 « doit être une date future ») : la clé
  // n'est envoyée QUE si l'utilisateur a édité le champ / utilisé
  // « Prolonger » — sinon omise, la valeur existante reste inchangée même
  // si déjà dépassée (sinon tout edit d'un doc préavisé serait bloqué).
  const [retentionDirty, setRetentionDirty] = useState(false)
  const [metaRows, setMetaRows] = useState(() => toMetadataRows(doc.metadata))
  // Mini-picker de fiche (liste paginée serveur → recherche q, 20 premiers).
  const [personSearch, setPersonSearch] = useState('')
  const [personOptions, setPersonOptions] = useState([])
  const [personSearching, setPersonSearching] = useState(false)
  const [personSearchError, setPersonSearchError] = useState(null)

  // Kind de la fiche liée (si fiche) : réutilise le cache ['person', id].
  const personQuery = useApiQuery({
    queryKey: ['person', doc.person_id],
    endpoint: `/api/persons/${doc.person_id}`,
    auth: true,
    enabled: Boolean(doc.person_id),
  })
  const linkedKind = personQuery.data?.kind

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

  // Kind EFFECTIF de la paire choisie : fiche actuelle (cache ['person', id]),
  // fiche trouvée par la recherche (kind connu), ou null si détachée.
  // « unknown » = fiche choisie dont le kind n'est pas connu → le serveur
  // reste l'arbitre (aucun filtre client).
  const effectiveKind = useMemo(() => {
    if (!personId) return null
    if (personId === doc.person_id) return linkedKind
    const optionKind = personOptions.find((person) => person.id === personId)?.kind
    return optionKind ?? 'unknown'
  }, [personId, doc.person_id, linkedKind, personOptions])

  const allowedTypes = useMemo(
    () =>
      types.filter(
        (type) =>
          type.actif &&
          (!effectiveKind ||
            effectiveKind === 'unknown' ||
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
    invalidateKeys: [['documents'], ['person'], ['document'], ['document-versions']],
    mutationOptions: { onSuccess: onClose },
  })

  // Re-validation AFFICHÉE avant l'appel (le serveur reste l'arbitre) :
  // type sans fiche doit être « both » ; type/fiche de kinds distincts → 422.
  const selectedType = types.find((type) => type.id === typeId)
  const coherenceWarning = (() => {
    if (!selectedType) return null
    if (effectiveKind === null && selectedType.applies_to !== 'both') {
      return 'Document général : seuls les types « tous » sont acceptés — détachez la fiche ou choisissez un autre type.'
    }
    if (effectiveKind && effectiveKind !== 'unknown' && selectedType.applies_to !== 'both' && selectedType.applies_to !== effectiveKind) {
      return `Type incohérent : ce type ne s'applique pas aux fiches ${KIND_LABELS[effectiveKind] ?? effectiveKind}.`
    }
    return null
  })()

  const searchPersons = async () => {
    if (personSearch.trim().length < 2) return
    setPersonSearching(true)
    setPersonSearchError(null)
    try {
      const response = await authFetch(
        `/api/persons?q=${encodeURIComponent(personSearch.trim())}&page_size=20`,
      )
      if (!response.ok) throw new Error(`Erreur ${response.status}`)
      const data = await response.json().catch(() => ({}))
      setPersonOptions(data.items || [])
    } catch (error) {
      setPersonSearchError(error)
    } finally {
      setPersonSearching(false)
    }
  }

  const submit = (event) => {
    event.preventDefault()
    if (!titre.trim()) return
    updateDoc.mutate({
      id: doc.id,
      body: {
        titre: titre.trim(),
        // Type non résolu (« — ») : type_id OMITTED (absent = inchangé —
        // on ne remplace jamais le type existant par une valeur devinée).
        ...(typeId ? { type_id: typeId } : {}),
        person_id: personId || null,
        date_debut: dateDebut || null,
        date_fin: dateFin || null,
        notes: notes.trim() || null,
        status,
        metadata: buildMetadata(metaRows),
        // retention_until : conditionnelle — voir commentaire sur
        // retentionDirty (backend 422 sur toute valeur fournie passée).
        ...(retentionDirty ? { retention_until: retentionUntil || null } : {}),
      },
    })
  }

  return (
    <div className="hub-modal-backdrop" onClick={updateDoc.isPending ? undefined : onClose}>
      <div
        className="hub-modal"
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

          <label className="hub-field">
            <span className="hub-label">Titre *</span>
            <input className="hub-input" value={titre} onChange={(event) => setTitre(event.target.value)} />
          </label>

          <div className="hub-field">
            <span className="hub-label">Fiche liée</span>
            <div style={{ display: 'flex', gap: 'var(--hub-space-2)', marginBottom: 'var(--hub-space-2)' }}>
              <input
                className="hub-input"
                value={personSearch}
                onChange={(event) => setPersonSearch(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === 'Enter') {
                    event.preventDefault()
                    searchPersons()
                  }
                }}
                placeholder="Chercher une fiche (nom, prénom, dossier)…"
              />
              <button
                type="button"
                className="hub-button hub-button-secondary"
                onClick={searchPersons}
                disabled={personSearching || personSearch.trim().length < 2}
              >
                Chercher
              </button>
            </div>
            <select
              className="hub-select"
              value={personId}
              onChange={(event) => setPersonId(event.target.value)}
              aria-label="Fiche liée au document"
            >
              <option value="">Aucune (document général — type « tous » requis)</option>
              {doc.person_id && (
                <option value={doc.person_id}>
                  {doc.person_nom} {doc.person_prenom ?? ''} — fiche actuelle
                </option>
              )}
              {personOptions
                .filter((person) => person.id !== doc.person_id)
                .map((person) => (
                  <option key={person.id} value={person.id}>
                    {person.nom} {person.prenom} ({KIND_LABELS[person.kind] ?? person.kind}
                    {person.dossier_ref ? ` · ${person.dossier_ref}` : ''})
                  </option>
                ))}
            </select>
            {personSearchError && (
              <p style={{ color: 'var(--hub-color-danger)', fontSize: 'var(--hub-font-size-sm)', margin: '4px 0 0' }}>
                Recherche impossible : {personSearchError.message}
              </p>
            )}
          </div>

          <label className="hub-field">
            <span className="hub-label">Type de document *</span>
            <select className="hub-select" value={typeId} onChange={(event) => setTypeId(event.target.value)}>
              {/* Placeholder : présent et sélectionné quand le type du hit
                  /search est introuvable dans la liste (sinon le select
                  tomberait visuellement sur la 1re option) — disabled,
                  jamais re-sélectionnable. */}
              {!typeId && (
                <option value="" disabled>
                  —
                </option>
              )}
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

          <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 'var(--hub-space-3)' }}>
            <label className="hub-field">
              <span className="hub-label">Date de début</span>
              <input type="date" className="hub-input" value={dateDebut} onChange={(event) => setDateDebut(event.target.value)} />
            </label>
            <label className="hub-field">
              <span className="hub-label">Date de fin (échéance)</span>
              <input type="date" className="hub-input" value={dateFin} onChange={(event) => setDateFin(event.target.value)} />
            </label>
          </div>

          <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 'var(--hub-space-3)' }}>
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
                  value={retentionUntil}
                  onChange={(event) => {
                    setRetentionDirty(true)
                    setRetentionUntil(event.target.value)
                  }}
                  aria-label="Fin de conservation"
                />
                <button
                  type="button"
                  className="hub-button hub-button-secondary"
                  onClick={() => {
                    setRetentionDirty(true)
                    setRetentionUntil(plusOneYearISO(retentionUntil))
                  }}
                  title="Préremplit la date de conservation à aujourd'hui + 1 an (à enregistrer ensuite)"
                >
                  Prolonger d'un an
                </button>
              </div>
              <p style={{ margin: '4px 0 0', color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
                {retentionUntil
                  ? `Purge automatique après le ${formatDate(retentionUntil)} (doit être future).`
                  : 'Vide : plus de date de purge (conservation indéfinie).'}
              </p>
            </div>
          </div>

          <div className="hub-field">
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
                  placeholder="valeur"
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

          <label className="hub-field">
            <span className="hub-label">Notes</span>
            <textarea className="hub-input" rows={3} value={notes} onChange={(event) => setNotes(event.target.value)} />
          </label>

          {versionItems.length > 1 && (
            <div style={{ marginTop: 'var(--hub-space-3)' }}>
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
            <div style={{ marginTop: 'var(--hub-space-3)' }}>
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
