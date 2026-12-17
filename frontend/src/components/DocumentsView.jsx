import { useEffect, useMemo, useState } from 'react'
import { Search, UploadCloud } from 'lucide-react'
import { useApiQuery, useAuth } from '@poulidor/hub-socle'
import {
  computeProcessing,
  pruneWatched,
  registerUploaded,
} from '../lib/aiLive.js'
import { isRetentionWarning } from '../lib/format.js'
import useThresholds, { atLeast } from '../hooks/useThresholds.js'
import { useAiProgress } from '../hooks/useAiProgress.js'
import { useDocumentActions } from '../hooks/useDocumentActions.js'
import BadgeFilter from './BadgeFilter.jsx'
import DocumentActionDialogs from './DocumentActionDialogs.jsx'
import DocumentUpload from './DocumentUpload.jsx'
import DocumentsTable from './DocumentsTable.jsx'
import KeysetPagination from './KeysetPagination.jsx'
import Pagination from './Pagination.jsx'
import PdfViewer from './PdfViewer.jsx'

// Vue Documents globale (spec §6, cœur d'usage) — DEUX SOURCES selon q :
// - q vide : liste v1 GET /api/documents (queryKey ['documents', filtres,
//   cursor] — fenêtrage keyset vague 2 Task 7 : pile de curseurs, chaque
//   page est une entrée de cache distincte, PAS de total) ;
// - q non vide (debounce 300 ms conservé) : recherche v2 Meilisearch
//   GET /api/documents/search (queryKey ['documents', 'search', filtres] —
//   ruling 7, shape identique aux listes v1) avec facettes à compteurs et
//   chip « Recherche dégradée » DISCRÈTE quand le repli SQL est actif
//   (degraded:true — ruling 1, jamais de bannière pleine largeur).
// Filtres combinables : type (id canonique, résolu en type_code en mode
// recherche), « sans type » (sans_type=true côté API, liste ET recherche —
// v3 Task 6), statut 4 états, domaine (recherche uniquement), identité
// client/salarié (ext_kind — Task 9 : plus de filtre fiche, le chip
// libellé lit personName depuis les items côté tableau), et « Bientôt
// purgeables » (liste uniquement, v2 §9/§11 : FILTRE CLIENT sur
// les items de la page affichée via isRetentionWarning — aucun filtre
// rétention serveur ; la pagination reste serveur, la limite est documentée
// en title de la chip).
// Actions par ligne : télécharger, modifier, archiver/désarchiver,
// supprimer, réessayer l'indexation (failed, manager+) ; partage FT Task 12.
const NO_PROCESSING = new Map()

