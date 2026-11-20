import { useMemo, useState } from 'react'
import { useApiMutation, useApiQuery, useAuth } from '@poulidor/hub-socle'
import { formatDateTime } from '../lib/format.js'

// Édition des métadonnées d'un document (Task 11) — PUT /api/documents/{id}
// {titre?, date_debut?, date_fin?, notes?, person_id?, type_id?}.
//
// Sémantique backend (dual_option) : champ ABSENT = inchangé, null = remis à
// NULL. Le formulaire envoie donc null (jamais "") pour les dates/fiche vides.
// Cohérence type/kind re-validée côté serveur ; le sélecteur de type est déjà
// filtré par le kind de la fiche (rechargée via ['person', id] — cache partagé
// avec PersonDetail) pour prévenir l'erreur 422 « Type incohérent ».
// Historique des partages FileTransfert (Task 11) : GET /api/ft-shares?document_id=
// affiché en lecture seule si le document a déjà été partagé ; l'ENVOI arrive
// en Task 12 (ShareFtDialog).
const KIND_LABELS = { client: 'clients', salarie: 'salariés' }

export default function DocumentEditDialog({ doc, types = [], onClose }) {
  const { authFetch } = useAuth()
  const [titre, setTitre] = useState(doc.titre)
  const [dateDebut, setDateDebut] = useState(doc.date_debut ?? '')
  const [dateFin, setDateFin] = useState(doc.date_fin ?? '')
  const [notes, setNotes] = useState(doc.notes ?? '')
  const [typeId, setTypeId] = useState(doc.type_id)
  const [personId, setPersonId] = useState(doc.person_id ?? '')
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
    invalidateKeys: [['documents'], ['person']],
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
        type_id: typeId,
        person_id: personId || null,
        date_debut: dateDebut || null,
        date_fin: dateFin || null,
        notes: notes.trim() || null,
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
          <label className="hub-field">
            <span className="hub-label">Notes</span>
            <textarea className="hub-input" rows={3} value={notes} onChange={(event) => setNotes(event.target.value)} />
          </label>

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
