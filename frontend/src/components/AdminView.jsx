import { useMemo, useState } from 'react'
import { Plus, Pencil, RefreshCw, Trash2 } from 'lucide-react'
import { useApiMutation, useApiQuery } from '@poulidor/hub-socle'
import { formatDate, formatDateTime } from '../lib/format.js'
import ConfirmDialog from './ConfirmDialog.jsx'
import Pagination from './Pagination.jsx'

// Administration (Task 12 v1 + v2 Task 11) — visible admin uniquement (garde
// gérée par App via useAuth.hasMinRole('admin') ; le backend re-vérifie :
// écritures gated ADMIN, 403 byte-exact sinon). Trois onglets :
// - « Types de documents » : CRUD v1 (code, libellé, applies_to, sort_order),
//   DELETE = désactivation logique ;
// - « Habilitations » (v2) : GET/POST/DELETE /api/admin/domains — tableau
//   sub ↔ domaines, ajout {sub + checkboxes rh/medicosocial}, retrait ;
//   sans habilitation un utilisateur NE VOIT RIEN (fail-closed) ;
// - « Recherche & purge » (v2) : rebuild Meilisearch (POST
//   /api/admin/search/reindex, état en cours statique) + journal RGPD paginé
//   (GET /api/admin/purge-log : purged_at, titre, filename, retention_until).
//
// 422 « Code déjà utilisé » / 409 doublon habilitation affichés tels quels.

const APPLIES_LABELS = { client: 'Fiches clients', salarie: 'Fiches salariés', both: 'Toutes les fiches' }

const ADMIN_TABS = [
  { id: 'types', label: 'Types de documents' },
  { id: 'domains', label: 'Habilitations' },
  { id: 'search', label: 'Recherche & purge' },
]

const DOMAIN_LABELS = { rh: 'RH', medicosocial: 'Médico-social' }
const HABILITABLE_DOMAINS = ['rh', 'medicosocial']

// BUG-01 : le `code` d'un type alimente le chemin de stockage serveur
// ({kind}/{ext_id}/{type_code}/{YYYY}/{MM}) — même charset que la validation
// API (^[A-Za-z0-9][A-Za-z0-9-]{0,63}$) : alnum ASCII + tiret, 1ᵉʳ caractère
// alphanumérique, 64 max. Contrôle client (bouton désactivé + hint) en
// complément du 422 serveur, jamais à la place.
const CODE_PATTERN = /^[A-Za-z0-9][A-Za-z0-9-]{0,63}$/
const CODE_HINT = 'Lettres, chiffres et tirets — commence par une lettre ou un chiffre (64 max).'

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
              pattern="[A-Za-z0-9][A-Za-z0-9-]{0,63}"
              disabled={Boolean(type)}
              title={type ? 'Le code identifie le type — modifiable avec prudence (unicité).' : CODE_HINT}
            />
            <span className="text-muted text-xs">{CODE_HINT}</span>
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
          <button type="button" className="hub-button" onClick={submit} disabled={pending || !CODE_PATTERN.test(code.trim()) || !libelle.trim()}>
            {pending ? 'Enregistrement…' : 'Enregistrer'}
          </button>
        </div>
      </div>
    </div>
  )
}

// Onglet v1 — CRUD des types de documents (contenu initial d'AdminView,
// extrait tel quel pour la structure à onglets v2).
function TypesPanel() {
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
    </section>
  )
}

