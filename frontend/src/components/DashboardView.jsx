import { useState } from 'react'
import { CalendarClock, FileText, Search, Users } from 'lucide-react'
import { useApiQuery } from '@poulidor/hub-socle'

// Tableau de bord (spec §6) : compteurs via les requêtes EXISTANTES
// (aucun endpoint dédié) — documents actifs = total de
// GET /api/documents?status=actif&page_size=1 ; échéances 30 j = longueur
// du tableau GET /api/deadlines?days=30 ; fiches = totals des deux kinds.
// Les queryKeys sont préfixes des clés métier : toute invalidation
// ['documents'] / ['deadlines'] / ['persons'] resynchronise le dashboard.
//
// Recherche globale : choix cohérent — la même saisie est poussée vers
// Fiches OU Documents via les deux boutons (App porte les seeds).

function StatCard({ icon, label, value, hint, loading, onClick }) {
  return (
    <button
      type="button"
      className="hub-stat-card"
      onClick={onClick}
      style={{ textAlign: 'left', cursor: 'pointer', padding: 'var(--hub-space-4)' }}
    >
      <div className="hub-stat-card-icon" aria-hidden="true">{icon}</div>
      <div className="hub-stat-card-body">
        <p className="hub-stat-card-label">{label}</p>
        <p className="hub-stat-card-value">{loading ? '…' : value}</p>
        {hint && (
          <p className="hub-stat-card-trend hub-stat-card-trend--neutral">{hint}</p>
        )}
      </div>
    </button>
  )
}

export default function DashboardView({ onSearchFiches, onSearchDocuments, onOpenTab }) {
  const [search, setSearch] = useState('')

  const docsQuery = useApiQuery({
    queryKey: ['documents', { status: 'actif', page_size: 1 }],
    endpoint: '/api/documents',
    params: { status: 'actif', page_size: 1 },
    auth: true,
  })
  const deadlinesQuery = useApiQuery({
    queryKey: ['deadlines', 30],
    endpoint: '/api/deadlines',
    params: { days: 30 },
    auth: true,
  })
  const clientsQuery = useApiQuery({
    queryKey: ['persons', { kind: 'client', page_size: 1 }],
    endpoint: '/api/persons',
    params: { kind: 'client', page_size: 1 },
    auth: true,
  })
  const salariesQuery = useApiQuery({
    queryKey: ['persons', { kind: 'salarie', page_size: 1 }],
    endpoint: '/api/persons',
    params: { kind: 'salarie', page_size: 1 },
    auth: true,
  })

  const error =
    docsQuery.error || deadlinesQuery.error || clientsQuery.error || salariesQuery.error
  const loading =
    docsQuery.isLoading || deadlinesQuery.isLoading || clientsQuery.isLoading || salariesQuery.isLoading

  const submitDocuments = (event) => {
    event.preventDefault()
    onSearchDocuments(search.trim())
    setSearch('')
  }
  const submitFiches = (event) => {
    event.preventDefault()
    onSearchFiches(search.trim())
    setSearch('')
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-4)' }}>
      {error && (
        <div className="hub-alert hub-alert-danger" role="alert">
          Impossible de charger les compteurs : {error.message}
        </div>
      )}

      <section className="hub-panel hub-panel--padded">
        <form
          onSubmit={submitDocuments}
          style={{ display: 'flex', gap: 'var(--hub-space-3)', flexWrap: 'wrap', alignItems: 'center' }}
        >
          <div className="hub-search-input-wrapper" style={{ flex: 1, minWidth: 220 }}>
            <span className="hub-search-input-icon" aria-hidden="true">
              <Search size={16} />
            </span>
            <input
              className="hub-input hub-search-input"
              value={search}
              onChange={(event) => setSearch(event.target.value)}
              placeholder="Rechercher un document, une fiche, un dossier…"
              aria-label="Recherche globale"
            />
          </div>
          <button
            type="submit"
            className="hub-button hub-button-secondary"
            disabled={loading}
          >
            Chercher dans les documents
          </button>
          <button
            type="button"
            className="hub-button hub-button-secondary"
            onClick={submitFiches}
            disabled={loading}
          >
            Chercher dans les fiches
          </button>
        </form>
      </section>

      <div className="ged-stats-grid">
        <StatCard
          icon={<FileText size={20} strokeWidth={1.5} />}
          label="Documents actifs"
          value={docsQuery.data?.total ?? 0}
          hint="Tous types confondus"
          loading={docsQuery.isLoading}
          onClick={() => onOpenTab('documents')}
        />
        <StatCard
          icon={<CalendarClock size={20} strokeWidth={1.5} />}
          label="Échéances sous 30 jours"
          value={Array.isArray(deadlinesQuery.data) ? deadlinesQuery.data.length : 0}
          hint="Contrats arrivant à terme"
          loading={deadlinesQuery.isLoading}
          onClick={() => onOpenTab('deadlines')}
        />
        <StatCard
          icon={<Users size={20} strokeWidth={1.5} />}
          label="Fiches clients"
          value={clientsQuery.data?.total ?? 0}
          loading={clientsQuery.isLoading}
          onClick={() => onOpenTab('fiches')}
        />
        <StatCard
          icon={<Users size={20} strokeWidth={1.5} />}
          label="Fiches salariés"
          value={salariesQuery.data?.total ?? 0}
          loading={salariesQuery.isLoading}
          onClick={() => onOpenTab('fiches')}
        />
      </div>
    </div>
  )
}
