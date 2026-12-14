import { useEffect, useMemo, useRef, useState } from 'react'
import { Bot, Check, Clock, Pencil, Plus, RefreshCw, Trash2, X } from 'lucide-react'
import { useApiMutation, useApiQuery } from '@poulidor/hub-socle'
import { formatBytes, formatDate, formatDateTime } from '../lib/format.js'
import ConfirmDialog from './ConfirmDialog.jsx'
import Pagination from './Pagination.jsx'
import PersonsAdmin from './PersonsAdmin.jsx'
import ThresholdsAdmin from './ThresholdsAdmin.jsx'

// Administration (Task 12 v1 + v2 Task 11) — visible admin uniquement (garde
// gérée par App via useAuth.hasMinRole('admin') ; le backend re-vérifie :
// écritures gated ADMIN, 403 byte-exact sinon). Six onglets :
// - « Types de documents » : CRUD v1 (code, libellé, applies_to — sort_order
//   conservé en base mais plus exposé ni édité, design
//   2026-11-30-refonte-vues-ged ; tri API alphabétique),
//   DELETE = désactivation logique ;
// - « Personnes » (design 2026-12-02-ged-identites-locales, Task 7) :
//   identités locales clients/salariés — recherche lookup, édition,
//   désactivation, suppression dure (409 si documents rattachés) ;
// - « Habilitations » (v2) : GET/POST/DELETE /api/admin/domains — tableau
//   sub ↔ domaines, ajout {sub + checkboxes rh/medicosocial}, retrait ;
//   sans habilitation un utilisateur NE VOIT RIEN (fail-closed) ;
// - « Recherche & purge » (v2) : rebuild Meilisearch (POST
//   /api/admin/search/reindex, état en cours statique) + journal RGPD paginé
//   (GET /api/admin/purge-log : purged_at, titre, filename, retention_until).
// - « Paramètres » (design 2026-12-02-fiche-personne, Task 4) : seuils de
//   rôles runtime (GET/PUT /api/admin/thresholds) — application immédiate.
//
// 422 « Code déjà utilisé » / 409 doublon habilitation affichés tels quels.

const APPLIES_LABELS = { client: 'Fiches clients', salarie: 'Fiches salariés', both: 'Toutes les fiches' }

const ADMIN_TABS = [
  { id: 'types', label: 'Types de documents' },
  { id: 'persons', label: 'Personnes' },
  { id: 'domains', label: 'Habilitations' },
  { id: 'search', label: 'Recherche & purge' },
  { id: 'ai', label: 'IA' },
  { id: 'settings', label: 'Paramètres' },
]

const DOMAIN_LABELS = { rh: 'RH', medicosocial: 'Social' }
const HABILITABLE_DOMAINS = ['rh', 'medicosocial']

// BUG-01 : le `code` d'un type alimente le chemin de stockage serveur
// ({kind}/{ext_id}/{type_code}/{YYYY}/{MM}) — même charset que la validation
// API (^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$) : alnum ASCII + tiret + underscore,
// 1ᵉʳ caractère alphanumérique, 64 max. BUG 2026-12-14 : `_` autorisé — les
// types seedés portent des codes à underscore (migrations 006 :
// `bulletin_salaire`, `piece_identite`), le charset sans `_` rendait le
// bouton Enregistrer DISABLED sur ces types (aucun effet au clic). Contrôle
// client (bouton désactivé + hint) en complément du 422 serveur, jamais à
// la place.
const CODE_PATTERN = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/
const CODE_HINT = 'Lettres, chiffres, tirets et underscores — commence par une lettre ou un chiffre (64 max).'

/// Genres de champs suggérés (design 2026-11-29-ged-corrections-ia-liste,
/// section E) — miroir de la validation serveur (422 sinon).
const META_KINDS = [
  { value: 'text', label: 'Texte' },
  { value: 'number', label: 'Nombre' },
  { value: 'date', label: 'Date' },
]

/// Séquence locale pour des ids de lignes STABLES (jamais l'index :
/// insertion/suppression, miroir DocumentEditDialog).
let schemaRowSeq = 0