// Onglet v2 — habilitations RH / médico-social (cloisonnement fail-closed) :
// un sub SANS ligne ne voit AUCUN document de domaine (les types « both »
// non plus,cf. type_allowed strict). Admin et tokens service BYPASSent.
function DomainsPanel() {
  const [sub, setSub] = useState('')
  const [checked, setChecked] = useState({ rh: false, medicosocial: false })
  // POSTs séquentiels : soumission en cours + erreur PONCTUÉE par domaine
  // ({ domain, message }) — le formulaire n'est vidé qu'après le succès des
  // DEUX POST (le 2e peut 409 seul : « Déjà habilité » sans compromettre
  // le 1er, l'utilisateur retente sans ressaisir le sub).
  const [submitting, setSubmitting] = useState(false)
  const [formError, setFormError] = useState(null)

  const domainsQuery = useApiQuery({
    queryKey: ['admin', 'domains'],
    endpoint: '/api/admin/domains',
    auth: true,
  })
  const rows = Array.isArray(domainsQuery.data) ? domainsQuery.data : []

  // Regroupement sub → domaines (état immuable : Map reconstruite à chaque
  // liste, jamais mutée).
  const grouped = useMemo(() => {
    const map = new Map()
    for (const row of rows) {
      const domains = map.get(row.sub) ?? []
      if (!domains.includes(row.domain)) map.set(row.sub, [...domains, row.domain])
    }
    return [...map.entries()].sort(([a], [b]) => a.localeCompare(b))
  }, [rows])

  const createDomain = useApiMutation({
    endpoint: '/api/admin/domains',
    method: 'POST',
    invalidateKeys: [['admin', 'domains']],
  })
  const removeDomain = useApiMutation({
    endpoint: ({ s, d }) => `/api/admin/domains/${s}/${d}`,
    method: 'DELETE',
    invalidateKeys: [['admin', 'domains']],
  })

  const submit = async (event) => {
    event.preventDefault()
    const value = sub.trim()
    if (!value || submitting) return
    const selected = HABILITABLE_DOMAINS.filter((domain) => checked[domain])
    if (selected.length === 0) return
    setSubmitting(true)
    setFormError(null)
    try {
      // Une requête POST par domaine coché (contrat {sub, domain}), en
      // SÉQUENCE via mutateAsync : le premier échec (ex. 409 « Déjà
      // habilité » sur le 2e) interrompt la boucle, garde le formulaire
      // intact et pointe le domaine en cause. La liste est réinvalidée par
      // le hook après chaque succès — ce qui a réussi reste visible.
      for (const domain of selected) {
        try {
          await createDomain.mutateAsync({ sub: value, domain })
        } catch (error) {
          setFormError({ domain, message: error?.message ?? String(error) })
          return
        }
      }
      // Vidage UNIQUEMENT après le succès des deux POST.
      setSub('')
      setChecked({ rh: false, medicosocial: false })
    } finally {
      setSubmitting(false)
    }
  }

  const pending = submitting || removeDomain.isPending

  return (
    <section className="hub-panel hub-panel--padded">
      <p style={{ margin: '0 0 var(--hub-space-3)', color: 'var(--hub-color-muted)' }}>
        Habilitations par domaine : un utilisateur sans habilitation ne voit AUCUN document
        (les admins et comptes service voient tout).
      </p>

      <form onSubmit={submit} className="hub-toolbar" style={{ alignItems: 'flex-end' }}>
        <label className="hub-field" style={{ marginBottom: 0 }}>
          <span className="hub-label">Utilisateur (sub)</span>
          <input
            className="hub-input"
            value={sub}
            onChange={(event) => setSub(event.target.value)}
            placeholder="identifiant du compte"
            aria-label="Identifiant de l'utilisateur à habiliter"
          />
        </label>
        {HABILITABLE_DOMAINS.map((domain) => (
          <label key={domain} className="hub-field" style={{ marginBottom: 0 }}>
            <span className="hub-switch">
              <input
                type="checkbox"
                checked={checked[domain]}
                onChange={(event) => setChecked((previous) => ({ ...previous, [domain]: event.target.checked }))}
                aria-label={`Habiliter au domaine ${DOMAIN_LABELS[domain]}`}
              />
              {DOMAIN_LABELS[domain]}
            </span>
          </label>
        ))}
        <button
          type="submit"
          className="hub-button"
          disabled={pending || !sub.trim() || (!checked.rh && !checked.medicosocial)}
        >
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
            <Plus size={16} /> Ajouter
          </span>
        </button>
      </form>

      {domainsQuery.error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          Impossible de charger les habilitations : {domainsQuery.error.message}
        </div>
      )}
      {(formError || removeDomain.error) && (
        <div className="hub-alert hub-alert-danger" role="alert">
          {formError
            ? `Habilitation ${DOMAIN_LABELS[formError.domain] ?? formError.domain} refusée : ${formError.message}`
            : removeDomain.error.message}
        </div>
      )}

      {domainsQuery.isLoading ? (
        <p style={{ color: 'var(--hub-color-muted)' }}>Chargement des habilitations…</p>
      ) : grouped.length === 0 ? (
        <p style={{ color: 'var(--hub-color-muted)' }}>
          Aucune habilitation — seuls les admins et comptes service accèdent aux documents.
        </p>
      ) : (
        <div style={{ overflowX: 'auto' }}>
          <table className="hub-table hub-table--compact">
            <thead>
              <tr>
                <th>Utilisateur (sub)</th>
                <th>Domaines</th>
                <th>Actions</th>
              </tr>
            </thead>
            <tbody>
              {grouped.map(([subValue, domains]) => (
                <tr key={subValue}>
                  <td style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>{subValue}</td>
                  <td>
                    <div style={{ display: 'flex', gap: 'var(--hub-space-1)', flexWrap: 'wrap' }}>
                      {domains.map((domain) => (
                        <span key={domain} className="hub-badge hub-badge--pill">
                          {DOMAIN_LABELS[domain] ?? domain}
                        </span>
                      ))}
                    </div>
                  </td>
                  <td>
                    <div style={{ display: 'flex', gap: 'var(--hub-space-1)' }}>
                      {domains.map((domain) => (
                        <button
                          key={domain}
                          type="button"
                          className="hub-button hub-button--danger hub-button--sm"
                          onClick={() => removeDomain.mutate({ s: subValue, d: domain })}
                          disabled={removeDomain.isPending}
                          title={`Retirer l'habilitation ${DOMAIN_LABELS[domain] ?? domain}`}
                          aria-label={`Retirer l'habilitation ${DOMAIN_LABELS[domain] ?? domain} de ${subValue}`}
                        >
                          <Trash2 size={14} />
                        </button>
                      ))}
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  )
}

// Onglet v2 — rebuild de l'index Meilisearch + journal des purges RGPD.
function SearchPurgePanel() {
  const [page, setPage] = useState(1)

  const reindexMutation = useApiMutation({
    endpoint: '/api/admin/search/reindex',
    method: 'POST',
    invalidateKeys: [['documents']],
  })

  const purgeQuery = useApiQuery({
    queryKey: ['admin', 'purge-log', { page }],
    endpoint: '/api/admin/purge-log',
    params: { page, page_size: 20 },
    auth: true,
  })
  const purges = Array.isArray(purgeQuery.data?.items) ? purgeQuery.data.items : []
  const purgeTotal = purgeQuery.data?.total ?? 0

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-4)' }}>
      <section className="hub-panel hub-panel--padded">
        <h2 style={{ fontSize: 'var(--hub-font-size-lg)', margin: '0 0 var(--hub-space-3)' }}>
          Recherche plein-texte
        </h2>
        <p style={{ margin: '0 0 var(--hub-space-3)', color: 'var(--hub-color-muted)' }}>
          Reconstruit l'index Meilisearch depuis la base (les textes extraits restent en base,
          source de vérité). À utiliser après une panne Meilisearch ou un écart constaté.
        </p>
        {reindexMutation.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            {reindexMutation.error.message}
          </div>
        )}
        {reindexMutation.data?.message && (
          <div className="hub-alert hub-alert-success" role="status">
            {reindexMutation.data.message}
          </div>
        )}
        <button
          type="button"
          className="hub-button"
          onClick={() => reindexMutation.mutate()}
          disabled={reindexMutation.isPending}
        >
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
            <RefreshCw size={16} />
            {reindexMutation.isPending ? 'Réindexation en cours…' : 'Réindexer la recherche'}
          </span>
        </button>
      </section>

      <section className="hub-panel hub-panel--padded">
        <h2 style={{ fontSize: 'var(--hub-font-size-lg)', margin: '0 0 var(--hub-space-3)' }}>
          Journal des purges RGPD
        </h2>
        {purgeQuery.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            Impossible de charger le journal : {purgeQuery.error.message}
          </div>
        )}
        {purgeQuery.isLoading ? (
          <p style={{ color: 'var(--hub-color-muted)' }}>Chargement du journal…</p>
        ) : purges.length === 0 ? (
          <p style={{ color: 'var(--hub-color-muted)' }}>
            Aucune purge enregistrée — les documents dont la conservation est dépassée
            apparaîtront ici après leur suppression automatique.
          </p>
        ) : (
          <>
            <div style={{ overflowX: 'auto' }}>
              <table className="hub-table hub-table--compact">
                <thead>
                  <tr>
                    <th>Purgé le</th>
                    <th>Document</th>
                    <th>Fichier</th>
                    <th>Fin de conservation</th>
                  </tr>
                </thead>
                <tbody>
                  {purges.map((entry) => (
                    <tr key={entry.id}>
                      <td>{formatDateTime(entry.purged_at)}</td>
                      <td style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>{entry.titre}</td>
                      <td>{entry.filename}</td>
                      <td>{formatDate(entry.retention_until)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <Pagination page={page} pageSize={20} total={purgeTotal} onPage={setPage} />
          </>
        )}
      </section>
    </div>
  )
}

export default function AdminView() {
  const [tab, setTab] = useState('types')

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-4)' }}>
      <nav className="hub-segmented" aria-label="Sections d'administration">
        {ADMIN_TABS.map((entry) => (
          <button
            key={entry.id}
            type="button"
            aria-pressed={tab === entry.id}
            onClick={() => setTab(entry.id)}
          >
            {entry.label}
          </button>
        ))}
      </nav>

      {tab === 'types' && <TypesPanel />}
      {tab === 'domains' && <DomainsPanel />}
      {tab === 'search' && <SearchPurgePanel />}
    </div>
  )
}
