import { useState } from 'react'
import { Plus, Pencil, Trash2 } from 'lucide-react'
import { useApiMutation, useApiQuery } from '@poulidor/hub-socle'
import ConfirmDialog from './ConfirmDialog.jsx'

// Administration des types de documents (Task 12, spec §6) — visible admin
// uniquement (garde gérée par App via useAuth.hasMinRole('admin') ; le
// backend re-vérifie : écritures gated ADMIN, 403 byte-exact sinon).
//
// CRUD : POST/PUT /api/document-types (code, libellé, applies_to, sort_order),
// DELETE = désactivation logique. 422 « Code déjà utilisé » et 409
// « Type utilisé par des documents » affichés tels quels.
//
// ÉCART DOCUMENTÉ : la ré-ACTIVATION d'un type désactivé n'existe pas côté
// API (le PUT ne porte pas `actif` et ne touche que les lignes actives,
// contrat Task 6) — l'UI l'indique sous la liste des types désactivés.

const APPLIES_LABELS = { client: 'Fiches clients', salarie: 'Fiches salariés', both: 'Toutes les fiches' }

function TypeForm({ type, onClose }) {
  const [code, setCode] = useState(type?.code ?? '')
  const [libelle, setLibelle] = useState(type?.libelle ?? '')
  const [appliesTo, setAppliesTo] = useState(type?.applies_to ?? 'both')
  const [sortOrder, setSortOrder] = useState(type?.sort_order ?? 0)

  const invalidate = [['document-types']]
  const createType = useApiMutation({
    endpoint: '/api/document-types',
    method: 'POST',
    invalidateKeys: invalidate,
    mutationOptions: { onSuccess: onClose },
  })
  const updateType = useApiMutation({
    endpoint: ({ id, body }) => `/api/document-types/${id}`,
    method: 'PUT',
    invalidateKeys: invalidate,
    mutationOptions: { onSuccess: onClose },
  })
  const mutation = createType.isPending || updateType.isPending ? { pending: true } : null
  const error = createType.error || updateType.error
  const pending = Boolean(mutation)

  const submit = (event) => {
    event.preventDefault()
    const body = {
      code: code.trim(),
      libelle: libelle.trim(),
      applies_to: appliesTo,
      sort_order: Number(sortOrder) || 0,
    }
    if (type) updateType.mutate({ id: type.id, body })
    else createType.mutate(body)
  }

  return (
    <div className="hub-modal-backdrop" onClick={pending ? undefined : onClose}>
      <div
        className="hub-modal hub-modal--sm"
        role="dialog"
        aria-modal="true"
        aria-label={type ? 'Modifier le type' : 'Nouveau type de document'}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="hub-modal-header">
          <h2 className="hub-modal-title">
            {type ? `Modifier « ${type.libelle} »` : 'Nouveau type de document'}
          </h2>
        </div>
        <div className="hub-modal-body">
          {error && (
            <div className="hub-alert hub-alert-danger" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
              {error.message}
            </div>
          )}
          <label className="hub-field">
            <span className="hub-label">Libellé *</span>
            <input className="hub-input" value={libelle} onChange={(event) => setLibelle(event.target.value)} autoFocus />
          </label>
          <label className="hub-field">
            <span className="hub-label">Code *</span>
            <input
              className="hub-input"
              value={code}
              onChange={(event) => setCode(event.target.value)}
              placeholder="ex. contrat"
              disabled={Boolean(type)}
              title={type ? 'Le code identifie le type — modifiable avec prudence (unicité).' : undefined}
            />
          </label>
          <label className="hub-field">
            <span className="hub-label">S'applique à *</span>
            <select className="hub-select" value={appliesTo} onChange={(event) => setAppliesTo(event.target.value)}>
              <option value="both">Toutes les fiches</option>
              <option value="client">Fiches clients</option>
              <option value="salarie">Fiches salariés</option>
            </select>
          </label>
          <label className="hub-field">
            <span className="hub-label">Ordre d'affichage</span>
            <input
              type="number"
              className="hub-input"
              value={sortOrder}
              onChange={(event) => setSortOrder(event.target.value)}
            />
          </label>
        </div>
        <div className="hub-modal-footer">
          <button type="button" className="hub-button hub-button-secondary" onClick={onClose} disabled={pending}>
            Annuler
          </button>
          <button type="button" className="hub-button" onClick={submit} disabled={pending || !code.trim() || !libelle.trim()}>
            {pending ? 'Enregistrement…' : 'Enregistrer'}
          </button>
        </div>
      </div>
    </div>
  )
}

