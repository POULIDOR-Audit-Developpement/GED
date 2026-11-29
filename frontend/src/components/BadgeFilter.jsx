// Filtres badges cliquables et COMBINABLES (spec §6 + v2 §5, pattern
// badge-search du parc) : type de document (dont « Sans type » — v3 Task 6,
// type nullable), statut de cycle de vie (4 états v2), domaine
// RH/Médico-social et identité client/salarié (ext_kind —
// Task 9 : plus de chip fiche, les documents portent leur identité en
// ext_kind/ext_id) — combinés avec la recherche q côté serveur.
//
// DEUX MODES :
// - liste v1 (facets absent) : GET /api/documents — filtres type_id +
//   sans_type + ext_kind + status actif/archive, pas de domaine (endpoint
//   v1 ne l'accepte pas) + chip « Bientôt purgeables » (v2 §9/§11, review
//   finale I5 : FILTRE CLIENT sur les items de la page affichée via
//   isRetentionWarning — l'endpoint n'a pas de filtre rétention serveur ;
//   la limite est documentée en title) ;
// - recherche v2 (facets = facetDistribution de /api/documents/search, mode
//   q non vide) : mêmes badges + domaine, AVEC compteurs de facettes servirs
//   par Meilisearch (type_code résolu en id via la liste `types`). Compteurs
//   affichés seulement quand la facette existe (repli dégradé → facets {}).
//   Pas de compteur pour ext_kind : Meilisearch n'indexe pas cette facette
//   (SEARCH_FACETS = type_code/domain/status côté backend).
//
// ÉCART DOCUMENTÉ (v1) : le badge « échéance » de la spec §6 n'est pas
// implémenté — l'endpoint ne filtre PAS sur date_fin (contrat Task 7), et un
// filtrage client casserait la pagination serveur (anti-pattern
// badge-search-system). Ce besoin est couvert par la vue Échéances.
//
// Badge actif = teinte primaire (hub-badge par défaut) ; inactif = ton
// surface/muted via aria-pressed (règle .ged-filter-badge dans index.css).

const STATUS_FILTERS = [
  { value: 'brouillon', label: 'Brouillons' },
  { value: 'en_attente_signature', label: 'En attente de signature' },
  { value: 'actif', label: 'Actifs' },
  { value: 'archive', label: 'Archivés' },
]

const DOMAIN_FILTERS = [
  { value: 'rh', label: 'RH' },
  { value: 'medicosocial', label: 'Médico-social' },
]

// Identité externe (Task 9) : kind client|salarie — miroir LIST_EXT_KINDS
// backend (422 hors enum).
const EXT_KIND_FILTERS = [
  { value: 'client', label: 'Clients' },
  { value: 'salarie', label: 'Salariés' },
]

export default function BadgeFilter({
  filters,
  onFiltersChange,
  types = [],
  facets = null,
  showRetention = false,
}) {
  const setStatus = (value) => {
    onFiltersChange({ ...filters, status: filters.status === value ? undefined : value })
  }
  const setType = (typeId) => {
    onFiltersChange({ ...filters, type_id: filters.type_id === typeId ? undefined : typeId })
  }
  const setDomain = (value) => {
    onFiltersChange({ ...filters, domain: filters.domain === value ? undefined : value })
  }
  const setExtKind = (value) => {
    onFiltersChange({ ...filters, ext_kind: filters.ext_kind === value ? undefined : value })
  }
  const toggleRetention = () => {
    onFiltersChange({
      ...filters,
      retention_warning: filters.retention_warning ? undefined : true,
    })
  }
  const reset = () => onFiltersChange({ q: filters.q })

  const hasActive = Boolean(
    filters.type_id || filters.status || filters.domain || filters.ext_kind ||
      filters.retention_warning || filters.sans_type
  )
  const actifTypes = types.filter((type) => type.actif)

  // Compteurs de facettes (mode recherche) — clés = valeurs brutes servies
  // par Meilisearch (codes de type, domaines, statuts).
  const statusCounts = facets?.status ?? null
  const typeCounts = facets?.type_code ?? null
  const domainCounts = facets?.domain ?? null
  const withCount = (label, count) => (count === undefined ? label : `${label} (${count})`)

  return (
    <div className="hub-search-badge-bar" role="group" aria-label="Filtres de documents">
      <span className="hub-search-badge-label">Filtres :</span>

      {EXT_KIND_FILTERS.map(({ value, label }) => (
        <button
          key={value}
          type="button"
          className="hub-badge hub-search-badge ged-filter-badge"
          aria-pressed={filters.ext_kind === value}
          onClick={() => setExtKind(value)}
          title={`Filtrer sur les documents rattachés à une identité ${label.toLowerCase()}`}
        >
          {label}
        </button>
      ))}

      {STATUS_FILTERS.map(({ value, label }) => (
        <button
          key={value}
          type="button"
          className="hub-badge hub-search-badge ged-filter-badge"
          aria-pressed={filters.status === value}
          onClick={() => setStatus(value)}
        >
          {withCount(label, statusCounts?.[value])}
        </button>
      ))}

      {facets &&
        DOMAIN_FILTERS.map(({ value, label }) => (
          <button
            key={value}
            type="button"
            className="hub-badge hub-search-badge ged-filter-badge"
            aria-pressed={filters.domain === value}
            onClick={() => setDomain(value)}
            title={`Filtrer sur le domaine ${label}`}
          >
            {withCount(label, domainCounts?.[value])}
          </button>
        ))}

      {showRetention && (
        <button
          type="button"
          className="hub-badge hub-badge-warning hub-search-badge ged-filter-badge"
          aria-pressed={Boolean(filters.retention_warning)}
          onClick={toggleRetention}
          title="Filtre local à la page affichée (aucun filtre rétention côté serveur) : documents dont la date de purge (retention_until) est à 30 jours ou moins, déjà passées comprises."
        >
          Bientôt purgeables
        </button>
      )}

      {/* v3 Task 6 : documents sans type (type nullable) — devant les
          badges de type ; sans_type=true côté API (liste ET recherche). */}
      <button
        type="button"
        className="hub-badge hub-search-badge ged-filter-badge"
        aria-pressed={Boolean(filters.sans_type)}
        onClick={() => onFiltersChange({ ...filters, sans_type: filters.sans_type ? undefined : true })}
      >
        Sans type
      </button>

      {actifTypes.map((type) => (
        <button
          key={type.id}
          type="button"
          className="hub-badge hub-search-badge ged-filter-badge"
          aria-pressed={filters.type_id === type.id}
          onClick={() => setType(type.id)}
        >
          {withCount(type.libelle, typeCounts?.[type.code])}
        </button>
      ))}

      {hasActive && (
        <button type="button" className="hub-search-badge-reset" onClick={reset}>
          Réinitialiser
        </button>
      )}
    </div>
  )
}
