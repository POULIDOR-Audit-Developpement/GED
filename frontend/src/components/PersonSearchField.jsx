import { useEffect, useState } from 'react'
import { Search } from 'lucide-react'
import { useApiQuery } from '@poulidor/hub-socle'
import { formatDateTime, formatDate } from '../lib/format.js'

// Recherche d'identité externe (Task 9, plan 2026-11-22-ged-identities-
// ged-am) : GET /api/persons/lookup (MANAGER — même gating que l'upload qui
// est réservé manager+, cf. routes/persons.rs) avec repli cache local en
// mode dégradé. Utilisé par DocumentUpload pour rattacher les fichiers à
// une identité proxy-metier (ext_kind/ext_id) — les fiches internes n'existent
// plus (CRUD fiches supprimé).
//
// Anti-rebond 300 ms (pattern DocumentsView) : une requête par saisie
// stabilisée. Le kind est optionnel (« Tous ») : null → param omis par
// useApiQuery. `enabled` seulement à 2 caractères ou plus : le backend 422
// en dessous (« Recherche trop courte »), inutile de solliciter l'API.
//
// Sélection : un clic sur un résultat remonte { kind, extId, nom, prenom }
// via onSelected — la carte « identité choisie » et l'envoi FormData
// ext_kind/ext_id vivent dans DocumentUpload.
//
// Dégradé (proxy-metier KO, cache servi) : badge « cache local · date »
// (cachedAt n'est renseigné QUE dans ce mode) ; cache vide → message inline
// « proxy-metier injoignable et cache vide… ». Aucun emoji : icônes Lucide.

const KIND_LABELS = { client: 'Client', salarie: 'Salarié' }

const KIND_OPTIONS = [
  { value: '', label: 'Tous' },
  { value: 'client', label: 'Clients' },
  { value: 'salarie', label: 'Salariés' },
]

export default function PersonSearchField({ onSelected }) {
  const [qInput, setQInput] = useState('')
  const [kind, setKind] = useState('')

  // Recherche q avec anti-rebond (300 ms) — miroir DocumentsView.
  const [debouncedQ, setDebouncedQ] = useState('')
  useEffect(() => {
    const timer = setTimeout(() => setDebouncedQ(qInput.trim()), 300)
    return () => clearTimeout(timer)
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
  const degraded = lookupQuery.data?.degraded === true
  // cachedAt identique pour toute la page servie par le cache : le badge est
  // affiché une fois (réponse), pas par ligne.
  const cachedAt = results.find((result) => result.cachedAt)?.cachedAt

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
            placeholder="Nom, prénom, ville…"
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

      {degraded && (
        <span
          className="hub-badge ged-badge-muted"
          title="proxy-metier injoignable — résultats du cache local (données au moment du dernier contact)."
        >
          Cache local · {formatDateTime(cachedAt)}
        </span>
      )}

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

      {queryable && !lookupQuery.isLoading && !lookupQuery.error && results.length === 0 && (
        <p style={{ margin: 0, color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
          {degraded
            ? 'proxy-metier injoignable et cache vide : seuls les documents généraux sont déposables.'
            : 'Aucune identité trouvée.'}
        </p>
      )}

      {results.length > 0 && (
        <ul style={{ listStyle: 'none', margin: 0, padding: 0 }}>
          {results.map((result) => (
            <li key={`${result.kind}:${result.extId}`}>
              <button
                type="button"
                className="hub-button hub-button-secondary"
                style={{ width: '100%', justifyContent: 'flex-start', textAlign: 'left' }}
                onClick={() =>
                  onSelected({
                    kind: result.kind,
                    extId: result.extId,
                    nom: result.nom,
                    prenom: result.prenom,
                  })
                }
              >
                <span
                  style={{
                    display: 'flex',
                    alignItems: 'center',
                    gap: 'var(--hub-space-2)',
                    minWidth: 0,
                    flexWrap: 'wrap',
                  }}
                >
                  <span className="hub-badge hub-badge--pill">
                    {KIND_LABELS[result.kind] ?? result.kind}
                  </span>
                  <span style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>
                    {[result.nom, result.prenom].filter(Boolean).join(' ')}
                  </span>
                  {(result.ville || result.dateNaissance) && (
                    <span
                      style={{
                        color: 'var(--hub-color-muted)',
                        fontSize: 'var(--hub-font-size-sm)',
                      }}
                    >
                      {[result.ville, result.dateNaissance ? formatDate(result.dateNaissance) : null]
                        .filter(Boolean)
                        .join(' · ')}
                    </span>
                  )}
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}
