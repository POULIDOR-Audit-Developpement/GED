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

/// « Aujourd'hui + 1 an » ou « date de début + 1 an » (raccourci du dépôt,
/// design 2026-12-02-modale-depot-ergonomie) : +1 an calendaire sur une date
/// ISO « YYYY-MM-DD » (absente → aujourd'hui) ; 29/02 → clamp au dernier jour
/// du mois (28/02), jamais 01/03 (le rollover naturel de Date).
export function plusOneYearISO(dateISO) {
  const [year, month, day] = (dateISO || todayISO()).split('-').map(Number)
  const candidate = new Date(year + 1, month - 1, day)
  if (candidate.getMonth() !== month - 1) candidate.setDate(0)
  const m = String(candidate.getMonth() + 1).padStart(2, '0')
  const d = String(candidate.getDate()).padStart(2, '0')
  return `${candidate.getFullYear()}-${m}-${d}`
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

/// Familles d'extension pour les badges de la file d'attente de dépôt
/// (design 2026-12-02-modale-depot-ergonomie) — lookup en minuscules, tout
/// ce qui n'est pas listé (ou sans extension) → 'autre'.
const EXTENSION_FAMILIES = {
  pdf: ['pdf'],
  doc: ['doc', 'docx', 'odt', 'rtf'],
  xls: ['xls', 'xlsx', 'csv', 'ods'],
  image: ['jpg', 'jpeg', 'png', 'webp', 'gif'],
}

/// Extension d'un nom de fichier en minuscules, '' si aucune — ni sans
/// point ('Makefile') ni dotfile ('.DS_Store', '.env') : le point INITIAL
/// est un préfixe de fichier caché, pas une extension (convention
/// path.extname de Node). Source unique pour famille et libellé (revue
/// 2026-12-02 : impossible de désynchroniser les deux).
function extensionOf(filename) {
  const dot = filename.lastIndexOf('.')
  if (dot <= 0) return ''
  return filename.slice(dot + 1).toLowerCase()
}

/// Famille d'extension d'un nom de fichier : 'pdf' | 'doc' | 'xls' |
/// 'image' | 'autre'. Case insensible ('a.PDF' → 'pdf').
export function extensionFamily(filename) {
  const ext = extensionOf(filename)
  if (!ext) return 'autre'
  for (const [family, extensions] of Object.entries(EXTENSION_FAMILIES)) {
    if (extensions.includes(ext)) return family
  }
  return 'autre'
}

/// Libellé du badge d'extension : extension en majuscules ('PDF', 'XLSX'),
/// '' si le fichier n'a pas d'extension visible (sans point ou dotfile).
export function extensionLabel(filename) {
  return extensionOf(filename).toUpperCase()
}
