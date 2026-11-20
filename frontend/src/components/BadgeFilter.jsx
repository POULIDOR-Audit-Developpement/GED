import { X } from 'lucide-react'

// Filtres badges cliquables et COMBINABLES (spec §6, pattern badge-search du
// parc) : type de document, statut actif/archivé, fiche (chip posée par la
// navigation depuis PersonDetail) — combinés avec la recherche q côté serveur
// (GET /api/documents accepte person_id+type_id+status+q simultanément).
//
// ÉCART DOCUMENTÉ : le badge « échéance » de la spec §6 n'est pas implémenté
// ici — l'endpoint /api/documents ne filtre PAS sur date_fin (contrat Task 7),
// et un filtrage client casserait la pagination serveur (anti-pattern
// badge-search-system). Ce besoin est couvert par la vue Échéances (Task 12).
//
// Badge actif = teinte primaire (hub-badge par défaut) ; inactif = ton
// surface/muted via aria-pressed (règle .ged-filter-badge dans index.css).
export default function BadgeFilter({ filters, onFiltersChange, types = [], personLabel }) {
  const setStatus = (value) => {
    onFiltersChange({ ...filters, status: filters.status === value ? undefined : value })
  }
  const setType = (typeId) => {
    onFiltersChange({ ...filters, type_id: filters.type_id === typeId ? undefined : typeId })
  }
  const clearPerson = () => {
    onFiltersChange({ ...filters, person_id: undefined })
  }
  const reset = () => onFiltersChange({ q: filters.q })

  const hasActive = Boolean(filters.type_id || filters.status || filters.person_id)
  const actifTypes = types.filter((type) => type.actif)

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

      <button
        type="button"
        className="hub-badge hub-search-badge ged-filter-badge"
        aria-pressed={filters.status === 'actif'}
        onClick={() => setStatus('actif')}
      >
        Actifs
      </button>
      <button
        type="button"
        className="hub-badge hub-search-badge ged-filter-badge"
        aria-pressed={filters.status === 'archive'}
        onClick={() => setStatus('archive')}
      >
        Archivés
      </button>

      {actifTypes.map((type) => (
        <button
          key={type.id}
          type="button"
          className="hub-badge hub-search-badge ged-filter-badge"
          aria-pressed={filters.type_id === type.id}
          onClick={() => setType(type.id)}
        >
          {type.libelle}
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
