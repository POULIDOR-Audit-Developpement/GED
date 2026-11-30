// Helpers purs « IA en direct » (design 2026-11-30-ia-en-direct) : déduction
// de la phase de traitement IA d'un document à partir des champs DÉJÀ
// sérialisés dans DocumentItem (type_id, aiMetaSuggested, metadata) — aucun
// appel réseau ici. Consommés par DocumentsView (polling ciblé ~2 s) ;
// aucune importation React (front sans runner de tests : vérification par
// inspection + cycle Docker verify-feature).
//
// Phases : 'extract' = pas encore de type (couvre OCR + classification) ;
// 'meta' = type posé, métadonnées pas encore écrites. Finalisation :
// aiMetaSuggested OU metadata non vide OU deadline dépassée (garde-fou
// IA désactivée / en erreur : AI_WATCH_MS max par document surveillé).

export const AI_POLL_INTERVAL_MS = 2000
export const AI_WATCH_MS = 5 * 60 * 1000

// metadata (JSONB) non-array avec ≥ 1 clé = le job meta a écrit quelque
// chose. Sans ce signal, un dépôt typé manuellement dont l'IA n'a rien à
// ajouter resterait en phase 'meta' jusqu'au deadline.
const hasMeta = (doc) =>
  doc.metadata !== null &&
  typeof doc.metadata === 'object' &&
  !Array.isArray(doc.metadata) &&
  Object.keys(doc.metadata).length > 0

// Fusion immuable : ids des documents créés par un dépôt de la session →
// deadline de surveillance (now + AI_WATCH_MS). prevMap préservé.
export function registerUploaded(createdDocs, now, prevMap = new Map()) {
  const next = new Map(prevMap instanceof Map ? prevMap : [])
  for (const doc of Array.isArray(createdDocs) ? createdDocs : []) {
    if (doc?.id) next.set(doc.id, now + AI_WATCH_MS)
  }
  return next
}

// Phase courante d'un document surveillé : null = repos (non surveillé,
// finalisé ou deadline dépassée).
export function aiPhase(doc, deadline, now) {
  if (!doc || typeof deadline !== 'number' || now >= deadline) return null
  if (!doc.type_id) return 'extract'
  if (doc.aiMetaSuggested || hasMeta(doc)) return null
  return 'meta'
}

// Map id → phase, limitée aux ids PRÉSENTS dans la page affichée (un id
// surveillé hors page ne maintient PAS le polling — prune Task 3).
export function computeProcessing(documents, watched, now) {
  const processing = new Map()
  if (!(watched instanceof Map) || watched.size === 0) return processing
  for (const doc of Array.isArray(documents) ? documents : []) {
    const deadline = watched.get(doc.id)
    if (deadline === undefined) continue
    const phase = aiPhase(doc, deadline, now)
    if (phase) processing.set(doc.id, phase)
  }
  return processing
}

// Nettoyage du watched : retire finalisés (phase null), expirés et ids
// absents de la page affichée. Retourne l'instance d'origine si rien à
// retirer (stabilité référentielle pour l'effet de nettoyage DocumentsView).
export function pruneWatched(watched, documents, now) {
  if (!(watched instanceof Map) || watched.size === 0) return watched
  const docs = Array.isArray(documents) ? documents : []
  let changed = false
  const next = new Map()
  for (const doc of docs) {
    const deadline = watched.get(doc.id)
    if (deadline === undefined) continue
    if (aiPhase(doc, deadline, now) !== null) next.set(doc.id, deadline)
    else changed = true
  }
  if (next.size !== watched.size) changed = true
  return changed ? next : watched
}
