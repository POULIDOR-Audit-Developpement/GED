// Helpers purs « IA en direct » (designs 2026-11-30-ia-en-direct puis
// 2026-12-01-ia-live-badge) : déduction de la phase de traitement IA d'un
// document SURVEILLÉ à partir du signal positif du ticker
// (`GET /api/documents/ai-progress?ids=…` → `active` = ids ayant un job IA
// en vol) — aucun appel réseau ici. Consommés par DocumentsView ;
// aucune importation React (front sans runner de tests : vérification par
// inspection + cycle Docker verify-feature).
//
// Phases : 'extract' = pas encore de type (couvre OCR + classification) ;
// 'meta' = type posé, enrichissement en cours. Fin = l'id n'est plus
// `active` (job terminé, ÉCRIT OU NON : timeout doc-ia, rien à suggérer,
// IA désactivée, extraction ignorée) — le badge tombe au tick qui suit la
// fin du job, sans attendre le garde-fou. Avant ce signal, la phase était
// déduite de l'ABSENCE de résultat (`!aiMetaSuggested && !metadata`) : un
// job terminé sans écriture laissait le badge jusqu'au deadline (bug
// « Métadonnées en cours… ne disparaît pas », 01/12/2026).
//
// Garde-fou conservé : deadline de surveillance (AI_WATCH_MS max par
// document) — file bloquée, ticker en erreur (tick jamais reçu → actif).

export const AI_POLL_INTERVAL_MS = 2000
export const AI_WATCH_MS = 5 * 60 * 1000

// Fusion immuable : ids des documents créés par un dépôt de session (ou
// d'une détection IA manuelle) → deadline de surveillance (now +
// AI_WATCH_MS). prevMap préservé.
export function registerUploaded(createdDocs, now, prevMap = new Map()) {
  const next = new Map(prevMap instanceof Map ? prevMap : [])
  for (const doc of Array.isArray(createdDocs) ? createdDocs : []) {
    if (doc?.id) next.set(doc.id, now + AI_WATCH_MS)
  }
  return next
}

// Actif = le ticker a vu un job IA en vol pour cet id. `activeIds`
// undefined = tick pas encore reçu pour ce set (nouvelle clé de query au
// premier dépôt / après un prune) → on suppose ACTIF : le badge apparaît
// immédiatement, la vérité arrive au tick suivant (≤ 1 s).
const isActive = (activeIds, id) =>
  activeIds instanceof Set ? activeIds.has(id) : true

// Phase courante d'un document surveillé : null = repos (non surveillé,
// job terminé, ou deadline dépassée).
export function aiPhase(doc, deadline, now, activeIds) {
  if (!doc || typeof deadline !== 'number' || now >= deadline) return null
  if (!isActive(activeIds, doc.id)) return null
  return doc.type_id ? 'meta' : 'extract'
}

// Map id → phase, limitée aux ids PRÉSENTS dans la page affichée (un id
// surveillé hors page ne maintient PAS le polling — prune Task 3).
export function computeProcessing(documents, watched, now, activeIds) {
  const processing = new Map()
  if (!(watched instanceof Map) || watched.size === 0) return processing
  for (const doc of Array.isArray(documents) ? documents : []) {
    const deadline = watched.get(doc.id)
    if (deadline === undefined) continue
    const phase = aiPhase(doc, deadline, now, activeIds)
    if (phase) processing.set(doc.id, phase)
  }
  return processing
}

// Nettoyage du watched : retire finalisés (job terminé — phase null),
// expirés et ids absents de la page affichée. `keepIds` (design
// 2026-12-14-meta-fail-visibility) : ids à MAINTENIR même si phase null —
// le document ouvert dans le viewer reste interrogé par le ticker quand le
// job échoue (sinon l'id quitte `?ids=` au tick même où `meta_failed`
// devient disponible et le bandeau d'échec n'a jamais le temps de
// s'afficher — review Critical 1). Retourne l'instance d'origine si rien à
// retirer (stabilité référentielle pour l'effet de nettoyage DocumentsView).
export function pruneWatched(watched, documents, now, activeIds, keepIds = undefined) {
  if (!(watched instanceof Map) || (watched.size === 0 && !(keepIds instanceof Set))) return watched
  const docs = Array.isArray(documents) ? documents : []
  let changed = false
  const next = new Map()
  for (const doc of docs) {
    const deadline = watched.get(doc.id)
    if (deadline === undefined) continue
    const kept = keepIds instanceof Set && keepIds.has(doc.id)
    if (kept || aiPhase(doc, deadline, now, activeIds) !== null) next.set(doc.id, deadline)
    else changed = true
  }
  // Un keepId jamais déposé cette session (doc ancien ouvert au viewer) :
  // ajouté avec une deadline fraîche pour que le ticker l'interroge.
  if (keepIds instanceof Set) {
    for (const id of keepIds) {
      if (!id) continue
      if (!next.has(id)) {
        next.set(id, now + AI_WATCH_MS)
        changed = true
      }
    }
  }
  if (next.size !== watched.size) changed = true
  return changed ? next : watched
}
