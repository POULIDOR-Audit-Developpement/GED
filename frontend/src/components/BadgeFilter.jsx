import { X } from 'lucide-react'

// Filtres badges cliquables et COMBINABLES (spec §6 + v2 §5, pattern
// badge-search du parc) : type de document, statut de cycle de vie (4 états
// v2), domaine RH/Médico-social et fiche (chip posée par la navigation depuis
// PersonDetail) — combinés avec la recherche q côté serveur.
//
// DEUX MODES :
// - liste v1 (facets absent) : GET /api/documents — filtres type_id + status
//   actif/archive, pas de domaine (endpoint v1 ne l'accepte pas) + chip
//   « Bientôt purgeables » (v2 §9/§11, review finale I5 : FILTRE CLIENT sur
//   les items de la page affichée via isRetentionWarning — l'endpoint n'a
//   pas de filtre rétention serveur ; la limite est documentée en title) ;
// - recherche v2 (facets = facetDistribution de /api/documents/search, mode
//   q non vide) : mêmes badges + domaine, AVEC compteurs de facettes servirs
//   par Meilisearch (type_code résolu en id via la liste `types`). Compteurs
//   affichés seulement quand la facette existe (repli dégradé → facets {}).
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

export default function BadgeFilter({
  filters,
  onFiltersChange,
  types = [],
  personLabel,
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
  const toggleRetention = () => {
    onFiltersChange({
      ...filters,
      retention_warning: filters.retention_warning ? undefined : true,
    })
  }
  const clearPerson = () => {
    onFiltersChange({ ...filters, person_id: undefined })
  }
  const reset = () => onFiltersChange({ q: filters.q })

  const hasActive = Boolean(
    filters.type_id || filters.status || filters.domain || filters.person_id || filters.retention_warning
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

      {filters.person_id && (
        <button
          type="button"
          className="hub-badge hub-badge--pill hub-search-badge ged-filter-badge"
          aria-pressed="true"
          onClick={clearPerson}
          title="Retirer le filtre fiche"
        >
          Fiche : {personLabel || filters.person_id}
          <X size={12} className="hub-search-badge-icon" aria-hidden="true" />
        </button>
      )}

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
