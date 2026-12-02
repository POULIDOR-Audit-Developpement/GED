// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

// Admin « Personnes » (design 2026-12-02-ged-identites-locales, Task 7) —
// gestion des identités locales clients/salariés, miroir de l'onglet
// Habilitations (AdminView) : recherche lookup debouncée (300 ms, min
// 2 caractères — le backend 422 en dessous, miroir PersonSearchField),
// tableau hub-table (nom/prénom, badge kind, dossier_ref, toggle actif via
// ConfirmDialog, éditer, supprimer via ConfirmDialog).
//
// Contrats (backend stable, routes/persons.rs) :
// - lookup → fiches ACTIVES seulement : désactiver une fiche (ConfirmDialog
//   préalable — irréversible via l'UI) la fait disparaître de cette liste ET
//   de toutes les recherches (comportement voulu, spec §5.4) ; la
//   réactivation n'est pas exposée dans l'UI v1
//   (aucune route de liste des inactives) ;
// - PUT = remplacement complet {kind, nom, prenom, dossierRef?, notes?,
//   actif?} : `notes` n'est pas exposé par le lookup (clés épinglées) —
//   l'édition ne le transmet pas (remis à NULL). Champ API-only en v1 :
//   aucune voie d'écriture UI n'a jamais alimenté notes ;
// - DELETE → 204, ou 409 si des documents sont rattachés : le `detail`
//   serveur (« Impossible : N document(s) rattaché(s) à cette personne »)
//   est affiché tel quel dans le banner (formatApiError du socle).
//
// Invalidation croisée (spec §5.4) : ['persons'] (cette vue) +
// ['persons-lookup'] (caches des champs de recherche upload/édition) +
// ['documents'] / ['document'] — un renommage propage le snapshot
// ext_nom/ext_prenom aux documents rattachés (serveur) : listes, détail
// et panneau métadonnées suivent sans rechargement.
import { useEffect, useState } from 'react'
import { Pencil, Search, Trash2 } from 'lucide-react'
import { useApiMutation, useApiQuery } from '@poulidor/hub-socle'
import ConfirmDialog from './ConfirmDialog.jsx'

const KIND_LABELS = { client: 'Client', salarie: 'Salarié' }
// Cap silencieux du lookup (1..50, défaut 15) : demander le max — l'admin
// cherche précisément (min 2 caractères), 50 lignes couvrent le besoin v1.
const LOOKUP_LIMIT = 50

// Dialogue d'édition (miroir TypeForm/DocumentEditDialog) — nom, prénom,
// référence dossier ; le kind reste affiché (badge) mais non éditable v1
// (le renommage seul est propagé aux documents). dossier_ref vide = remise
// à NULL (omission de la clé → None serveur).
function PersonEditForm({ person, onClose }) {
  const [nom, setNom] = useState(person.nom ?? '')
  const [prenom, setPrenom] = useState(person.prenom ?? '')
  const [dossierRef, setDossierRef] = useState(person.dossierRef ?? '')

  const updatePerson = useApiMutation({
    endpoint: ({ id, body }) => `/api/persons/${id}`,
    method: 'PUT',
    invalidateKeys: [['persons'], ['persons-lookup'], ['documents'], ['document']],
    mutationOptions: { onSuccess: onClose },
  })

  const submit = (event) => {
    event.preventDefault()
    if (!nom.trim() || !prenom.trim() || updatePerson.isPending) return
    updatePerson.mutate({
      id: person.extId,
      body: {
        kind: person.kind,
        nom: nom.trim(),
        prenom: prenom.trim(),
        // Chaîne vide → clé omise → remise à NULL côté serveur.
        dossierRef: dossierRef.trim() || undefined,
      },
    })
  }

  return (
    <div className="hub-modal-backdrop" onClick={updatePerson.isPending ? undefined : onClose}>
      <div
        className="hub-modal hub-modal--sm"
        role="dialog"
        aria-modal="true"
        aria-label="Modifier la personne"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="hub-modal-header">
          <h2 className="hub-modal-title">Modifier « {[person.nom, person.prenom].filter(Boolean).join(' ')} »</h2>
        </div>
        <div className="hub-modal-body">
          {updatePerson.error && (
            <div className="hub-alert hub-alert-danger" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
              {updatePerson.error.message}
            </div>
          )}
          <label className="hub-field">
            <span className="hub-label">Nom *</span>
            <input className="hub-input" value={nom} onChange={(event) => setNom(event.target.value)} autoFocus />
          </label>
          <label className="hub-field">
            <span className="hub-label">Prénom *</span>
            <input className="hub-input" value={prenom} onChange={(event) => setPrenom(event.target.value)} />
          </label>
          <label className="hub-field">
            <span className="hub-label">Référence dossier (optionnel)</span>
            <input
              className="hub-input"
              value={dossierRef}
              onChange={(event) => setDossierRef(event.target.value)}
              placeholder="Désambiguïsation des homonymes"
            />
            <span className="text-muted text-xs">
              Propagée aux documents rattachés (snapshot nom/prénom) et à la recherche Meili.
            </span>
          </label>
        </div>
        <div className="hub-modal-footer">
          <button type="button" className="hub-button hub-button-secondary" onClick={onClose} disabled={updatePerson.isPending}>
            Annuler
          </button>
          <button
            type="button"
            className="hub-button"
            onClick={submit}
            disabled={updatePerson.isPending || !nom.trim() || !prenom.trim()}
          >
            {updatePerson.isPending ? 'Enregistrement…' : 'Enregistrer'}
          </button>
        </div>
      </div>
    </div>
  )
}

