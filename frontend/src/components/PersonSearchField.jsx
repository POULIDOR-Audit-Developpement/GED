import { useEffect, useState } from 'react'
import { Contact, Search, UserPlus } from 'lucide-react'
import { useApiMutation, useApiQuery, useAuth } from '@poulidor/hub-socle'
import { formatDate } from '../lib/format.js'
import useThresholds, { atLeast } from '../hooks/useThresholds.js'

// Recherche d'identité LOCALE (design 2026-12-02-ged-identites-locales,
// Task 5) : GET /api/persons/lookup interroge la table `persons` de la GED
// (MANAGER — même gating que l'upload, cf. routes/persons.rs). Plus de
// proxy-metier ni de mode dégradé : `degraded` est toujours false, la
// recherche est locale et toujours disponible. Utilisé par DocumentUpload et
// DocumentEditDialog pour rattacher les documents à une identité
// (ext_kind/ext_id).
//
// Anti-rebond 300 ms (pattern DocumentsView) : une requête par saisie
// stabilisée. Le kind est optionnel (« Tous ») : null → param omis par
// useApiQuery. `enabled` seulement à 2 caractères ou plus : le backend 422
// en dessous (« Recherche trop courte »), inutile de solliciter l'API.
//
// Sélection : un clic sur un résultat remonte { kind, extId, nom, prenom,
// dossierRef } via onSelected — la carte « identité choisie » et l'envoi
// FormData ext_kind/ext_id vivent dans les appelants (dossierRef sert à la
// désambiguïsation des homonymes ; les appelants actuels l'ignorent →
// rétro-compatible).
//
// Création inline (Task 5) : recherche valide sans résultat → ligne
// terminale « Créer « {q} » » ouvrant un mini-formulaire (kind, nom, prénom
// préremplis depuis q, dossier_ref) → POST /api/persons → onSelected(fiche
// créée) + invalidation ['persons'] (admin Personnes) + ['persons-lookup']
// (review : le cache lookup doit reflêter la nouvelle fiche — une création
// doit la faire apparaître dans les AUTRES recherches en cours, et la
// re-création d'un homonyme ne doit pas servir du cache périmé).
// RESET du formulaire inline (review) : il se ferme quand `q` change ou
// qu'un résultat est sélectionné — son préremplissage vient de q et devient
// obsolète dès que la recherche bouge ; réouverture = préremplissage frais.
// La ligne « Créer » n'est affichée que si le rôle passe le seuil courant
// `persons_crud` (défaut manager — sinon 403 au submit, review wave
// finale M2) : composant partagé (DocumentUpload ET DocumentEditDialog),
// le gate vit dans le composant (useThresholds + useAuth), aucune prop.
// Aucun emoji : icônes Lucide.
//
// Chip « Fiche » (design 2026-12-02-fiche-personne, Task 3, spec §5.4) :
// chaque résultat gagne un bouton « Fiche » → callback optionnelle
// `onOpenFiche(person)` — App route vers l'onglet Personnes avec la fiche
// ouverte. Rétro-compatible : sans la prop, aucune chip rendue (les
// appelants qui ne l'implémentent pas gardent leur comportement).

const KIND_LABELS = { client: 'Client', salarie: 'Salarié' }

const KIND_OPTIONS = [
  { value: '', label: 'Tous' },
  { value: 'client', label: 'Clients' },
  { value: 'salarie', label: 'Salariés' },
]

// Préremplissage depuis q : « jean dupont » → prénom Jean, nom Dupont ;
// mot unique → nom (le prénom reste à saisir). Heuristique d'affichage
// seulement — les champs restent éditables et le serveur re-valide (422).
const splitQuery = (q) => {
  const tokens = q.trim().split(/\s+/)
  if (tokens.length >= 2) return { prenom: tokens[0], nom: tokens.slice(1).join(' ') }
  return { prenom: '', nom: q.trim() }
}