export default function DocumentsView({ canWrite, searchSeed, onOpenFiche }) {
  const { getAppRole } = useAuth()
  const thresholds = useThresholds()
  // Dépôt général : gate sur le seuil RUNTIME `documents_upload` (défaut
  // user — design 2026-12-02-fiche-personne), miroir PersonFiche : sans
  // ça, un user n'avait AUCUN bouton Déposer ici alors que la fiche lui
  // en offre un (review wave finale #1). `canWrite` (manager) reste la
  // gate des actions de LIGNE (édition/archivage/suppression — seuil
  // `documents_edit`/fixes manager, hors périmètre).
  const canUpload = atLeast(getAppRole(), thresholds?.documents_upload)
  const [filters, setFilters] = useState({}) // { q, type_id, sans_type, domain, status, ext_kind, retention_warning }
  const [qInput, setQInput] = useState('')
  const [page, setPage] = useState(1)
  // Pagination keyset (vague 2 Task 7, mode liste uniquement) : pile de
  // curseurs — le curseur courant est le DERNIER élément ('' = première
  // page). « Suivant » empile le next_cursor reçu du backend, « Précédent »
  // dépile ; tout changement de filtre ou de mode vide la pile (les
  // curseurs d'une autre fenêtre n'ont plus aucun sens).
  const [cursorStack, setCursorStack] = useState([])
  const [uploadOpen, setUploadOpen] = useState(false)
  // Task 4 (viewer PDF) : document affiché dans l'aperçu embarqué — null =
  // viewer fermé, layout split inactif (la section résultats reste seule).
  const [viewerDoc, setViewerDoc] = useState(null)
  // IA en direct (design 2026-11-30-ia-en-direct) : ids surveillés des
  // documents DÉPOSÉS DANS LA SESSION (via onUploaded du dialogue) →
  // deadline de surveillance (5 min, garde-fou IA désactivée/erreur).
  // Le badge d'étape (phase extract/meta) est dérivé de ce set — la
  // FRAÎCHEUR des données vient du ticker global (useAiProgress).
  const [watched, setWatched] = useState(() => new Map())
  const handleUploaded = (createdDocs) =>
    setWatched((prev) => registerUploaded(createdDocs, Date.now(), prev))
  // Détection IA manuelle : au SUCCÈS de la planification (200), le document
  // rejoint le suivi « IA en direct » (miroir registerUploaded — badge
  // d'étape extract/meta armé ; la fraîcheur des données vient du ticker
  // global `useAiProgress`) ; en échec (409 IA off/down, 403…), rien à
  // surveiller : l'erreur s'affiche via actions.error.
  const handleAnalyze = (doc) =>
    actions.analyze(doc, {
      onSuccess: () => setWatched((prev) => registerUploaded([doc], Date.now(), prev)),
    })
  // Ticker temps réel GLOBAL (design 2026-12-01-ai-ticker) : TOUTE écriture
  // sur les documents (pipeline IA, édition humaine, autre utilisateur,
  // re-traitement) fait bouger la signature du ticker → invalidation
  // ['documents']+['document'] → la vue se met à jour SANS rechargement.
  // Cadence adaptative : 1 s tant qu'un job est en vol ou qu'un dépôt de
  // session est surveillé, 3 s au repos.
  // Signal de fin (design 2026-12-01-ia-live-badge) : le set surveillé part
  // en `?ids=` (clé triée = ordre d'arrivée indifférent) et le tick renvoie
  // `active` — la phase d'une ligne n'existe QUE sur un id actif.
  // Design 2026-12-14-meta-fail-visibility (review Critical 1) : le doc
  // OUVERT dans le viewer reste dans `?ids=` même après la fin de son job —
  // sinon le prune le retire au tick même où `meta_failed` devient
  // disponible et le bandeau d'échec n'a jamais le temps de s'afficher.
  const watchedIdsKey = useMemo(
    () =>
      Array.from(
        new Set([...watched.keys(), viewerDoc?.id].filter(Boolean)),
      )
        .sort()
        .join(','),
    [watched, viewerDoc],
  )
  const ticker = useAiProgress({ idsKey: watchedIdsKey })
  // undefined = tick de ce set pas encore reçu → ids supposés actifs
  // (badge immédiat au dépôt, lib/aiLive).
  const activeIds = ticker.data?.active ? new Set(ticker.data.active) : undefined
  // Design 2026-12-14-meta-fail-visibility + 2026-12-17-ged-ia-depot-phase1 :
  // détections/enrichissements IA échoués (dernier event = meta_failed ou
  // classify_failed, ticker `ai_failed`) — épurés des ids ACTIFS (pas
  // d'alerte pendant un job en vol, le badge live suffit) ; undefined =
  // tick pas reçu, aucune alerte supposée. Passé au viewer → panneau
  // métadonnées, et au tableau → badge « IA indisponible ».
  const aiFailedIds = ticker.data?.ai_failed
    ? new Set(ticker.data.ai_failed.filter((id) => !activeIds?.has(id)))
    : undefined
  const actions = useDocumentActions()
  const { authFetch } = useAuth()

  // Dépôt en masse : « Visualiser le doublon » depuis l'avertissement du
  // dialogue — charge le document existant et l'ouvre dans le viewer
  // embarqué (le dialogue de dépôt se ferme).
  const handleViewDocumentById = async (docId) => {
    setUploadOpen(false)
    try {
      const response = await authFetch(`/api/documents/${docId}`)
      if (!response.ok) return
      setViewerDoc(await response.json())
    } catch {
      // silencieux : l'utilisateur peut réessayer depuis l'avertissement
    }
  }

  // Seed (recherche globale dashboard / lien depuis une échéance) :
  // remplace les filtres et repart à la page 1.
  useEffect(() => {
    if (searchSeed?.nonce === undefined) return
    const seedFilters = searchSeed.filters || {}
    setFilters(seedFilters)
    setQInput(seedFilters.q || '')
    setPage(1)
    setCursorStack([])
  }, [searchSeed?.nonce]) // eslint-disable-line react-hooks/exhaustive-deps

  // Recherche q avec anti-rebond (300 ms) — pagination serveur préservée,
  // une requête par saisie stabilisée (perf spec §8).
  const [debouncedQ, setDebouncedQ] = useState('')
  useEffect(() => {
    const timer = setTimeout(() => setDebouncedQ(qInput.trim()), 300)
    return () => clearTimeout(timer)
  }, [qInput])
  useEffect(() => {
    setFilters((previous) => ({
      ...previous,
      q: debouncedQ || undefined,
      // Le filtre domaine n'existe que côté /search : retiré quand on
      // repasse en liste v1 (sinon badge actif invisible et état fantôme).
      domain: debouncedQ ? previous.domain : undefined,
      // Le filtre « Bientôt purgeables » n'existe qu'en liste (client-side
      // sur les items de la page) : retiré en mode recherche (même raison).
      retention_warning: debouncedQ ? undefined : previous.retention_warning,
    }))
    setPage(1)
    // Bascule de mode (q vide ↔ non vide) incluse : les curseurs keyset de
    // l'ancienne source ne signifient rien pour la nouvelle.
    setCursorStack([])
  }, [debouncedQ])

  const typesQuery = useApiQuery({
    queryKey: ['document-types'],
    endpoint: '/api/document-types',
    auth: true,
  })
  const types = Array.isArray(typesQuery.data) ? typesQuery.data : []

  // Les hits Meilisearch portent type_code mais PAS type_id : résolu via la
  // liste des types pour que le dialogue d'édition pré-sélectionne le BON
  // type (sinon le select tomberait silencieusement sur la 1re option).
  const withResolvedType = (doc) =>
    doc.type_id
      ? doc
      : { ...doc, type_id: types.find((type) => type.code === doc.type_code)?.id }

  const searchMode = Boolean(filters.q)
  // Le filtre type reste un id côté UI ; /search filtre sur le CODE.
  const selectedTypeCode = searchMode
    ? types.find((type) => type.id === filters.type_id)?.code
    : undefined

  const listFilters = { ...filters, page }
  // Curseur keyset courant (mode liste) : '' = première page.
  const cursor = cursorStack.length > 0 ? cursorStack[cursorStack.length - 1] : ''
  const documentsQuery = useApiQuery({
    queryKey: searchMode
      ? ['documents', 'search', { ...listFilters, type_code: selectedTypeCode }]
      : // Le curseur fait partie de la clé : chaque page keyset est une
        // entrée de cache distincte (retour « Précédent » instantané).
        ['documents', filters, cursor],
    endpoint: searchMode ? '/api/documents/search' : '/api/documents',
    params: searchMode
      ? {
          q: listFilters.q,
          type_code: selectedTypeCode,
          domain: listFilters.domain,
          status: listFilters.status,
          ext_kind: listFilters.ext_kind,
          // v3 Task 6 : documents sans type (chaîne 'true', liste ET
          // recherche — absent sinon, aucun filtre).
          sans_type: listFilters.sans_type ? 'true' : undefined,
          page,
          page_size: 20,
        }
      : {
          type_id: listFilters.type_id,
          status: listFilters.status,
          ext_kind: listFilters.ext_kind,
          sans_type: listFilters.sans_type ? 'true' : undefined,
          // Keyset vague 2 (§3.1) : le param `page` a disparu de l'API
          // liste ; curseur absent = première page. (q n'est pas envoyé :
          // non vide ⇒ mode recherche.)
          cursor: cursor || undefined,
          page_size: 20,
        },
    auth: true,
    // RAFRAÎCHISSEMENT : assuré par le ticker GLOBAL `useAiProgress`
    // (design 2026-12-01-ai-ticker, monté plus haut) — signature
    // in_flight/last_change → invalidation ['documents']+['document'],
    // cadence adaptative 1 s en vol / 3 s au repos. Le refetchInterval
    // ciblé v1 (2 s, dépôts de session) est supprimé : subsumé.
  })

  // Facettes servies uniquement en mode recherche (repli dégradé → {} :
  // les badges restent cliquables, sans compteurs).
  const facets = searchMode ? documentsQuery.data?.facets ?? null : null
  const degraded = searchMode && documentsQuery.data?.degraded === true

  const changeFilters = (next) => {
    setFilters(next)
    setPage(1)
    // Nouvelle fenêtre de résultats : les curseurs accumulés ne
    // correspondent plus aux filtres — retour à la première page keyset.
    setCursorStack([])
  }

  // Navigation keyset (mode liste) : « Suivant » empile le next_cursor reçu
  // (il devient le curseur courant au prochain rendu), « Précédent » dépile
  // — la page précédente est déjà en cache TanStack sous son propre curseur.
  // Garde anti-doublon : jamais empiler un cursor identique au sommet
  // (double clic « Suivant » avant refetch) — la fenêtre suivante serait
  // identique et « Précédent » semblerait sans effet. Mise à jour immuable.
  const pushCursor = () => {
    const nextCursor = documentsQuery.data?.next_cursor
    if (!nextCursor) return
    setCursorStack((stack) =>
      stack[stack.length - 1] !== nextCursor ? [...stack, nextCursor] : stack,
    )
  }
  const popCursor = () => setCursorStack((stack) => stack.slice(0, -1))

  // Les hits Meilisearch portent type_code mais PAS type_id : résolu via
  // withResolvedType (défini plus haut).
  const documents = (documentsQuery.data?.items ?? []).map(withResolvedType)
  // Chip « Bientôt purgeables » (review finale I5) : filtre CLIENT appliqué
  // aux items de la page affichée uniquement — la pagination et le total
  // restent serveurs (aucun paramètre rétention côté API) ; la limite est
  // documentée en title de la chip. Combinable aux autres filtres.
  const retentionOnly = !searchMode && filters.retention_warning === true
  const visibleDocuments = retentionOnly
    ? documents.filter((doc) => isRetentionWarning(doc.retention_until))
    : documents
  // Total Meilisearch — mode recherche uniquement : la liste keyset ne
  // renvoie PAS de total (vague 2, plus de COUNT) et n'affiche pas ce
  // compteur (Pagination n'est rendue qu'en recherche).
  const total = documentsQuery.data?.total ?? 0

  // IA en direct : phase par ligne ('extract' | 'meta', badge d'étape de
  // DocumentsTable), calculée au rendu — ≤ 20 items, pas de memo. La
  // fraîcheur des données vient du ticker global (useAiProgress) ; la fin
  // du badge vient de son `active` (job terminé, écrit ou non).
  // LIMITATION v1 (revue #2) : en mode recherche, AUCUN état AI-live (ni
  // badge ni étiquettes — les hits n'embarquent pas metadata/aiMetaSuggested,
  // le badge y mentirait jusqu'au deadline) → Map stable partagée.
  const processingMap = searchMode
    ? NO_PROCESSING
    : computeProcessing(visibleDocuments, watched, Date.now(), activeIds)

  // Prune des ids finalisés / expirés / hors page affichée : l'effet tourne
  // à chaque rendu mais setWatched ne change l'état QUE si pruneWatched
  // retourne une NOUVELLE Map (stabilité référentielle) — pas de boucle.
  // activeIds dans les dépendances : la fin d'un job (tick) pruned l'id dès
  // qu'il n'est plus actif, même sans refetch de la liste.
  useEffect(() => {
    setWatched((prev) =>
      pruneWatched(
        prev,
        visibleDocuments,
        Date.now(),
        activeIds,
        // Design 2026-12-14-meta-fail-visibility : le doc ouvert au viewer
        // n'est JAMAIS pruné tant qu'il est ouvert (bandeau d'échec IA).
        viewerDoc?.id ? new Set([viewerDoc.id]) : undefined,
      ),
    )
  }, [visibleDocuments, activeIds, viewerDoc])

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-4)' }}>
      {/* Task 4 : wrapper split liste + viewer — la classe n'est active que
          viewer ouvert (section résultats inchangée à l'intérieur) ; sous
          820 px le viewer s'empile sous la liste (.ged-viewer-split). */}
      <div className={viewerDoc ? 'ged-viewer-split' : undefined}>
      <section className="hub-panel hub-panel--padded">
        <div className="hub-toolbar">
          <div className="hub-search-input-wrapper" style={{ maxWidth: 380 }}>
            <span className="hub-search-input-icon" aria-hidden="true">
              <Search size={16} />
            </span>
            <input
              className="hub-input hub-search-input"
              value={qInput}
              onChange={(event) => setQInput(event.target.value)}
              placeholder="Rechercher (titre, fichier, personne, contenu)…"
              aria-label="Rechercher un document"
            />
          </div>
          {degraded && (
            <span
              className="hub-badge ged-badge-muted"
              title="Moteur de recherche indisponible — résultats du repli base de données, facettes et plein-texte indisponibles."
            >
              Recherche dégradée
            </span>
          )}
          {canUpload && (
            <button type="button" className="hub-button" onClick={() => setUploadOpen(true)}>
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                <UploadCloud size={16} /> Déposer
              </span>
            </button>
          )}
        </div>

        <BadgeFilter
          filters={filters}
          onFiltersChange={changeFilters}
          types={types}
          facets={facets}
          showRetention={!searchMode}
        />

        {actions.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            {actions.error.message}
          </div>
        )}
        {documentsQuery.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            Impossible de charger les documents : {documentsQuery.error.message}
          </div>
        )}

        {documentsQuery.isLoading ? (
          <p style={{ color: 'var(--hub-color-muted)' }}>Chargement des documents…</p>
        ) : (
          <>
            <DocumentsTable
              documents={visibleDocuments}
              canWrite={canWrite}
              emptyLabel="Aucun document"
              /* Design 2026-11-30-refonte-vues-ged : mode compact du tableau
                 quand le viewer est ouvert (split) — plus de scroll latéral. */
              compact={Boolean(viewerDoc)}
              onView={setViewerDoc}
              onDownload={actions.download}
              onEdit={actions.openEdit}
              onToggleStatus={actions.toggleStatus}
              onDelete={actions.askDelete}
              onShare={actions.share}
              onReindex={actions.reindex}
              onAnalyze={handleAnalyze}
              reindexPending={actions.reindexPending}
              processing={processingMap}
              /* Design 2026-12-17 : badge statique « IA indisponible » sur
                 les documents dont le dernier event IA est un échec. */
              aiFailedIds={aiFailedIds}
              /* Menu contextuel clic droit (Task 10) : types pour le retype
                 rapide, ancrage métadonnées pour le dialogue d'édition. */
              types={types}
              onEditMetadata={(doc) => actions.openEdit({ ...doc, _initialSection: 'metadata' })}
            />
            {searchMode ? (
              <Pagination page={page} pageSize={20} total={total} onPage={setPage} />
            ) : (
              <KeysetPagination
                hasMore={documentsQuery.data?.has_more === true}
                canPrev={cursorStack.length > 0}
                onPrev={popCursor}
                onNext={pushCursor}
              />
            )}
          </>
        )}
      </section>

      {/* Task 4 : viewer PDF embarqué (fermeture = Échap ou bouton ✕ dans la
          toolbar). Query seulement en mode recherche — en mode liste le
          viewer s'ouvre sans couche de surlignage (spec §5.4) ; le
          téléchargement réutilise l'action existante (useDocumentActions). */}
      {viewerDoc && (
        <PdfViewer
          doc={viewerDoc}
          query={searchMode ? (filters.q || null) : null}
          onClose={() => setViewerDoc(null)}
          onDownload={actions.download}
          /* Task 5 (design 2026-11-30) : panneau métadonnées sous la
             prévisualisation — types pour les libellés du meta_schema,
             Modifier (canWrite) rouvre le dialogue d'édition ancré
             « métadonnées » (même construction que le menu contextuel). */
          types={types}
          aiFailedIds={aiFailedIds}
          onEditMetadata={
            canWrite
              ? () => actions.openEdit({ ...viewerDoc, _initialSection: 'metadata' })
              : null
          }
        />
      )}
      </div>

      {uploadOpen && (
        <DocumentUpload
          types={types}
          onClose={() => setUploadOpen(false)}
          onViewDocument={handleViewDocumentById}
          /* IA en direct : les ids des items créés alimentent la
             surveillance (polling ~2 s tant que l'IA y travaille). */
          onUploaded={handleUploaded}
          /* Chip « Fiche » des résultats de recherche (design
              2026-12-02-fiche-personne) : App route vers l'onglet
              Personnes avec la fiche ouverte. */
          onOpenFiche={onOpenFiche}
        />
      )}

      <DocumentActionDialogs actions={actions} types={types} />
    </div>
  )
}
