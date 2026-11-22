// Helpers de formatage partagés (dates FR, tailles) — Task 10, plan GED.
// Aucune dépendance : Intl + helpers ISO. Les dates `date_debut`/`date_fin`
// arrivent en « YYYY-MM-DD » (NaiveDate côté backend), les horodatages en
// rfc3339 (created_at/updated_at).

const dateFmt = new Intl.DateTimeFormat('fr-FR', { dateStyle: 'short' })
const dateTimeFmt = new Intl.DateTimeFormat('fr-FR', {
  dateStyle: 'short',
  timeStyle: 'short',
})

/// Horodatage rfc3339 → « 21/11/2026 » (null/absent → « — »).
export function formatDate(value) {
  if (!value) return '—'
  const date = new Date(value)
  return Number.isNaN(date.getTime()) ? '—' : dateFmt.format(date)
}

/// Horodatage rfc3339 → « 21/11/2026 14:05 » (null/absent → « — »).
export function formatDateTime(value) {
  if (!value) return '—'
  const date = new Date(value)
  return Number.isNaN(date.getTime()) ? '—' : dateTimeFmt.format(date)
}

/// Octets → « 1,4 Mo » (convention hubfiletransfert).
const numberFmt = new Intl.NumberFormat('fr-FR', { maximumFractionDigits: 1 })
export function formatBytes(value) {
  if (!value && value !== 0) return '—'
  const units = ['o', 'Ko', 'Mo', 'Go', 'To']
  let size = value
  let unit = 0
  while (size >= 1024 && unit < units.length - 1) {
    size /= 1024
    unit += 1
  }
  return `${numberFmt.format(size)} ${units[unit]}`
}

/// Date locale du jour en « YYYY-MM-DD » (comparaison lexicale sûre avec
/// date_debut/date_fin ISO du backend).
export function todayISO() {
  const now = new Date()
  const month = String(now.getMonth() + 1).padStart(2, '0')
  const day = String(now.getDate()).padStart(2, '0')
  return `${now.getFullYear()}-${month}-${day}`
}

/// Jours restants avant une échéance ISO (négatif = dépassée).
export function daysUntil(dateISO) {
  if (!dateISO) return null
  return Math.round((new Date(`${dateISO}T00:00:00`) - new Date(`${todayISO()}T00:00:00`)) / 86_400_000)
}

/// Échéance dépassée (date_fin < aujourd'hui) — regroupement « En retard »,
/// spec §6 (les dépassées sont TOUJOURS présentées, jamais exclues).
export function isOverdue(dateISO) {
  const days = daysUntil(dateISO)
  return days !== null && days < 0
}

/// Rétention « bientôt purgeable » (v2) — calcul CÔTÉ CLIENT (défaut
/// GED_RETENTION_WARNING_DAYS=30 côté backend) : true si `retention_until`
/// est à ≤ `days` jours (dates DÉJÀ PASSÉES comprises — le sweep RGPD
/// purge `retention_until < today`, ce sont les plus urgentes).
export function isRetentionWarning(dateISO, days = 30) {
  const remaining = daysUntil(dateISO)
  return remaining !== null && remaining <= days
}