export default function PersonSearchField({ onSelected, onOpenFiche }) {
  const [qInput, setQInput] = useState('')
  const [kind, setKind] = useState('')
  // Mini-formulaire de création inline (0 résultat) : null = fermé.
  const [createForm, setCreateForm] = useState(null)

  // Recherche q avec anti-rebond (300 ms) — miroir DocumentsView.
  const [debouncedQ, setDebouncedQ] = useState('')
  useEffect(() => {
    const timer = setTimeout(() => setDebouncedQ(qInput.trim()), 300)
    return () => clearTimeout(timer)
  }, [qInput])

  // Reset du formulaire inline (review) : une nouvelle saisie ferme le
  // mini-formulaire — son préremplissage (splitQuery) vient de q et serait
  // périmé ; une réouverture repart du q courant. (La sélection d'un
  // résultat et le succès de la création ferment aussi, voir onClick /
  // onSuccess.)
  useEffect(() => {
    setCreateForm(null)
  }, [qInput])

  const queryable = debouncedQ.length >= 2
  const lookupQuery = useApiQuery({
    queryKey: ['persons-lookup', { q: debouncedQ, kind }],
    endpoint: '/api/persons/lookup',
    params: { q: debouncedQ, kind: kind || undefined, limit: 8 },
    auth: true,
    enabled: queryable,
  })

  const results = Array.isArray(lookupQuery.data?.results) ? lookupQuery.data.results : []

  // Seuil `persons_crud` (création inline = POST /api/persons) : cachée
  // sous le seuil, affichée seulement quand les valeurs effectives sont
  // chargées (fail-closed — le front ne devine pas, review wave finale M2).
  const { getAppRole } = useAuth()
  const thresholds = useThresholds()
  const canCreate = atLeast(getAppRole(), thresholds?.persons_crud)

  const createPerson = useApiMutation({
    endpoint: '/api/persons',
    method: 'POST',
    // ['persons'] (admin Personnes) + ['persons-lookup'] (review) : les
    // caches de recherche — y compris CELUI-CI — doivent reflêter la fiche
    // créée (sinon une nouvelle fiche n'apparaît pas dans la recherche
    // suivante et un POST répété semble « ne rien faire »).
    invalidateKeys: [['persons'], ['persons-lookup']],
    mutationOptions: {
      onSuccess: (created) => {
        setCreateForm(null)
        onSelected({
          kind: created.kind,
          extId: created.id,
          nom: created.nom,
          prenom: created.prenom,
          dossierRef: created.dossierRef ?? null,
        })
      },
    },
  })

  const openCreateForm = () => {
    const prefill = splitQuery(debouncedQ)
    setCreateForm({
      kind: 'client',
      nom: prefill.nom,
      prenom: prefill.prenom,
      dossierRef: '',
    })
  }

  const submitCreate = (event) => {
    event.preventDefault()
    if (!createForm || createPerson.isPending) return
    createPerson.mutate({
      kind: createForm.kind,
      nom: createForm.nom.trim(),
      prenom: createForm.prenom.trim(),
      dossierRef: createForm.dossierRef.trim() || undefined,
    })
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-2)' }}>
      <div style={{ display: 'flex', gap: 'var(--hub-space-2)' }}>
        <div className="hub-search-input-wrapper" style={{ flex: 1 }}>
          <span className="hub-search-input-icon" aria-hidden="true">
            <Search size={16} className="hub-icon" />
          </span>
          <input
            className="hub-input hub-search-input"
            value={qInput}
            onChange={(event) => setQInput(event.target.value)}
            placeholder="Nom, prénom, référence dossier…"
            aria-label="Rechercher une identité"
          />
        </div>
        <select
          className="hub-select"
          value={kind}
          onChange={(event) => setKind(event.target.value)}
          aria-label="Filtrer par type d'identité"
          style={{ maxWidth: 140 }}
        >
          {KIND_OPTIONS.map((option) => (
            <option key={option.value} value={option.value}>
              {option.label}
            </option>
          ))}
        </select>
      </div>

      {!queryable && (
        <p style={{ margin: 0, color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
          Tapez au moins 2 caractères pour chercher une identité, ou laissez vide pour déposer un
          document général.
        </p>
      )}

      {queryable && lookupQuery.error && (
        <p style={{ margin: 0, color: 'var(--hub-color-danger)', fontSize: 'var(--hub-font-size-sm)' }}>
          Recherche impossible : {lookupQuery.error.message}
        </p>
      )}

      {queryable && lookupQuery.isLoading && (
        <p style={{ margin: 0, color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
          Recherche…
        </p>
      )}

      {results.length > 0 && (
        <ul style={{ listStyle: 'none', margin: 0, padding: 0 }}>
          {results.map((result) => (
            <li
              key={`${result.kind}:${result.extId}`}
              style={{ display: 'flex', gap: 'var(--hub-space-2)', alignItems: 'center' }}
            >
              <button
                type="button"
                className="hub-button hub-button-secondary"
                style={{ flex: 1, justifyContent: 'flex-start', textAlign: 'left' }}
                onClick={() => {
                  // Sélection = le formulaire inline n'a plus de raison
                  // d'être ouvert (review) : fermé avant la remontée.
                  setCreateForm(null)
                  onSelected({
                    kind: result.kind,
                    extId: result.extId,
                    nom: result.nom,
                    prenom: result.prenom,
                    dossierRef: result.dossierRef ?? null,
                  })
                }}
              >
                <span
                  style={{
                    display: 'flex',
                    flexDirection: 'column',
                    alignItems: 'flex-start',
                    gap: 'var(--hub-space-1)',
                    minWidth: 0,
                  }}
                >
                  <span
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      gap: 'var(--hub-space-2)',
                      flexWrap: 'wrap',
                    }}
                  >
                    <span className="hub-badge hub-badge--pill">
                      {KIND_LABELS[result.kind] ?? result.kind}
                    </span>
                    <span style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>
                      {[result.nom, result.prenom].filter(Boolean).join(' ')}
                    </span>
                    {result.dateNaissance && (
                      <span
                        style={{
                          color: 'var(--hub-color-muted)',
                          fontSize: 'var(--hub-font-size-sm)',
                        }}
                      >
                        {formatDate(result.dateNaissance)}
                      </span>
                    )}
                  </span>
                  {result.dossierRef && (
                    <span
                      style={{
                        color: 'var(--hub-color-muted)',
                        fontSize: 'var(--hub-font-size-sm)',
                      }}
                    >
                      Dossier {result.dossierRef}
                    </span>
                  )}
                </span>
              </button>
              {onOpenFiche && (
                <button
                  type="button"
                  className="hub-button hub-button-secondary hub-button--sm"
                  onClick={() =>
                    onOpenFiche({
                      kind: result.kind,
                      extId: result.extId,
                      nom: result.nom,
                      prenom: result.prenom,
                      dossierRef: result.dossierRef ?? null,
                    })
                  }
                  title="Ouvrir la fiche de la personne"
                  aria-label={`Ouvrir la fiche de ${[result.nom, result.prenom].filter(Boolean).join(' ')}`}
                >
                  <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                    <Contact size={14} className="hub-icon" aria-hidden="true" />
                    Fiche
                  </span>
                </button>
              )}
            </li>
          ))}
        </ul>
      )}

      {queryable && !lookupQuery.isLoading && !lookupQuery.error && results.length === 0 && (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-2)' }}>
          <p style={{ margin: 0, color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
            Aucune identité trouvée.
          </p>
          {!createForm && canCreate && (
            <button
              type="button"
              className="hub-button hub-button-secondary"
              style={{ justifyContent: 'flex-start' }}
              onClick={openCreateForm}
            >
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                <UserPlus size={14} className="hub-icon" aria-hidden="true" />
                Créer « {debouncedQ} »
              </span>
            </button>
          )}
        </div>
      )}

      {createForm && (
        <form
          onSubmit={submitCreate}
          aria-label="Créer une identité"
          style={{
            display: 'flex',
            flexDirection: 'column',
            gap: 'var(--hub-space-2)',
            padding: 'var(--hub-space-3)',
            border: '1px solid var(--hub-color-border)',
            borderRadius: 'var(--radius-hub)',
          }}
        >
          {createPerson.error && (
            <div className="hub-alert hub-alert-danger" role="alert">
              {createPerson.error.message}
            </div>
          )}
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
              placeholder="Désambiguïsation des homonymes"
            />
          </label>
          <div style={{ display: 'flex', gap: 'var(--hub-space-2)', justifyContent: 'flex-end' }}>
            <button
              type="button"
              className="hub-button hub-button-secondary"
              onClick={() => setCreateForm(null)}
              disabled={createPerson.isPending}
            >
              Annuler
            </button>
            <button
              type="submit"
              className="hub-button"
              disabled={createPerson.isPending || !createForm.nom.trim() || !createForm.prenom.trim()}
            >
              {createPerson.isPending ? 'Création…' : 'Créer et rattacher'}
            </button>
          </div>
        </form>
      )}
    </div>
  )
}