/// meta_schema API → lignes d'édition (valeurs par défaut si champ partiel).
const toSchemaRows = (metaSchema) => {
  if (!Array.isArray(metaSchema)) return []
  return metaSchema.map((field) => ({
    id: `schema-${++schemaRowSeq}`,
    key: field?.key ?? '',
    label: field?.label ?? '',
    kind: field?.kind ?? 'text',
  }))
}

function TypeForm({ type, onClose, focusSchema = false }) {
  const [code, setCode] = useState(type?.code ?? '')
  const [libelle, setLibelle] = useState(type?.libelle ?? '')
  const [appliesTo, setAppliesTo] = useState(type?.applies_to ?? 'both')
  // Champs de métadonnées suggérés (Task 8, design 2026-11-29) — éditeur
  // simple clé | libellé | genre ; vide au POST/PUT = null (pas de champs).
  const [metaRows, setMetaRows] = useState(() => toSchemaRows(type?.meta_schema))
  // Champ affiché en liste (design 2026-12-14-preview-key) : '' = Auto
  // (premier champ utile, comportement historique) — sinon une clé du
  // schéma en cours d'édition.
  const [previewKey, setPreviewKey] = useState(type?.preview_key ?? '')
  // Design 2026-11-30-refonte-vues-ged : ouvert depuis le compteur « Champs
  // IA » du tableau → focus direct sur le premier champ de la section.
  const schemaSectionRef = useRef(null)
  useEffect(() => {
    if (!focusSchema) return
    // Repli bouton : « 0 champ » est le raccourci d'ajout — la section peut
    // n'avoir AUCUN input au montage (revue 30/11, Important #3) ; sans
    // repli, le focus restait derrière l'overlay.
    schemaSectionRef.current?.querySelector('input, button')?.focus()
  }, [focusSchema])

  // Re-sync (design 2026-12-14-preview-key) : la clé choisie retirée du
  // schéma (ligne supprimée) retombe en Auto — le backend refuserait le
  // hors-schéma (422).
  useEffect(() => {
    const keys = metaRows.map((row) => row.key.trim()).filter(Boolean)
    if (previewKey && !keys.includes(previewKey)) setPreviewKey('')
  }, [metaRows, previewKey])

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
  // Réinitialisation des champs par défaut (design 2026-12-01-meta-schema-
  // defaults) : endpoint admin dédié (écrit en base), puis l'éditeur local
  // reflète la base restaurée — l'admin garde la main (Enregistrer/Annuler).
  const resetMeta = useApiMutation({
    endpoint: ({ id }) => `/api/document-types/${id}/reset-meta`,
    method: 'POST',
    invalidateKeys: invalidate,
    mutationOptions: {
      onSuccess: (updated) => {
        setMetaRows(toSchemaRows(updated?.meta_schema))
        setConfirmReset(false)
      },
    },
  })
  const [confirmReset, setConfirmReset] = useState(false)
  const mutation = createType.isPending || updateType.isPending ? { pending: true } : null
  const error = createType.error || updateType.error
  const pending = Boolean(mutation)

  const submit = (event) => {
    event.preventDefault()
    // meta_schema (Task 8) : lignes à clé non vide seulement. Clear
    // délibéré → [] (PAS null) : la colonne reste non-NULL et la migration
    // 016 (garde `IS NULL`) ne réamorce pas la base au reboot. Les libellés
    // vides retombent sur la clé ; le serveur re-valide (422 affiché tel quel).
    const schema = metaRows
      .filter((row) => row.key.trim())
      .map((row) => ({
        key: row.key.trim(),
        label: row.label.trim() || row.key.trim(),
        kind: row.kind,
      }))
    const body = {
      code: code.trim(),
      libelle: libelle.trim(),
      applies_to: appliesTo,
      // Piège backend (design 2026-11-30-refonte-vues-ged, builder check) :
      // update_document_type fait `input.sort_order.unwrap_or(0)` — omettre
      // le champ au PUT réécrirait SILENCIEUSEMENT 0 en base. On renvoie
      // toujours la valeur stockée telle quelle (jamais éditable ici).
      sort_order: type?.sort_order ?? 0,
      meta_schema: schema.length > 0 ? schema : [],
      // Champ affiché en liste (design 2026-12-14-preview-key) : '' = Auto
      // → null (efface) ; clé du schéma sinon. Toujours envoyé : le
      // select reflète l'état voulu complet.
      preview_key: previewKey.trim() ? previewKey.trim() : null,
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
            <input className="hub-input" value={libelle} onChange={(event) => setLibelle(event.target.value)} autoFocus={!focusSchema} />
          </label>
          <label className="hub-field">
            <span className="hub-label">Code *</span>
            <input
              className="hub-input"
              value={code}
              onChange={(event) => setCode(event.target.value)}
              placeholder="ex. contrat"
              // Attribut pattern compilé par les navigateurs avec le flag
              // `v` (spec HTML 2024) : le `-` littéral doit y être échappé
              // (sinon Firefox « Unable to check <input pattern> » en
              // console et ne valide pas le champ).
              pattern="[A-Za-z0-9][A-Za-z0-9_\-]{0,63}"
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
          <div className="hub-field" ref={schemaSectionRef}>
            <span className="hub-label">Champs suggérés (métadonnées)</span>
            {metaRows.map((row) => (
              <div
                key={row.id}
                style={{ display: 'flex', gap: 'var(--hub-space-2)', alignItems: 'center' }}
              >
                <input
                  className="hub-input"
                  value={row.key}
                  placeholder="clé (ex. mois)"
                  aria-label="Clé du champ suggéré"
                  maxLength={64}
                  onChange={(event) =>
                    setMetaRows((previous) =>
                      previous.map((item) =>
                        item.id === row.id ? { ...item, key: event.target.value } : item,
                      ),
                    )
                  }
                />
                <input
                  className="hub-input"
                  value={row.label}
                  placeholder="libellé"
                  aria-label="Libellé du champ suggéré"
                  onChange={(event) =>
                    setMetaRows((previous) =>
                      previous.map((item) =>
                        item.id === row.id ? { ...item, label: event.target.value } : item,
                      ),
                    )
                  }
                />
                <select
                  className="hub-select"
                  value={row.kind}
                  aria-label="Genre du champ suggéré"
                  onChange={(event) =>
                    setMetaRows((previous) =>
                      previous.map((item) =>
                        item.id === row.id ? { ...item, kind: event.target.value } : item,
                      ),
                    )
                  }
                >
                  {META_KINDS.map((kind) => (
                    <option key={kind.value} value={kind.value}>
                      {kind.label}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  className="hub-icon-button"
                  aria-label="Retirer ce champ suggéré"
                  title="Retirer ce champ"
                  onClick={() =>
                    setMetaRows((previous) => previous.filter((item) => item.id !== row.id))
                  }
                >
                  <X size={14} />
                </button>
              </div>
            ))}
            <button
              type="button"
              className="hub-button hub-button-secondary hub-button--sm"
              onClick={() =>
                setMetaRows((previous) => [
                  ...previous,
                  { id: `schema-${++schemaRowSeq}`, key: '', label: '', kind: 'text' },
                ])
              }
            >
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                <Plus size={14} /> Ajouter un champ
              </span>
            </button>
            {/* Champ affiché en liste (design 2026-12-14-preview-key) :
                parmi les champs suggérés, celui affiché en mini-fiche dans
                la colonne Métadonnées de la liste. '' = Auto (premier
                champ utile). Re-sync sur retrait de ligne ci-dessus. */}
            {metaRows.length > 0 && (
              <label className="hub-field" style={{ marginTop: 'var(--hub-space-2)' }}>
                <span className="hub-label">Champ affiché en liste</span>
                <select
                  className="hub-select"
                  value={previewKey}
                  onChange={(event) => setPreviewKey(event.target.value)}
                >
                  <option value="">Auto (premier champ)</option>
                  {metaRows
                    .filter((row) => row.key.trim())
                    .map((row) => (
                      <option key={row.id} value={row.key.trim()}>
                        {row.key.trim()} — {row.label.trim() || row.key.trim()}
                      </option>
                    ))}
                </select>
                <span className="text-muted text-xs">
                  Mini-fiche de la colonne Métadonnées (la valeur « — » si le champ est
                  encore vide sur un document).
                </span>
              </label>
            )}
            {/* Base par défaut (design 2026-12-01-meta-schema-defaults) :
                seulement en édition et seulement si le CODE du type a une
                base définie (has_default_meta — types personnalisés → caché). */}
            {type?.has_default_meta && (
              <button
                type="button"
                className="hub-button hub-button-secondary hub-button--sm"
                onClick={() => setConfirmReset(true)}
                disabled={pending || resetMeta.isPending}
                title="Remettre les champs du type à la base par défaut"
              >
                Réinitialiser les champs par défaut
              </button>
            )}
            <span className="text-muted text-xs">
              Préremplit l'éditeur de métadonnées des documents de ce type (ex. Bulletin de salaire
              : mois, net à payer).
            </span>
          </div>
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
      <ConfirmDialog
        open={confirmReset}
        title={`Restaurer les champs par défaut de « ${type?.libelle ?? ''} » ?`}
        confirmLabel="Restaurer"
        danger
        pending={resetMeta.isPending}
        onClose={() => setConfirmReset(false)}
        onConfirm={() => resetMeta.mutate({ id: type.id })}
      >
        <p>
          Les champs actuels du type seront remplacés par la base par défaut. Les métadonnées
          déjà saisies sur les documents ne sont pas modifiées.
        </p>
        {resetMeta.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            {resetMeta.error.message}
          </div>
        )}
      </ConfirmDialog>
    </div>
  )
}

// Onglet v1 — CRUD des types de documents (contenu initial d'AdminView,
// extrait tel quel pour la structure à onglets v2).

// Design 2026-11-30-refonte-vues-ged : nombre de champs suggérés IA du type
// (meta_schema JSONB — tableau [{key, label, kind}] ; null/vide → 0).
const metaSchemaCount = (type) =>
  Array.isArray(type?.meta_schema) ? type.meta_schema.length : 0

function TypesPanel() {
  const [formState, setFormState] = useState(null) // { type, focusSchema } | {} pour création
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
                <th>Champs IA</th>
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
                  <td>
                    {/* Design 2026-11-30-refonte-vues-ged : compteur cliquable
                        des champs suggérés IA (meta_schema) — ouvre l'édition
                        du type directement sur la section. « 0 champ » reste
                        cliquable : c'est le raccourci d'ajout. La colonne
                        « Ordre » (sort_order) n'est plus exposée. */}
                    <button
                      type="button"
                      className="hub-badge ged-badge-muted ged-fields-badge"
                      title="Voir/éditer les champs suggérés pour l'IA"
                      onClick={() => setFormState({ type, focusSchema: true })}
                    >
                      {metaSchemaCount(type)} champ{metaSchemaCount(type) > 1 ? 's' : ''}
                    </button>
                  </td>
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
          focusSchema={Boolean(formState.focusSchema)}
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

// Onglet v2 — habilitations RH / Social (cloisonnement fail-closed) :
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
      {tab === 'persons' && <PersonsAdmin />}
      {tab === 'domains' && <DomainsPanel />}
      {tab === 'search' && <SearchPurgePanel />}
      {tab === 'ai' && <AiPanel />}
      {tab === 'settings' && <ThresholdsAdmin />}
    </div>
  )
}

// Onglet IA (dashboard, design 2026-11-29-ged-ia-dashboard) — vue
// CONSULTATIVE : statut du conteneur Ollama (sonde best-effort de l'api)
// + stats de classification (événements ai_events, vivants uniquement).
// Pas de polling automatique (perf/stabilité) : chargement à l'ouverture
// de l'onglet + bouton Actualiser. Taux = accepted/(accepted+corrected).
function AiPanel() {
  const statusQuery = useApiQuery({
    queryKey: ['admin', 'ai', 'status'],
    endpoint: '/api/admin/ai/status',
    auth: true,
  })
  const statsQuery = useApiQuery({
    queryKey: ['admin', 'ai', 'stats'],
    endpoint: '/api/admin/ai/stats',
    auth: true,
  })
  const refresh = () => {
    statusQuery.refetch()
    statsQuery.refetch()
  }
  const status = statusQuery.data
  const stats = statsQuery.data
  const up = status?.container?.up === true
  const rate =
    typeof stats?.events?.acceptance_rate === 'number'
      ? `${Math.round(stats.events.acceptance_rate * 100)} %`
      : '—'
  const byType = Array.isArray(stats?.by_type) ? stats.by_type : []

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-4)' }}>
      <section className="hub-panel hub-panel--padded">
        <div style={{ display: 'flex', alignItems: 'center', gap: 'var(--hub-space-3)', flexWrap: 'wrap', marginBottom: 'var(--hub-space-3)' }}>
          <h2 style={{ fontSize: 'var(--hub-font-size-lg)', margin: 0 }}>Statut du service IA</h2>
          {status && (
            up ? (
              <span className="hub-badge hub-badge-success hub-badge--pill">opérationnel · {status.container.latency_ms} ms</span>
            ) : (
              <span className="hub-badge hub-badge-danger hub-badge--pill">injoignable</span>
            )
          )}
          <span className="hub-badge hub-badge--pill">modèle : {status?.model ?? '…'}</span>
          <button
            type="button"
            className="hub-button hub-button-secondary"
            style={{ minHeight: 32, padding: '0 10px', marginLeft: 'auto' }}
            onClick={refresh}
            disabled={statusQuery.isFetching || statsQuery.isFetching}
          >
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
              <RefreshCw size={14} />
              Actualiser
            </span>
          </button>
        </div>
        {statusQuery.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            Impossible de lire le statut : {statusQuery.error.message}
          </div>
        )}
        {status?.enabled === false ? (
          <div className="hub-alert hub-alert-warning" role="status">
            Classification désactivée (<code>GED_AI_ENABLED=0</code>) — aucun conteneur sondé.
          </div>
        ) : (
          <>
            {!statusQuery.isLoading && up && (
              <div className="hub-alert hub-alert-success" role="status">
                Conteneur <strong>opérationnel</strong> — <code>{status.url || 'GED_AI_URL'}</code> sondé en {status.container.latency_ms} ms.
              </div>
            )}
            {statusQuery.isLoading && <p style={{ color: 'var(--hub-color-muted)' }}>Sondage du conteneur…</p>}
            {!statusQuery.isLoading && !up && status?.enabled && (
              <div className="hub-alert hub-alert-warning" role="status">
                Conteneur injoignable — la classification est en pause (documents sans type, ingestion nominale).
              </div>
            )}
            <h3 style={{ margin: 'var(--hub-space-3) 0 var(--hub-space-2)' }}>Modèles chargés (VRAM)</h3>
            <table className="hub-table hub-table--striped">
              <thead>
                <tr>
                  <th>Modèle</th>
                  <th>VRAM</th>
                  <th>Keep-alive</th>
                </tr>
              </thead>
              <tbody>
                {(status?.loaded ?? []).map((m) => (
                  <tr key={m.name}>
                    <td>{m.name}</td>
                    <td>{formatBytes(m.size_vram_bytes)}</td>
                    <td>
                      {typeof m.expires_in_seconds === 'number'
                        ? `expire dans ${Math.round(m.expires_in_seconds / 60)} min`
                        : '—'}
                    </td>
                  </tr>
                ))}
                {(status?.loaded ?? []).length === 0 && (
                  <tr><td colSpan={3} style={{ color: 'var(--hub-color-muted)' }}>Aucun modèle chargé</td></tr>
                )}
              </tbody>
            </table>
            <h3 style={{ margin: 'var(--hub-space-3) 0 var(--hub-space-2)' }}>Modèles disponibles</h3>
            <table className="hub-table hub-table--striped">
              <thead>
                <tr>
                  <th>Modèle</th>
                  <th>Taille disque</th>
                  <th>État</th>
                </tr>
              </thead>
              <tbody>
                {(status?.available ?? []).map((m) => (
                  <tr key={m.name}>
                    <td>{m.name}</td>
                    <td>{formatBytes(m.size_bytes)}</td>
                    <td>
                      {m.name === status?.model ? (
                        <span className="hub-badge hub-badge--pill">actif</span>
                      ) : (
                        <span className="hub-badge hub-badge-warning hub-badge--pill">v2 — non câblé</span>
                      )}
                    </td>
                  </tr>
                ))}
                {(status?.available ?? []).length === 0 && (
                  <tr><td colSpan={3} style={{ color: 'var(--hub-color-muted)' }}>Aucun modèle</td></tr>
                )}
              </tbody>
            </table>
          </>
        )}
      </section>

      <section className="hub-panel hub-panel--padded">
        <h2 style={{ fontSize: 'var(--hub-font-size-lg)', margin: '0 0 var(--hub-space-3)' }}>Classification</h2>
        {statsQuery.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            Impossible de charger les stats : {statsQuery.error.message}
          </div>
        )}
        {statsQuery.isLoading && <p style={{ color: 'var(--hub-color-muted)' }}>Chargement des stats…</p>}
        {stats && (
          <>
            <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(200px, 1fr))', gap: 'var(--hub-space-3)', marginBottom: 'var(--hub-space-4)' }}>
              <div className="hub-stat-card">
                <div className="hub-stat-card-icon"><Clock className="hub-icon" /></div>
                <div className="hub-stat-card-body">
                  <p className="hub-stat-card-label">En attente de validation</p>
                  <p className="hub-stat-card-value">{stats.documents.pending}</p>
                </div>
              </div>
              <div className="hub-stat-card">
                <div className="hub-stat-card-icon"><Check className="hub-icon" /></div>
                <div className="hub-stat-card-body">
                  <p className="hub-stat-card-label">Taux d'acceptation</p>
                  <p className="hub-stat-card-value">{rate}</p>
                </div>
              </div>
              <div className="hub-stat-card">
                <div className="hub-stat-card-icon"><Bot className="hub-icon" /></div>
                <div className="hub-stat-card-body">
                  <p className="hub-stat-card-label">Suggestions posées</p>
                  <p className="hub-stat-card-value">{stats.events.suggested}</p>
                </div>
              </div>
              <div className="hub-stat-card">
                <div className="hub-stat-card-icon"><Pencil className="hub-icon" /></div>
                <div className="hub-stat-card-body">
                  <p className="hub-stat-card-label">Corrigées par un humain</p>
                  <p className="hub-stat-card-value">{stats.events.corrected}</p>
                </div>
              </div>
            </div>
            <p style={{ margin: '0 0 var(--hub-space-2)', color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
              Qualité par type — documents vivants uniquement
            </p>
            <table className="hub-table hub-table--striped">
              <thead>
                <tr>
                  <th>Type</th>
                  <th style={{ textAlign: 'right' }}>Suggérés</th>
                  <th style={{ textAlign: 'right' }}>Acceptés</th>
                  <th style={{ textAlign: 'right' }}>Corrigés</th>
                  <th style={{ textAlign: 'right' }}>Taux</th>
                </tr>
              </thead>
              <tbody>
                {byType.map((t) => {
                  const tRate = t.accepted + t.corrected > 0 ? Math.round((t.accepted / (t.accepted + t.corrected)) * 100) : null
                  return (
                    <tr key={t.type_code}>
                      <td>{t.type_code}</td>
                      <td style={{ textAlign: 'right' }}>{t.suggested}</td>
                      <td style={{ textAlign: 'right' }}>{t.accepted}</td>
                      <td style={{ textAlign: 'right' }}>{t.corrected}</td>
                      <td style={{ textAlign: 'right' }}>
                        {tRate === null ? (
                          <span style={{ color: 'var(--hub-color-muted)' }}>—</span>
                        ) : (
                          <span className={`hub-badge hub-badge--pill ${tRate >= 80 ? 'hub-badge-success' : 'hub-badge-warning'}`}>{tRate} %</span>
                        )}
                      </td>
                    </tr>
                  )
                })}
                {byType.length === 0 && (
                  <tr><td colSpan={5} style={{ color: 'var(--hub-color-muted)' }}>Aucune suggestion encore classée</td></tr>
                )}
              </tbody>
            </table>
          </>
        )}
      </section>
    </div>
  )
}