export default function AdminView() {
  const [formState, setFormState] = useState(null) // { type } | {} pour création
  const [toDisable, setToDisable] = useState(null)

  const typesQuery = useApiQuery({
    queryKey: ['document-types'],
    endpoint: '/api/document-types',
    auth: true,
  })
  const types = Array.isArray(typesQuery.data) ? typesQuery.data : []

  const disableType = useApiMutation({
    endpoint: ({ id }) => `/api/document-types/${id}`,
    method: 'DELETE',
    invalidateKeys: [['document-types']],
  })

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-4)' }}>
      <section className="hub-panel hub-panel--padded">
        <div className="hub-toolbar">
          <span style={{ color: 'var(--hub-color-muted)' }}>
            Types de documents proposés au dépôt et aux filtres.
          </span>
          <button type="button" className="hub-button" onClick={() => setFormState({})}>
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
              <Plus size={16} /> Nouveau type
            </span>
          </button>
        </div>

        {typesQuery.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            Impossible de charger les types : {typesQuery.error.message}
          </div>
        )}
        {disableType.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            {disableType.error.message}
          </div>
        )}

        {typesQuery.isLoading ? (
          <p style={{ color: 'var(--hub-color-muted)' }}>Chargement des types…</p>
        ) : (
          <div style={{ overflowX: 'auto' }}>
            <table className="hub-table hub-table--compact">
              <thead>
                <tr>
                  <th>Libellé</th>
                  <th>Code</th>
                  <th>S'applique à</th>
                  <th>Ordre</th>
                  <th>Statut</th>
                  <th>Actions</th>
                </tr>
              </thead>
              <tbody>
                {types.map((type) => (
                  <tr key={type.id} style={type.actif ? undefined : { opacity: 0.6 }}>
                    <td style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>{type.libelle}</td>
                    <td>{type.code}</td>
                    <td>{APPLIES_LABELS[type.applies_to] ?? type.applies_to}</td>
                    <td>{type.sort_order}</td>
                    <td>
                      {type.actif ? (
                        <span className="hub-badge hub-badge-success">Actif</span>
                      ) : (
                        <span className="hub-badge">Désactivé</span>
                      )}
                    </td>
                    <td>
                      <div style={{ display: 'flex', gap: 'var(--hub-space-1)' }}>
                        <button
                          type="button"
                          className="hub-button hub-button-secondary hub-button--sm"
                          onClick={() => setFormState({ type })}
                          title="Modifier le type"
                        >
                          <Pencil size={14} />
                        </button>
                        {type.actif && (
                          <button
                            type="button"
                            className="hub-button hub-button--danger hub-button--sm"
                            onClick={() => setToDisable(type)}
                            title="Désactiver le type"
                            disabled={disableType.isPending}
                          >
                            <Trash2 size={14} />
                          </button>
                        )}
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
        {types.some((type) => !type.actif) && (
          <p style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
            Les types désactivés restent listés (documents historiques) ; la réactivation n'est
            pas disponible dans cette version.
          </p>
        )}
      </section>

      {formState && (
        <TypeForm
          type={formState.type ?? null}
          onClose={() => setFormState(null)}
        />
      )}

      <ConfirmDialog
        open={Boolean(toDisable)}
        title={`Désactiver le type « ${toDisable?.libelle ?? ''} » ?`}
        confirmLabel="Désactiver"
        danger
        pending={disableType.isPending}
        onClose={() => setToDisable(null)}
        onConfirm={() => {
          if (!toDisable) return
          disableType.mutate(
            { id: toDisable.id },
            { onSettled: () => setToDisable(null) },
          )
        }}
      >
        <p>
          Le type disparaît des sélecteurs de dépôt. Si des documents l'utilisent, la
          désactivation sera refusée (« Type utilisé par des documents »).
        </p>
      </ConfirmDialog>
    </div>
  )
}
