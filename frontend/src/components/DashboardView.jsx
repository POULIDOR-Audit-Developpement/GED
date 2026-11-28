import { useState } from 'react'
import { CalendarClock, FileText, Search } from 'lucide-react'
import { useApiQuery } from '@poulidor/hub-socle'

// Tableau de bord (spec §6) : compteurs — documents actifs = total de
// GET /api/documents/stats?status=actif (compteur SQL dédié : la liste
// keyset ne renvoie PAS de total, spec vague 2 §3.2 — lire `total` sur la
// liste donnait 0 permanent, cf. retour utilisateur 28/11/2026) ;
// échéances 30 j = longueur du tableau GET /api/deadlines?days=30. Task 9
// (plan 2026-11-22-ged-identities-ged-am) : les cartes compteurs fiches
// disparaissent avec le CRUD fiches supprimé — compteurs documents
// uniquement. Les queryKeys restent préfixes des clés métier : toute
// invalidation ['documents'] / ['deadlines'] resynchronise le dashboard.
//
// Recherche globale : la saisie est poussée vers Documents (App porte le
// seed) — la cible Fiches n'existe plus (Task 9).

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

export default function DashboardView({ onSearchDocuments, onOpenTab }) {
  const [search, setSearch] = useState('')

  const docsQuery = useApiQuery({
    queryKey: ['documents', 'stats', { status: 'actif' }],
    endpoint: '/api/documents/stats',
    params: { status: 'actif' },
    auth: true,
  })
  const deadlinesQuery = useApiQuery({
    queryKey: ['deadlines', 30],
    endpoint: '/api/deadlines',
    params: { days: 30 },
    auth: true,
  })

  const error = docsQuery.error || deadlinesQuery.error
  const loading = docsQuery.isLoading || deadlinesQuery.isLoading

  const submitDocuments = (event) => {
    event.preventDefault()
    onSearchDocuments(search.trim())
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
              placeholder="Rechercher un document…"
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
      </div>
    </div>
  )
}
