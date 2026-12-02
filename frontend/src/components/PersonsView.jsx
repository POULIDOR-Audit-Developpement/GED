// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

// Onglet « Personnes » — consultation (design 2026-12-02-fiche-personne,
// Task 3, spec §5.2) : recherche lookup debouncée (300 ms, min 2 caractères
// — le backend 422 en dessous, miroir PersonsAdmin/PersonSearchField),
// liste de résultats (nom prénom, pill kind, référence dossier) → clic sur
// un résultat = fiche (PersonFiche). Consultation ouverte à tout utilisateur
// authentifié (l'onglet est visible sans garde de rôle dans App) : le
// serveur applique le seuil dynamique `persons_lookup` et son 403 s'affiche
// banalement (banner) — le front ne devine aucun seuil (anti-goal spec §2).
//
// La liste ne renvoie que les fiches ACTIVES (contrat lookup) : les fiches
// désactivées via Admin → Personnes disparaissent de la recherche.
//
// Entrée secondaire (spec §5.4) : la chip « Fiche » de PersonSearchField
// (dépôt, édition) arrive en prop `seed` { person, nonce } routée par App —
// un nonce force la réouverture même à personne identique (miroir
// documentsSeed). Le bouton retour de la fiche restaure la liste avec
// l'état de recherche conservé (le state vit ICI, la fiche ne remplace
// qu'une section du rendu).
import { useEffect, useState } from 'react'
import { Search } from 'lucide-react'
import { useApiQuery } from '@poulidor/hub-socle'
import PersonFiche from './PersonFiche.jsx'

const KIND_LABELS = { client: 'Client', salarie: 'Salarié' }
// Cap silencieux du lookup (1..50, défaut 15) : demander le max — miroir
// PersonsAdmin (50 lignes couvrent le besoin de consultation v1).
const LOOKUP_LIMIT = 50

export default function PersonsView({ seed }) {
  const [qInput, setQInput] = useState('')
  // Anti-rebond 300 ms — miroir PersonsAdmin (min 2 caractères : 422
  // serveur en dessous, inutile de solliciter l'API).
  const [debouncedQ, setDebouncedQ] = useState('')
  useEffect(() => {
    const timer = setTimeout(() => setDebouncedQ(qInput.trim()), 300)
    return () => clearTimeout(timer)
  }, [qInput])

  // Fiche ouverte : seed du lookup (chip « Fiche ») ou sélection dans la
  // liste. La recherche (qInput/debouncedQ) vit hors de ce state → état
  // conservé au retour.
  const [selected, setSelected] = useState(null)

  // Seed routé par App (chip « Fiche » depuis le dépôt/l'édition) : ouvre
  // la fiche au changement de nonce ET au montage (retour sur l'onglet —
  // convention documentsSeed).
  useEffect(() => {
    if (seed?.nonce === undefined) return
    setSelected(seed.person ?? null)
  }, [seed?.nonce]) // eslint-disable-line react-hooks/exhaustive-deps

  const queryable = debouncedQ.length >= 2
  const personsQuery = useApiQuery({
    // Même clé que PersonsAdmin (même endpoint, mêmes params) : les deux
    // vues partagent le cache TanStack — aucune requête doublée.
    queryKey: ['persons', debouncedQ],
    endpoint: '/api/persons/lookup',
    params: { q: debouncedQ, limit: LOOKUP_LIMIT },
    auth: true,
    enabled: queryable,
  })
  const persons = Array.isArray(personsQuery.data?.results) ? personsQuery.data.results : []

  // Hooks AVANT early-return (convention app) : les queries ci-dessus
  // tournent aussi fiche ouverte (cache chaud au retour).
  if (selected) {
    return <PersonFiche person={selected} onBack={() => setSelected(null)} />
  }

  return (
    <section className="hub-panel hub-panel--padded">
      <div className="hub-toolbar">
        <span style={{ color: 'var(--hub-color-muted)' }}>
          Consultation des identités clients/salariés — cliquez sur une personne pour ouvrir sa
          fiche ({LOOKUP_LIMIT} premiers résultats).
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
          Tapez au moins 2 caractères pour rechercher une personne (clients et salariés de la
          GED).
        </p>
      )}

      {queryable && personsQuery.error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          Impossible de charger les personnes : {personsQuery.error.message}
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
        <ul style={{ listStyle: 'none', margin: 0, padding: 0, display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-2)' }}>
          {persons.map((person) => (
            <li key={`${person.kind}:${person.extId}`}>
              <button
                type="button"
                className="hub-button hub-button-secondary"
                style={{ width: '100%', justifyContent: 'flex-start', textAlign: 'left' }}
                onClick={() =>
                  setSelected({
                    kind: person.kind,
                    extId: person.extId,
                    nom: person.nom,
                    prenom: person.prenom,
                    dossierRef: person.dossierRef ?? null,
                  })
                }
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
                      {KIND_LABELS[person.kind] ?? person.kind}
                    </span>
                    <span style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>
                      {[person.nom, person.prenom].filter(Boolean).join(' ')}
                    </span>
                  </span>
                  {person.dossierRef && (
                    <span
                      style={{
                        color: 'var(--hub-color-muted)',
                        fontSize: 'var(--hub-font-size-sm)',
                      }}
                    >
                      Dossier {person.dossierRef}
                    </span>
                  )}
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </section>
  )
}
