import { useMemo, useState } from 'react'
import { CalendarClock } from 'lucide-react'
import { useApiQuery } from '@poulidor/hub-socle'
import { useDocumentActions } from '../hooks/useDocumentActions.js'
import { daysUntil, isOverdue } from '../lib/format.js'
import DocumentsTable from './DocumentsTable.jsx'

// Vue Échéances (Task 12, spec §6) : documents avec date_fin dans la fenêtre
// (GET /api/deadlines?days=N — les DÉPASSÉES sont incluses par l'API, Review
// Focus 5), regroupées en 3 sections :
//   En retard      = date_fin < aujourd'hui (badge danger)
//   Cette semaine  = ≤ 7 jours (badge warning)
//   Ce mois        = reste de la fenêtre (badge success)
// « Voir » bascule sur l'onglet Documents pré-filtré (q = titre du
// document — Task 9 : plus de filtre fiche) ;
// téléchargement branché (lecture user+, cf. spec §7).
export default function DeadlinesView({ onOpenDocument }) {
  const [days, setDays] = useState(30)
  const actions = useDocumentActions()

  const deadlinesQuery = useApiQuery({
    queryKey: ['deadlines', days],
    endpoint: '/api/deadlines',
    params: { days },
    auth: true,
  })
  const items = Array.isArray(deadlinesQuery.data) ? deadlinesQuery.data : []

  // Regroupement immuable (jamais de sort/filter en place).
  const sections = useMemo(() => {
    const overdue = items.filter((doc) => isOverdue(doc.date_fin))
    const week = items.filter((doc) => {
      const remaining = daysUntil(doc.date_fin)
      return remaining !== null && remaining >= 0 && remaining <= 7
    })
    const month = items.filter((doc) => {
      const remaining = daysUntil(doc.date_fin)
      return remaining !== null && remaining > 7
    })
    return [
      { key: 'overdue', label: 'En retard', badge: 'hub-badge-danger', docs: overdue },
      { key: 'week', label: 'Cette semaine', badge: 'hub-badge-warning', docs: week },
      { key: 'month', label: 'Ce mois', badge: 'hub-badge-success', docs: month },
    ]
  }, [items])

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-4)' }}>
      <section className="hub-panel hub-panel--padded">
        <div className="hub-toolbar">
          <span style={{ color: 'var(--hub-color-muted)' }}>
            Contrats et documents arrivant à échéance (les dépassés restent visibles).
          </span>
          <label className="hub-field" style={{ marginBottom: 0 }}>
            <span className="hub-label">Fenêtre</span>
            <select
              className="hub-select"
              value={days}
              onChange={(event) => setDays(Number(event.target.value))}
            >
              <option value={15}>15 jours</option>
              <option value={30}>30 jours</option>
              <option value={60}>60 jours</option>
              <option value={90}>90 jours</option>
            </select>
          </label>
        </div>

        {deadlinesQuery.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            Impossible de charger les échéances : {deadlinesQuery.error.message}
          </div>
        )}
        {actions.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            {actions.error.message}
          </div>
        )}

        {deadlinesQuery.isLoading ? (
          <p style={{ color: 'var(--hub-color-muted)' }}>Chargement des échéances…</p>
        ) : items.length === 0 ? (
          <div className="hub-empty-state">
            <div className="hub-empty-state-icon" aria-hidden="true">
              <CalendarClock size={24} strokeWidth={1.5} />
            </div>
            <div>
              <p className="hub-empty-state-title">Aucune échéance</p>
              <p className="hub-empty-state-description">
                Aucun document avec date de fin dans les {days} prochains jours.
              </p>
            </div>
          </div>
        ) : (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-4)' }}>
            {sections
              .filter((section) => section.docs.length > 0)
              .map((section) => (
                <div key={section.key}>
                  <div style={{ display: 'flex', alignItems: 'center', gap: 'var(--hub-space-2)', marginBottom: 'var(--hub-space-2)' }}>
                    <h3 style={{ margin: 0, fontSize: 'var(--hub-font-size-base)' }}>{section.label}</h3>
                    <span className={`hub-badge ${section.badge}`}>{section.docs.length}</span>
                  </div>
                  <DocumentsTable
                    documents={section.docs}
                    emptyLabel="Aucun document"
                    onOpen={onOpenDocument}
                    onDownload={actions.download}
                  />
                </div>
              ))}
          </div>
        )}
      </section>
    </div>
  )
}
