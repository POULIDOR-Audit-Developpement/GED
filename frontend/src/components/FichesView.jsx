import { useEffect, useState } from 'react'
import { Eye, Pencil, Plus, Search, Trash2, Users } from 'lucide-react'
import { useApiMutation, useApiQuery } from '@poulidor/hub-socle'
import { formatDate } from '../lib/format.js'
import ConfirmDialog from './ConfirmDialog.jsx'
import Pagination from './Pagination.jsx'
import PersonForm from './PersonForm.jsx'

// Fiches clients / salariés (spec §6) — sous-onglets, liste paginée SERVEUR
// (page/page_size), recherche q (nom/prénom/dossier_ref côté backend).
// queryKey hiérarchique ["persons", {kind, q, page}] du plan.
export default function FichesView({ canWrite, searchSeed, onOpenPerson }) {
  const [kind, setKind] = useState('client')
  const [qInput, setQInput] = useState('')
  const [q, setQ] = useState('')
  const [page, setPage] = useState(1)
  const [formState, setFormState] = useState(null) // { person } | { kind } pour création/édition
  const [toDelete, setToDelete] = useState(null)

  // Recherche globale du dashboard : le seed (q + nonce) réinitialise la liste.
  useEffect(() => {
    if (searchSeed?.nonce === undefined) return
    setQInput(searchSeed.q || '')
    setQ(searchSeed.q || '')
    setPage(1)
  }, [searchSeed?.nonce]) // eslint-disable-line react-hooks/exhaustive-deps

  const personsQuery = useApiQuery({
    queryKey: ['persons', { kind, q, page }],
    endpoint: '/api/persons',
    params: { kind, q: q || undefined, page, page_size: 20 },
    auth: true,
  })

  const archivePerson = useApiMutation({
    endpoint: ({ id }) => `/api/persons/${id}`,
    method: 'DELETE',
    invalidateKeys: [['persons'], ['person']],
  })

  const persons = personsQuery.data?.items ?? []
  const total = personsQuery.data?.total ?? 0

  const changeKind = (nextKind) => {
    setKind(nextKind)
    setPage(1)
  }

  const confirmDelete = () => {
    if (!toDelete) return
    archivePerson.mutate(
      { id: toDelete.id },
      {
        onSettled: () => setToDelete(null),
      },
    )
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-4)' }}>
      <div className="hub-segmented" style={{ display: 'flex', alignSelf: 'flex-start' }}>
        <button type="button" aria-pressed={kind === 'client'} onClick={() => changeKind('client')}>
          Clients
        </button>
        <button type="button" aria-pressed={kind === 'salarie'} onClick={() => changeKind('salarie')}>
          Salariés
        </button>
      </div>

      <section className="hub-panel hub-panel--padded">
        <div className="hub-toolbar">
          <div className="hub-search-input-wrapper" style={{ maxWidth: 360 }}>
            <span className="hub-search-input-icon" aria-hidden="true">
              <Search size={16} />
            </span>
            <input
              className="hub-input hub-search-input"
              value={qInput}
              onChange={(event) => {
                setQInput(event.target.value)
                setPage(1)
              }}
              onKeyDown={(event) => {
                if (event.key === 'Enter') setQ(qInput.trim())
              }}
              onBlur={() => setQ(qInput.trim())}
              placeholder={`Rechercher une fiche ${kind === 'client' ? 'client' : 'salarié'} (nom, prénom, dossier)…`}
              aria-label="Rechercher une fiche"
            />
          </div>
          {canWrite && (
            <button
              type="button"
              className="hub-button"
              onClick={() => setFormState({ kind })}
            >
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                <Plus size={16} /> Nouvelle fiche
              </span>
            </button>
          )}
        </div>

        {personsQuery.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            Impossible de charger les fiches : {personsQuery.error.message}
          </div>
        )}
        {archivePerson.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            Suppression impossible : {archivePerson.error.message}
          </div>
        )}

        {personsQuery.isLoading ? (
          <p style={{ color: 'var(--hub-color-muted)' }}>Chargement des fiches…</p>
        ) : persons.length === 0 ? (
          <div className="hub-empty-state">
            <div className="hub-empty-state-icon" aria-hidden="true">
              <Users size={24} strokeWidth={1.5} />
            </div>
            <div>
              <p className="hub-empty-state-title">Aucune fiche</p>
              <p className="hub-empty-state-description">
                {q
                  ? 'Aucune fiche ne correspond à cette recherche.'
                  : canWrite
                    ? 'Créez la première fiche pour classer vos documents.'
                    : 'Aucune fiche enregistrée pour le moment.'}
              </p>
            </div>
          </div>
        ) : (
          <>
            <div style={{ overflowX: 'auto' }}>
              <table className="hub-table hub-table--compact">
                <thead>
                  <tr>
                    <th>Nom</th>
                    <th>Prénom</th>
                    <th>Dossier</th>
                    <th>Créée le</th>
                    <th>Statut</th>
                    <th>Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {persons.map((person) => (
                    <tr key={person.id}>
                      <td style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>{person.nom}</td>
                      <td>{person.prenom}</td>
                      <td>{person.dossier_ref || '—'}</td>
                      <td>{formatDate(person.created_at)}</td>
                      <td>
                        {person.actif ? (
                          <span className="hub-badge hub-badge-success">Active</span>
                        ) : (
                          <span className="hub-badge">Archivée</span>
                        )}
                      </td>
                      <td>
                        <div style={{ display: 'flex', gap: 'var(--hub-space-1)' }}>
                          <button
                            type="button"
                            className="hub-button hub-button-secondary hub-button--sm"
                            onClick={() => onOpenPerson(person.id)}
                            title="Consulter la fiche"
                          >
                            <Eye size={14} />
                          </button>
                          {canWrite && (
                            <>
                              <button
                                type="button"
                                className="hub-button hub-button-secondary hub-button--sm"
                                onClick={() => setFormState({ person })}
                                title="Modifier la fiche"
                              >
                                <Pencil size={14} />
                              </button>
                              <button
                                type="button"
                                className="hub-button hub-button--danger hub-button--sm"
                                onClick={() => setToDelete(person)}
                                title="Archiver ou supprimer la fiche"
                                disabled={archivePerson.isPending}
                              >
                                <Trash2 size={14} />
                              </button>
                            </>
                          )}
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <Pagination page={page} pageSize={20} total={total} onPage={setPage} />
          </>
        )}
      </section>

      {formState && (
        <PersonForm
          kind={formState.person ? formState.person.kind : formState.kind}
          person={formState.person ?? null}
          onClose={() => setFormState(null)}
          onSaved={() => setFormState(null)}
        />
      )}

      <ConfirmDialog
        open={Boolean(toDelete)}
        title={`Supprimer la fiche de ${toDelete?.nom ?? ''} ${toDelete?.prenom ?? ''} ?`}
        confirmLabel="Supprimer"
        danger
        pending={archivePerson.isPending}
        onClose={() => setToDelete(null)}
        onConfirm={confirmDelete}
      >
        <p>
          Si la fiche porte des documents, elle sera <strong>archivée</strong> (conservée avec son
          historique). Sinon, elle sera définitivement supprimée.
        </p>
      </ConfirmDialog>
    </div>
  )
}
