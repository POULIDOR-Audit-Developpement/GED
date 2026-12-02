// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

// Onglet Admin « Paramètres » (design 2026-12-02-fiche-personne, Task 4) —
// carte « Seuils de rôles » : les 4 seuils runtime (table role_thresholds,
// migration 018) éditables par l'admin. Une ligne par seuil : opération +
// description (servies par GET /api/admin/thresholds — {key, min_role,
// default, description}, source de vérité) + select rôle minimum
// (viewer/user/manager/admin) + Enregistrer par ligne (PUT
// /api/admin/thresholds/{key} — 404 clé inconnue, 422 rôle inconnu,
// 403 non-admin : affichés tels quels dans le banner).
//
// Application IMMÉDIATE côté serveur (lecture sans cache par requête gate,
// sans redémarrage — épinglé par test backend). L'écriture invalide
// ['thresholds'] : les boutons gated de l'app (onglet Personnes, fiche,
// dépôt) reflètent le nouveau seuil sans rechargement. Le front ne devine
// rien : les valeurs affichées sont celles du serveur.
//
// Sécurité : l'onglet Admin est déjà admin-only (garde App + route_layer
// ADMIN côté backend qui re-vérifie — 403 byte-exact hub-client bannalisé).
import { useEffect, useState } from 'react'
import { useApiMutation, useApiQuery } from '@poulidor/hub-socle'

const ROLE_OPTIONS = [
  { value: 'viewer', label: 'Viewer' },
  { value: 'user', label: 'User' },
  { value: 'manager', label: 'Manager' },
  { value: 'admin', label: 'Admin' },
]

// Libellés d'opération (colonne) — la description métier vient du serveur
// (champ `description`). Repli : la clé brute (une clé future non prévue
// resterait affichée et éditable plutôt qu'absente).
const OPERATION_LABELS = {
  persons_lookup: 'Recherche de personnes',
  documents_upload: 'Dépôt de documents',
  documents_edit: 'Édition de documents',
  persons_crud: 'Gestion des fiches personnes',
}

export default function ThresholdsAdmin() {
  const thresholdsQuery = useApiQuery({
    queryKey: ['admin', 'thresholds'],
    endpoint: '/api/admin/thresholds',
    auth: true,
  })
  const rows = Array.isArray(thresholdsQuery.data) ? thresholdsQuery.data : []

  // Brouillon de sélection par clé : initialisé depuis la liste serveur,
  // conservé entre deux refetch — le select ne « saute » pas pendant un
  // chargement ni après une invalidation (état immuable : nouvel objet).
  const [drafts, setDrafts] = useState({})
  useEffect(() => {
    if (rows.length === 0) return
    setDrafts((previous) => {
      const next = {}
      for (const row of rows) {
        next[row.key] = row.key in previous ? previous[row.key] : row.min_role
      }
      return next
    })
  }, [rows])

  const setThreshold = useApiMutation({
    endpoint: ({ key }) => `/api/admin/thresholds/${key}`,
    method: 'PUT',
    // ['admin', 'thresholds'] : cette liste ; ['thresholds'] : les valeurs
    // effectives consommées par les boutons gated de l'app (effet
    // immédiat perçu sans rechargement).
    invalidateKeys: [['admin', 'thresholds'], ['thresholds']],
  })

  const save = (row) => {
    const value = drafts[row.key]
    if (!value || value === row.min_role || setThreshold.isPending) return
    setThreshold.mutate({ key: row.key, body: { min_role: value } })
  }

  const dirtyCount = rows.filter((row) => drafts[row.key] !== row.min_role).length

  return (
    <section className="hub-panel hub-panel--padded">
      <h2 style={{ fontSize: 'var(--hub-font-size-lg)', margin: '0 0 var(--hub-space-2)' }}>
        Seuils de rôles
      </h2>
      <p style={{ margin: '0 0 var(--hub-space-3)', color: 'var(--hub-color-muted)' }}>
        Rôle minimum requis pour chaque opération (hiérarchie viewer &lt; user &lt; manager &lt;
        admin) — appliqué immédiatement, sans redémarrage.
      </p>

      {thresholdsQuery.error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          Impossible de charger les seuils : {thresholdsQuery.error.message}
        </div>
      )}
      {setThreshold.error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          {setThreshold.error.message}
        </div>
      )}
      {setThreshold.isSuccess && setThreshold.data?.key && (
        <div className="hub-alert hub-alert-success" role="status">
          Seuil « {OPERATION_LABELS[setThreshold.data.key] ?? setThreshold.data.key} » appliqué :
          rôle minimum {setThreshold.data.min_role}.
        </div>
      )}

      {thresholdsQuery.isLoading ? (
        <p style={{ color: 'var(--hub-color-muted)' }}>Chargement des seuils…</p>
      ) : (
        <div style={{ overflowX: 'auto' }}>
          <table className="hub-table hub-table--compact">
            <thead>
              <tr>
                <th>Opération</th>
                <th>Description</th>
                <th>Rôle minimum</th>
                <th>Défaut</th>
                <th>Actions</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((row) => {
                const draft = drafts[row.key] ?? row.min_role
                const dirty = draft !== row.min_role
                return (
                  <tr key={row.key}>
                    <td style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>
                      {OPERATION_LABELS[row.key] ?? row.key}
                    </td>
                    <td style={{ color: 'var(--hub-color-muted)' }}>{row.description}</td>
                    <td>
                      <select
                        className="hub-select"
                        value={draft}
                        aria-label={`Rôle minimum — ${OPERATION_LABELS[row.key] ?? row.key}`}
                        onChange={(event) =>
                          setDrafts((previous) => ({ ...previous, [row.key]: event.target.value }))
                        }
                        disabled={setThreshold.isPending}
                      >
                        {ROLE_OPTIONS.map((option) => (
                          <option key={option.value} value={option.value}>
                            {option.label}
                          </option>
                        ))}
                      </select>
                    </td>
                    <td>
                      {/* Défaut seedé (migration 018) — informatif : l'admin
                          voit si la valeur courante s'en écarte. */}
                      <span
                        className={`hub-badge hub-badge--pill${row.min_role !== row.default ? ' hub-badge-warning' : ''}`}
                        title={
                          row.min_role !== row.default
                            ? `Valeur modifiée (défaut : ${row.default})`
                            : `Valeur par défaut (${row.default})`
                        }
                      >
                        {row.default}
                      </span>
                    </td>
                    <td>
                      <button
                        type="button"
                        className="hub-button hub-button-secondary hub-button--sm"
                        onClick={() => save(row)}
                        disabled={!dirty || setThreshold.isPending}
                        title={
                          dirty
                            ? `Appliquer le rôle minimum ${draft}`
                            : 'Aucune modification à enregistrer'
                        }
                      >
                        Enregistrer
                      </button>
                    </td>
                  </tr>
                )
              })}
            </tbody>
          </table>
        </div>
      )}

      {rows.length > 0 && (
        <p style={{ margin: 'var(--hub-space-2) 0 0', color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
          {dirtyCount > 0
            ? `${dirtyCount} modification${dirtyCount > 1 ? 's' : ''} non enregistrée${dirtyCount > 1 ? 's' : ''}.`
            : 'Enregistrement ligne par ligne — le changement prend effet au prochain appel de l\u2019opération concernée.'}
        </p>
      )}
    </section>
  )
}
