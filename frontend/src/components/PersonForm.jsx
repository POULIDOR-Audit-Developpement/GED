import { useState } from 'react'
import { TriangleAlert } from 'lucide-react'
import { useApiMutation, useAuth } from '@poulidor/hub-socle'
import { formatApiError } from '@poulidor/hub-socle'

const KIND_LABELS = { client: 'Client', salarie: 'Salarié' }

// Formulaire fiche personne (création + édition) — Task 10.
//
// Garde homonymes (spec §4) : le backend crée PUIS répond 201 avec
// `possible_duplicate: true` (jamais bloquant). Pour demander la
// confirmation AVANT création comme le veut le plan, le formulaire
// pré-vérifie côté client (GET /api/persons?q=nom filtré en local sur
// lower(nom)+lower(prenom)) et exige un second clic « Créer malgré tout » ;
// le flag `possible_duplicate` du POST reste affiché après création
// (course ou homonyme créé entre-temps).
//
// Les 422 pydantic (detail en tableau) sont rendues lisibles via
// formatApiError du socle (déjà appliqué par useApiMutation).
export default function PersonForm({ kind, person = null, onClose, onSaved }) {
  const { authFetch } = useAuth()
  const editing = Boolean(person)

  const [nom, setNom] = useState(person?.nom ?? '')
  const [prenom, setPrenom] = useState(person?.prenom ?? '')
  const [dossierRef, setDossierRef] = useState(person?.dossier_ref ?? '')
  const [notes, setNotes] = useState(person?.notes ?? '')
  const [duplicateWarning, setDuplicateWarning] = useState(null) // fiche homonyme détectée avant création
  const [createdWarning, setCreatedWarning] = useState(false) // possible_duplicate renvoyé par le POST
  const [localError, setLocalError] = useState(null)

  const invalidate = [['persons'], ['person']]

  const createPerson = useApiMutation({
    endpoint: '/api/persons',
    method: 'POST',
    invalidateKeys: invalidate,
    mutationOptions: {
      onSuccess: (created) => {
        if (created?.possible_duplicate) {
          setCreatedWarning(true)
        } else {
          onSaved?.(created)
          onClose()
        }
      },
    },
  })

  const updatePerson = useApiMutation({
    endpoint: ({ id, body }) => `/api/persons/${id}`,
    method: 'PUT',
    invalidateKeys: invalidate,
    mutationOptions: {
      onSuccess: (updated) => {
        onSaved?.(updated)
        onClose()
      },
    },
  })

  const pending = createPerson.isPending || updatePerson.isPending
  const mutationError = createPerson.error || updatePerson.error || localError

  const buildBody = () => ({
    kind,
    nom: nom.trim(),
    prenom: prenom.trim(),
    dossier_ref: dossierRef.trim() || null,
    notes: notes.trim() || null,
  })

  // Pré-contrôle homonymes (création uniquement) : fiche ACTIVE de même
  // lower(nom) + lower(prenom) + kind → avertissement + confirmation.
  const findDuplicate = async () => {
    if (!nom.trim() || !prenom.trim()) return null
    try {
      const response = await authFetch(
        `/api/persons?kind=${encodeURIComponent(kind)}&q=${encodeURIComponent(nom.trim())}&page_size=100`,
      )
      if (!response.ok) return null
      const data = await response.json().catch(() => ({}))
      const nomLower = nom.trim().toLowerCase()
      const prenomLower = prenom.trim().toLowerCase()
      return (data.items || []).find(
        (candidate) =>
          candidate.actif &&
          candidate.id !== person?.id &&
          candidate.nom?.toLowerCase() === nomLower &&
          candidate.prenom?.toLowerCase() === prenomLower,
      )
    } catch {
      return null // pré-contrôle best-effort : le garde serveur reste l'ultime filet
    }
  }

  const submit = async (event) => {
    event.preventDefault()
    setLocalError(null)
    if (!nom.trim() || !prenom.trim()) {
      setLocalError(new Error('Le nom et le prénom sont obligatoires.'))
      return
    }

    if (!editing && !duplicateWarning && !createdWarning) {
      const duplicate = await findDuplicate()
      if (duplicate) {
        setDuplicateWarning(duplicate)
        return // confirmation requise avant l'appel réseau
      }
    }

    if (editing) {
      updatePerson.mutate({ id: person.id, body: buildBody() })
    } else {
      createPerson.mutate(buildBody())
    }
  }

  const resetDuplicate = () => {
    setDuplicateWarning(null)
    setCreatedWarning(false)
  }

  return (
    <div className="hub-modal-backdrop" onClick={pending ? undefined : onClose}>
      <div
        className="hub-modal"
        role="dialog"
        aria-modal="true"
        aria-label={editing ? 'Modifier la fiche' : 'Nouvelle fiche'}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="hub-modal-header">
          <h2 className="hub-modal-title">
            {editing ? `Modifier la fiche — ${KIND_LABELS[person.kind] ?? person.kind}` : `Nouvelle fiche ${KIND_LABELS[kind] ?? kind}`}
          </h2>
        </div>
        <div className="hub-modal-body">
          {(createPerson.error || updatePerson.error) && (
            <div className="hub-alert hub-alert-danger" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
              {formatApiError(
                (createPerson.error || updatePerson.error).detail,
                (createPerson.error || updatePerson.error).message,
              )}
            </div>
          )}
          {localError && (
            <div className="hub-alert hub-alert-danger" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
              {localError.message}
            </div>
          )}

          {duplicateWarning && (
            <div className="hub-alert hub-alert-warning" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
              <div style={{ display: 'flex', gap: 'var(--hub-space-2)', alignItems: 'flex-start' }}>
                <TriangleAlert size={16} aria-hidden="true" />
                <div>
                  <p style={{ margin: 0, fontWeight: 'var(--hub-font-weight-semibold)' }}>
                    Une fiche active similaire existe déjà :
                  </p>
                  <p style={{ margin: 0 }}>
                    {duplicateWarning.nom} {duplicateWarning.prenom}
                    {duplicateWarning.dossier_ref ? ` (dossier ${duplicateWarning.dossier_ref})` : ''}
                  </p>
                  <p style={{ margin: 0, fontSize: 'var(--hub-font-size-sm)' }}>
                    Les homonymes sont possibles — confirmez la création ou vérifiez la fiche existante.
                  </p>
                </div>
              </div>
            </div>
          )}

          {createdWarning && (
            <div className="hub-alert hub-alert-warning" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
              Fiche créée — attention : une fiche homonyme active existe déjà pour ce nom et prénom.
            </div>
          )}

          <label className="hub-field">
            <span className="hub-label">Nom *</span>
            <input
              className="hub-input"
              value={nom}
              onChange={(event) => setNom(event.target.value)}
              autoFocus
            />
          </label>
          <label className="hub-field">
            <span className="hub-label">Prénom *</span>
            <input
              className="hub-input"
              value={prenom}
              onChange={(event) => setPrenom(event.target.value)}
            />
          </label>
          <label className="hub-field">
            <span className="hub-label">Référence dossier</span>
            <input
              className="hub-input"
              value={dossierRef}
              onChange={(event) => setDossierRef(event.target.value)}
              placeholder="N° interne (facultatif)"
            />
          </label>
          <label className="hub-field">
            <span className="hub-label">Notes</span>
            <textarea
              className="hub-input"
              rows={3}
              value={notes}
              onChange={(event) => setNotes(event.target.value)}
            />
          </label>
        </div>
        <div className="hub-modal-footer">
          {!createdWarning && duplicateWarning && (
            <button
              type="button"
              className="hub-button hub-button-secondary"
              onClick={() => {
                resetDuplicate()
                setNom('')
                setPrenom('')
              }}
            >
              Annuler la création
            </button>
          )}
          <button
            type="button"
            className="hub-button hub-button-secondary"
            onClick={onClose}
            disabled={pending}
          >
            {createdWarning ? 'Fermer' : 'Annuler'}
          </button>
          {createdWarning ? null : (
            <button type="button" className="hub-button" onClick={submit} disabled={pending}>
              {pending
                ? 'Enregistrement…'
                : duplicateWarning
                  ? 'Créer malgré tout'
                  : editing
                    ? 'Enregistrer'
                    : 'Créer la fiche'}
            </button>
          )}
        </div>
      </div>
    </div>
  )
}