export default function PersonsAdmin() {
  const [qInput, setQInput] = useState('')
  // Anti-rebond 300 ms — miroir PersonSearchField (min 2 caractères : 422
  // serveur en dessous, inutile de solliciter l'API).
  const [debouncedQ, setDebouncedQ] = useState('')
  useEffect(() => {
    const timer = setTimeout(() => setDebouncedQ(qInput.trim()), 300)
    return () => clearTimeout(timer)
  }, [qInput])

  const queryable = debouncedQ.length >= 2
  const personsQuery = useApiQuery({
    queryKey: ['persons', debouncedQ],
    endpoint: '/api/persons/lookup',
    params: { q: debouncedQ, limit: LOOKUP_LIMIT },
    auth: true,
    enabled: queryable,
  })
  const persons = Array.isArray(personsQuery.data?.results) ? personsQuery.data.results : []

  // Désactivation (toggle) : PUT complet actif=false — mêmes invalidations
  // que l'édition (la fiche disparaît du lookup et des recherches).
  const deactivatePerson = useApiMutation({
    endpoint: ({ id, body }) => `/api/persons/${id}`,
    method: 'PUT',
    invalidateKeys: [['persons'], ['persons-lookup'], ['documents'], ['document']],
  })
  // Suppression dure : 409 serveur si des documents sont rattachés — le
  // `detail` est affiché tel quel (banner ci-dessous).
  const deletePerson = useApiMutation({
    endpoint: ({ id }) => `/api/persons/${id}`,
    method: 'DELETE',
    invalidateKeys: [['persons'], ['persons-lookup'], ['documents'], ['document']],
  })

  const [editing, setEditing] = useState(null)
  const [toDelete, setToDelete] = useState(null)
  // Désactivation : confirmation préalable — irréversible via l'UI (lookup =
  // actives only, aucune liste des inactives), on ne décoche pas à l'aveugle.
  const [toDeactivate, setToDeactivate] = useState(null)

  return (
    <section className="hub-panel hub-panel--padded">
      <div className="hub-toolbar">
        <span style={{ color: 'var(--hub-color-muted)' }}>
          Identités clients/salariés de la GED — recherche parmi les fiches actives
          ({LOOKUP_LIMIT} premiers résultats).
        </span>
      </div>

      <div className="hub-search-input-wrapper" style={{ maxWidth: 420, marginBottom: 'var(--hub-space-3)' }}>
        <span className="hub-search-input-icon" aria-hidden="true">
          <Search size={16} className="hub-icon" />
        </span>
        <input
          className="hub-input hub-search-input"
          value={qInput}
          onChange={(event) => setQInput(event.target.value)}
          placeholder="Nom, prénom, référence dossier…"
          aria-label="Rechercher une personne"
        />
      </div>

      {!queryable && (
        <p style={{ margin: 0, color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
          Tapez au moins 2 caractères pour lister les personnes (les fiches créées depuis le dépôt
          ou la carte suggestion apparaissent ici).
        </p>
      )}

      {queryable && personsQuery.error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          Impossible de charger les personnes : {personsQuery.error.message}
        </div>
      )}

      {(deactivatePerson.error || deletePerson.error) && (
        <div className="hub-alert hub-alert-danger" role="alert">
          {deactivatePerson.error ? deactivatePerson.error.message : deletePerson.error.message}
        </div>
      )}

      {queryable && personsQuery.isLoading && (
        <p style={{ color: 'var(--hub-color-muted)' }}>Recherche…</p>
      )}

      {queryable && !personsQuery.isLoading && !personsQuery.error && persons.length === 0 && (
        <p style={{ color: 'var(--hub-color-muted)' }}>
          Aucune fiche active pour « {debouncedQ} » — créez-en une depuis le dépôt de documents
          (champ « Identité liée »).
        </p>
      )}

      {persons.length > 0 && (
        <div style={{ overflowX: 'auto' }}>
          <table className="hub-table hub-table--compact">
            <thead>
              <tr>
                <th>Personne</th>
                <th>Type</th>
                <th>Référence dossier</th>
                <th>Active</th>
                <th>Actions</th>
              </tr>
            </thead>
            <tbody>
              {persons.map((person) => (
                <tr key={person.extId}>
                  <td style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>
                    {[person.nom, person.prenom].filter(Boolean).join(' ')}
                  </td>
                  <td>
                    <span className="hub-badge hub-badge--pill">
                      {KIND_LABELS[person.kind] ?? person.kind}
                    </span>
                  </td>
                  <td>{person.dossierRef || <span style={{ color: 'var(--hub-color-muted)' }}>—</span>}</td>
                  <td>
                    {/* Toggle actif : le lookup ne liste QUE les actives —
                        décocher ouvre la confirmation de désactivation (la
                        fiche disparaît ensuite de la liste et des
                        recherches, documents rattachés conservés). */}
                    <label className="hub-switch">
                      <input
                        type="checkbox"
                        checked
                        disabled={deactivatePerson.isPending}
                        onChange={() => setToDeactivate(person)}
                        aria-label={`Désactiver la fiche ${[person.nom, person.prenom].filter(Boolean).join(' ')}`}
                      />
                      <span className="text-muted text-xs">Oui</span>
                    </label>
                  </td>
                  <td>
                    <div style={{ display: 'flex', gap: 'var(--hub-space-1)' }}>
                      <button
                        type="button"
                        className="hub-button hub-button-secondary hub-button--sm"
                        onClick={() => setEditing(person)}
                        title="Modifier la personne"
                      >
                        <Pencil size={14} />
                      </button>
                      <button
                        type="button"
                        className="hub-button hub-button--danger hub-button--sm"
                        onClick={() => setToDelete(person)}
                        disabled={deletePerson.isPending}
                        title="Supprimer définitivement (refusée si des documents sont rattachés)"
                      >
                        <Trash2 size={14} />
                      </button>
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {editing && <PersonEditForm person={editing} onClose={() => setEditing(null)} />}

      <ConfirmDialog
        open={Boolean(toDelete)}
        title={`Supprimer « ${toDelete ? [toDelete.nom, toDelete.prenom].filter(Boolean).join(' ') : ''} » ?`}
        confirmLabel="Supprimer"
        danger
        pending={deletePerson.isPending}
        onClose={() => setToDelete(null)}
        onConfirm={() => {
          if (!toDelete) return
          deletePerson.mutate(
            { id: toDelete.extId },
            { onSettled: () => setToDelete(null) },
          )
        }}
      >
        <p>
          Suppression définitive de la fiche. Si des documents y sont rattachés, le serveur la
          refusera (« Impossible : N document(s) rattaché(s) à cette personne ») — désactivez-la
          alors plutôt (toggle ci-dessus).
        </p>
      </ConfirmDialog>

      <ConfirmDialog
        open={Boolean(toDeactivate)}
        title={`Désactiver « ${toDeactivate ? [toDeactivate.prenom, toDeactivate.nom].filter(Boolean).join(' ') : ''} » ?`}
        confirmLabel="Désactiver"
        pending={deactivatePerson.isPending}
        onClose={() => setToDeactivate(null)}
        onConfirm={() => {
          if (!toDeactivate) return
          deactivatePerson.mutate(
            {
              id: toDeactivate.extId,
              body: {
                kind: toDeactivate.kind,
                nom: toDeactivate.nom,
                prenom: toDeactivate.prenom,
                dossierRef: toDeactivate.dossierRef || undefined,
                actif: false,
              },
            },
            { onSettled: () => setToDeactivate(null) },
          )
        }}
      >
        <p>
          Les documents rattachés conservent leur rattachement, mais la personne n'apparaîtra plus
          dans la recherche.
        </p>
      </ConfirmDialog>
    </section>
  )
}
