import { useCallback, useEffect, useRef, useState } from 'react'
import {
  ChevronLeft,
  ChevronRight,
  Download,
  FileText,
  Image,
  Maximize2,
  X,
  ZoomIn,
  ZoomOut,
} from 'lucide-react'
import { useAuth } from '@poulidor/hub-socle'
import { isImageDocument } from '../lib/pdf.js'
import DocumentMetaPanel from './DocumentMetaPanel.jsx'
import * as pdfjsLib from 'pdfjs-dist'
// Worker pdf.js en asset Vite haché same-origin (?url) — la CSP nginx
// `script-src 'self'` l'autorise ; CDN et blob: sont interdits (spec §5.2).
import workerUrl from 'pdfjs-dist/build/pdf.worker.min.mjs?url'

pdfjsLib.GlobalWorkerOptions.workerSrc = workerUrl

// Zoom explicite borné 50–300 % (spec §5.3) ; null = fit-width (défaut).
const ZOOM_MIN = 50
const ZOOM_MAX = 300
const ZOOM_STEP = 25
// Marge autour du canvas dans la zone de page (même valeur que le padding
// de .ged-viewer-page) pour le calcul fit-width.
const PAGE_PADDING = 12
// Task 5 — cap du scan texte : au-delà de 200 pages le scan s'arrête et le
// compteur d'occurrences passe en « n / 200+ » (total non garanti).
const SCAN_PAGE_CAP = 200

// ---------------------------------------------------------------------------
// Task 5 — matching littéral normalisé (helpers module-local, non exportés).
// ---------------------------------------------------------------------------

// Normalisation du matching : NFD → retrait des diacritiques → lowercase.
// La SEULE regex est une classe de caractères CONSTANTE (combining marks) ;
// la recherche elle-même n'utilise JAMAIS de regex construite sur l'input
// utilisateur — indexOf littéral uniquement (Review Focus 4 : pas de
// new RegExp(query), pas de métacaractères interprétés).
const DIACRITICS_RANGE = /[\u0300-\u036f]/g
function normalizeForMatch(value) {
  return String(value ?? '')
    .normalize('NFD')
    .replace(DIACRITICS_RANGE, '')
    .toLowerCase()
}

// Indices de DÉBUT (sur la chaîne NORMALISÉE de l'item) de toutes les
// occurrences littérales, non chevauchantes, en boucle indexOf. La longueur
// d'un match vaut normalizedQuery.length (longueurs comparées sur chaînes
// normalisées) ; le report vers la largeur px se proportionne sur
// item.str.length (Step 1 du plan).
function findItemMatches(item, normalizedQuery) {
  const normalizedText = normalizeForMatch(item?.str)
  if (!normalizedQuery || normalizedText.length === 0) return []
  const starts = []
  let from = 0
  for (;;) {
    const start = normalizedText.indexOf(normalizedQuery, from)
    if (start === -1) break
    starts.push(start)
    from = start + normalizedQuery.length
  }
  return starts
}

// Rectangle px viewport d'un match [start, start + matchLen) — MÉCANISME
// UNIQUE : transform×viewport (Util.transform). tx[4]/tx[5] = origine de la
// ligne de base en px CSS ; hypot(tx[2], tx[3]) = hauteur de police px ;
// x de départ et largeur = item.width (unités PDF) × viewport.scale,
// proportionnés par start / matchLen rapportés à item.str.length.
// Approximation assumée : boîte [baseline − fontHeight, baseline] (couvre
// les ascendantes, alignée sur la ligne de base).
function itemMatchRect(item, start, matchLen, viewport) {
  const tx = pdfjsLib.Util.transform(viewport.transform, item.transform)
  const fontHeight = Math.hypot(tx[2], tx[3])
  const strLen = item.str.length || 1
  return {
    left: tx[4] + (item.width * viewport.scale * start) / strLen,
    top: tx[5] - fontHeight,
    width: (item.width * viewport.scale * matchLen) / strLen,
    height: fontHeight,
  }
}

// Pose/retire la classe « occurrence courante » sur les divs .ged-hl du
// conteneur d'overlay (ordre des enfants = ordre des rects de la page).
function applyCurrentHighlight(overlay, rectIndex) {
  for (let i = 0; i < overlay.children.length; i += 1) {
    overlay.children[i].classList.toggle('ged-hl--current', i === rectIndex)
  }
}

// Viewer PDF embarqué (pdf.js, spec §5.3) — canvas à devicePixelRatio,
// fit-width par défaut, re-render UNIQUEMENT sur changement page / zoom /
// resize (ResizeObserver). Chargement via authFetch du socle (Bearer +
// refresh automatique) sur le flux /download existant, avec garde
// Content-Type (Review Focus 3) : un filename menteur « .pdf » qui n'est
// pas un PDF donne l'erreur dédiée « Aperçu indisponible pour ce format »,
// jamais un canvas corrompu.
// Cleanup systématique : renderTask.cancel() avant chaque re-render et au
// démontage, pdf.destroy() + AbortController.abort() au démontage.
// Aucune animation : états de chargement/erreur statiques, sans spinner.
//
// Task 5 (surlignage) : `query` déclenche la couche d'occurrences —
// matching littéral normalisé (normalizeForMatch + indexOf, jamais de regex
// sur l'input), scan texte progressif page par page (cap 200 pages, cache
// Map page→items) APRÈS le premier rendu, overlays .ged-hl / .ged-hl--current
// en divs absolues px viewport dérivées du rendu courant (aucun état React
// pour les rects), navigation ‹ › occurrence avec compteur « n / total ».
// query absent/null → aucun getTextContent, couche entièrement ignorée.
//
// v3 (Task 5, plan 2026-11-29-ged-generalisation) : le viewer affiche aussi
// les IMAGES (Content-Type `image/*`) — blob → object URL (révoqué au
// changement de doc / Réessayer / démontage), rendu <img> fit-width, zoom
// en transform: scale (aucune animation, aucun re-render pixel) ;
// couche de surlignage et navigation de page sautées (PDF uniquement).
// Un Content-Type ni PDF ni image → erreur « Aperçu indisponible pour ce
// format » existante.
export default function PdfViewer({ doc, query, onClose, onDownload, types = [], metaFailedIds = undefined, onEditMetadata = null }) {
  const { authFetch } = useAuth()
  const [status, setStatus] = useState('loading') // 'loading' | 'error' | 'ready'
  const [errorMsg, setErrorMsg] = useState(null)
  const [numPages, setNumPages] = useState(0)
  const [page, setPage] = useState(1)
  const [zoom, setZoom] = useState(null) // null = fit-width
  const [reloadNonce, setReloadNonce] = useState(0)
  // v3 Task 5 — branche image : object URL du blob téléchargé (null = mode
  // PDF / chargement). Révoqué systématiquement au cleanup de l'effet de
  // chargement (changement de doc, Réessayer, démontage).
  const [imageUrl, setImageUrl] = useState(null)
  // Task 5 — modèle occurrences : [{ page, rectIndex }] (rectIndex = index
  // du rect sur CETTE page, ordre = ordre des items puis des matches) ;
  // current = index dans occurrences, -1 = pas encore positionné ;
  // scanCapped = cap 200 pages atteint (compteur « n / 200+ »).
  const [occurrences, setOccurrences] = useState([])
  const [current, setCurrent] = useState(-1)
  const [scanCapped, setScanCapped] = useState(false)

  const containerRef = useRef(null) // .ged-viewer-page (source fit-width + ResizeObserver)
  const canvasRef = useRef(null)
  const pdfRef = useRef(null)
  const renderTaskRef = useRef(null)
  // Génération du rendu courant : une invocation dépassée (re-render plus
  // récent, destroy du document) ne doit ni toucher le canvas ni écraser
  // l'état — un getPage() en vol au moment d'un changement de doc rejette
  // APRÈS que le nouvel effet a remis « loading ».
  const renderGenRef = useRef(0)
  const pageRef = useRef(1)
  const zoomRef = useRef(null)
  const effectiveZoomRef = useRef(100) // dernier % effectif rendu (base des steps zoom)
  // authFetch change d'identité à chaque refresh de token : lue via ref pour
  // que le re-téléchargement ne dépende PAS des refresh (dépendance limitée
  // à doc.id + demande explicite de réessai).
  const authFetchRef = useRef(authFetch)
  authFetchRef.current = authFetch
  // Task 5 — couche de surlignage : refs lues par les callbacks stables
  // (renderPage / buildOverlay / scan) pour ne dépendre d'aucun état React.
  const overlayRef = useRef(null) // conteneur des divs .ged-hl (au-dessus du canvas)
  const viewportRef = useRef(null) // { viewport, pageNumber } du dernier rendu
  const overlayPageRef = useRef(null) // page pour laquelle l'overlay est construit
  const itemsCacheRef = useRef(new Map()) // page → items getTextContent (par document)
  const scanGenRef = useRef(0) // génération du scan (annulation démontage/doc/query)
  const pendingScrollRef = useRef(null) // { page, rectIndex } à rejoindre après le prochain rendu
  const occurrencesRef = useRef(occurrences)
  occurrencesRef.current = occurrences
  const currentRef = useRef(current)
  currentRef.current = current
  const queryRef = useRef(query)
  queryRef.current = query
  const numPagesRef = useRef(numPages)
  numPagesRef.current = numPages

  const title = doc?.titre || doc?.filename || 'Document'
  // v3 Task 5 : type de document DÉRIVÉ du filename (miroir de la gate
  // isViewableDocument) — disponible dès le montage, y compris pendant le
  // chargement (imageUrl n'est posé qu'au passage en ready) : sert au
  // libellé « Chargement de l'image… », à l'icône d'en-tête et au masquage
  // de la nav de page. La BRANCHE DE RENDU img/canvas, elle, reste basée
  // sur le contenu réellement chargé (isImage = object URL posé, après que
  // le Content-Type a tranché).
  const isImageDoc = isImageDocument(doc)
  const isImage = Boolean(imageUrl)

  const goToPage = (next) => {
    const bounded = Math.min(numPagesRef.current, Math.max(1, next))
    pageRef.current = bounded
    setPage(bounded)
  }

  // Task 5 — navigation vers une occurrence : change de page si besoin puis
  // rejoint le rect (scrollIntoView { block: 'center' }, SANS smooth —
  // aucun comportement animé). Si l'overlay de la page cible est déjà
  // construit et complet, scroll immédiat ; sinon le scroll est différé au
  // prochain buildOverlay via pendingScrollRef (page rendue avant le scan,
  // rendu en vol, etc.).
  const goToOccurrence = (index) => {
    const occ = occurrencesRef.current[index]
    if (!occ) return
    currentRef.current = index
    setCurrent(index)
    const overlay = overlayRef.current
    if (
      occ.page === pageRef.current &&
      overlayPageRef.current === occ.page &&
      overlay &&
      overlay.children.length > occ.rectIndex
    ) {
      pendingScrollRef.current = null
      applyCurrentHighlight(overlay, occ.rectIndex)
      overlay.children[occ.rectIndex].scrollIntoView({ block: 'center' })
      return
    }
    pendingScrollRef.current = { page: occ.page, rectIndex: occ.rectIndex }
    if (occ.page !== pageRef.current) goToPage(occ.page)
  }

  const applyZoom = (next) => {
    const bounded = Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, next))
    zoomRef.current = bounded
    setZoom(bounded)
  }

  // Task 5 — construction de la couche de surlignage : divs .ged-hl
  // absolues en px viewport DÉRIVÉES du rendu courant (viewport passé en
  // argument, items du cache) — reconstruites à chaque render de page /
  // zoom / resize, jamais stockées dans un état React. `.ged-hl--current`
  // est posée à la création pour l'occurrence courante de cette page ;
  // le scroll en attente (navigation ‹ › ou saut initial) est consommé
  // ici, une fois les rects posés. Stable : ne lit que des refs.
  const buildOverlay = useCallback((viewport, pageNumber) => {
    const overlay = overlayRef.current
    if (!overlay || !viewport) return
    overlay.replaceChildren()
    overlayPageRef.current = pageNumber
    const currentQuery = queryRef.current
    const normalizedQuery = currentQuery ? normalizeForMatch(currentQuery) : null
    const items = normalizedQuery ? itemsCacheRef.current.get(pageNumber) : null
    const currentOcc =
      currentRef.current >= 0 ? occurrencesRef.current[currentRef.current] : null
    if (items) {
      let rectIndex = 0
      for (const item of items) {
        for (const start of findItemMatches(item, normalizedQuery)) {
          const rect = itemMatchRect(item, start, normalizedQuery.length, viewport)
          const el = document.createElement('div')
          el.className =
            currentOcc &&
            currentOcc.page === pageNumber &&
            currentOcc.rectIndex === rectIndex
              ? 'ged-hl ged-hl--current'
              : 'ged-hl'
          el.style.left = `${rect.left}px`
          el.style.top = `${rect.top}px`
          el.style.width = `${rect.width}px`
          el.style.height = `${rect.height}px`
          overlay.appendChild(el)
          rectIndex += 1
        }
      }
    }
    const pending = pendingScrollRef.current
    if (
      pending &&
      pending.page === pageNumber &&
      overlay.children.length > pending.rectIndex
    ) {
      pendingScrollRef.current = null
      overlay.children[pending.rectIndex].scrollIntoView({ block: 'center' })
    }
  }, [])

  // Rendu de la page courante — stable (lit les refs) pour ne dépendre
  // d'aucun état et être rappelable par le ResizeObserver sans re-render
  // React supplémentaire.
  const renderPage = useCallback(async () => {
    const gen = ++renderGenRef.current
    const pdf = pdfRef.current
    const canvas = canvasRef.current
    if (!pdf || !canvas) return
    try {
      renderTaskRef.current?.cancel()
      const pdfPage = await pdf.getPage(pageRef.current)
      if (gen !== renderGenRef.current || canvasRef.current !== canvas) return
      const baseViewport = pdfPage.getViewport({ scale: 1 })
      let scale = zoomRef.current == null ? null : zoomRef.current / 100
      if (scale == null) {
        // fit-width : la page remplit la largeur utile du conteneur
        const available = Math.max(
          (containerRef.current?.clientWidth ?? 0) - PAGE_PADDING * 2,
          240,
        )
        scale = available / baseViewport.width
      }
      effectiveZoomRef.current = Math.round(scale * 100)
      const viewport = pdfPage.getViewport({ scale })
      const dpr = window.devicePixelRatio || 1
      canvas.width = Math.floor(viewport.width * dpr)
      canvas.height = Math.floor(viewport.height * dpr)
      canvas.style.width = `${Math.floor(viewport.width)}px`
      canvas.style.height = `${Math.floor(viewport.height)}px`
      const renderContext = {
        canvasContext: canvas.getContext('2d'),
        viewport,
      }
      if (dpr !== 1) renderContext.transform = [dpr, 0, 0, dpr, 0, 0]
      const task = pdfPage.render(renderContext)
      renderTaskRef.current = task
      await task.promise
      if (gen !== renderGenRef.current || canvasRef.current !== canvas) return
      // Task 5 : rects d'occurrences dérivés du rendu qui vient d'aboutir
      // (mêmes garde génération / identité canvas que le paint).
      viewportRef.current = { viewport, pageNumber: pageRef.current }
      buildOverlay(viewport, pageRef.current)
    } catch (error) {
      // Une invocation plus récente existe (re-render, changement de doc) :
      // c'est elle qui fait autorité sur l'état.
      if (gen !== renderGenRef.current) return
      // Annulation volontaire (changement page/zoom/resize, démontage) :
      // pas une erreur.
      if (error?.name !== 'RenderingCancelledException') {
        setStatus('error')
        setErrorMsg(error?.message || 'Rendu du PDF impossible')
      }
    }
  }, [buildOverlay])
  const renderPageRef = useRef(renderPage)
  renderPageRef.current = renderPage

  // Re-render sur resize du conteneur — uniquement quand la largeur change
  // (l'apparition d'une scrollbar verticale modifie clientWidth : le garde
  // évite toute boucle, le canvas rendu ne modifie jamais la largeur utile).
  useEffect(() => {
    if (status !== 'ready') return undefined
    const container = containerRef.current
    if (!container || typeof ResizeObserver === 'undefined') return undefined
    let lastWidth = container.clientWidth
    const observer = new ResizeObserver(() => {
      const width = container.clientWidth
      if (width === lastWidth) return
      lastWidth = width
      renderPageRef.current?.()
    })
    observer.observe(container)
    return () => observer.disconnect()
  }, [status])

  // Chargement du PDF OU de l'image (v3) : flux /download existant (Bearer
  // via authFetch) → garde Content-Type → branche image (blob → object URL)
  // ou branche PDF (arrayBuffer → getDocument({ data })). Le Réessayer
  // incrémente reloadNonce (remount du fetch). AbortController annulé au
  // démontage et au changement de document ; l'object URL image est révoqué
  // au même cleanup.
  useEffect(() => {
    if (!doc?.id) return undefined
    const controller = new AbortController()
    let cancelled = false
    let loadingTask = null
    let objectUrl = null
    setStatus('loading')
    setErrorMsg(null)
    setImageUrl(null)
    // Task 5 : le cache texte appartient au document précédent — vidé au
    // changement de doc (conservé entre deux changes de query, même doc).
    itemsCacheRef.current.clear()
    ;(async () => {
      try {
        const response = await authFetchRef.current(
          `/api/documents/${doc.id}/download`,
          { signal: controller.signal },
        )
        if (cancelled) return
        if (!response.ok) {
          setStatus('error')
          // 404 dédié : la ligne SQL existe mais le fichier est absent du
          // volume (stockage re-pointé / purgé — cas vu le 28/11/2026) ;
          // « Chargement impossible (erreur 404) » générique n'expliquait
          // rien. Le bouton Télécharger 404e pareil (même endpoint).
          setErrorMsg(
            response.status === 404
              ? 'Fichier introuvable sur le serveur — le document doit être re-déposé'
              : `Chargement impossible (erreur ${response.status})`,
          )
          return
        }
        // Review Focus 3 : le filename ne suffit pas, le Content-Type réel
        // tranche (« application/pdf » ou « image/* » attendus du backend).
        const contentType = response.headers.get('content-type') || ''
        if (contentType.startsWith('image/')) {
          // v3 Task 5 — branche image : blob → object URL rendu en <img>
          // (fit-width, zoom en transform: scale). La couche de surlignage
          // n'existe pas ici (PDF uniquement) : aucun getTextContent.
          const blob = await response.blob()
          if (cancelled) return
          objectUrl = URL.createObjectURL(blob)
          pageRef.current = 1
          setPage(1)
          zoomRef.current = null
          setZoom(null)
          // Base du premier pas de zoom : « Ajusté » = 100 % pour une image
          // (sinon le ref garderait l'échelle fit-width du PDF précédent).
          effectiveZoomRef.current = 100
          setImageUrl(objectUrl)
          setStatus('ready')
          return
        }
        if (!contentType.startsWith('application/pdf')) {
          setStatus('error')
          setErrorMsg('Aperçu indisponible pour ce format')
          return
        }
        const data = await response.arrayBuffer()
        if (cancelled) return
        loadingTask = pdfjsLib.getDocument({ data })
        const pdf = await loadingTask.promise
        if (cancelled) {
          loadingTask.destroy()
          return
        }
        pdfRef.current = pdf
        pageRef.current = 1
        setPage(1)
        zoomRef.current = null
        setZoom(null)
        setNumPages(pdf.numPages)
        setStatus('ready')
      } catch (error) {
        if (cancelled || controller.signal.aborted) return
        setStatus('error')
        setErrorMsg(error?.message || 'Chargement du PDF impossible')
      }
    })()
    return () => {
      cancelled = true
      // Task 5 (durcissement) : toute invocation de rendu en vol (changement
      // page/zoom, ResizeObserver) devient obsolète au changement de doc —
      // sans ce bump, son catch verrait gen === renderGenRef.current et
      // écraserait l'état du NOUVEAU document avec une erreur fantôme.
      renderGenRef.current += 1
      controller.abort()
      renderTaskRef.current?.cancel()
      renderTaskRef.current = null
      if (pdfRef.current) {
        pdfRef.current.destroy()
        pdfRef.current = null
      }
      if (loadingTask) loadingTask.destroy()
      // v3 : l'object URL de la branche image est révoqué au changement de
      // doc / Réessayer / démontage (miroir du controller.abort) — une
      // nouvelle image recrée un URL frais.
      if (objectUrl) URL.revokeObjectURL(objectUrl)
      setImageUrl(null)
      setNumPages(0)
    }
  }, [doc?.id, reloadNonce]) // eslint-disable-line react-hooks/exhaustive-deps

  // Re-render de la page UNIQUEMENT sur changement page / zoom / ready
  // (le resize passe par le ResizeObserver ci-dessus).
  useEffect(() => {
    if (status !== 'ready') return undefined
    let cancelled = false
    renderPageRef.current?.()
    return () => {
      cancelled = true
      renderTaskRef.current?.cancel()
    }
  }, [status, page, zoom])

  // Task 5 — scan texte progressif : démarre APRÈS le premier rendu de page
  // (status ready, aucun getTextContent bloquant le rendu), page par page,
  // cap 200 pages, cache Map page→items (réutilisé par l'overlay et entre
  // deux changes de query sur le même document). Alimente `occurrences`
  // par lots sans bloquer le rendu. query absent/null → aucun scan, aucun
  // getTextContent (couche entièrement ignorée). Annulation par génération
  // (scanGenRef), cohérente avec renderGenRef : démontage, changement de doc
  // (status → loading) ou de query invalident toute continuation — aucune
  // écriture d'état après invalidation. PDF image (~0 item) → 0 occurrence,
  // pas d'exception (catch par page), pas de boucle (Review Focus 5).
  useEffect(() => {
    if (status !== 'ready' || !query) return undefined
    const gen = ++scanGenRef.current
    setOccurrences([])
    setCurrent(-1)
    currentRef.current = -1
    pendingScrollRef.current = null
    setScanCapped(false)
    // Recalage immédiat de la page affichée (query changée, items déjà en
    // cache) : l'overlay perd ses anciens rects sans attendre un re-render.
    const rendered = viewportRef.current
    if (rendered && rendered.pageNumber === pageRef.current) {
      buildOverlay(rendered.viewport, pageRef.current)
    }
    const normalizedQuery = normalizeForMatch(query)
    const runScan = async () => {
      const pdf = pdfRef.current
      if (!pdf) return
      const capped = pdf.numPages > SCAN_PAGE_CAP
      setScanCapped(capped)
      const maxPage = Math.min(pdf.numPages, SCAN_PAGE_CAP)
      for (let p = 1; p <= maxPage; p += 1) {
        let items = itemsCacheRef.current.get(p)
        if (!items) {
          try {
            const pdfPage = await pdf.getPage(p)
            if (gen !== scanGenRef.current) return
            const content = await pdfPage.getTextContent()
            if (gen !== scanGenRef.current) return
            items = content.items
            itemsCacheRef.current.set(p, items)
            // La page AFFICHÉE vient d'acquérir ses items : reconstruire
            // l'overlay si son rendu était arrivé avant le scan.
            const displayed = viewportRef.current
            if (
              p === pageRef.current &&
              displayed &&
              displayed.pageNumber === p
            ) {
              buildOverlay(displayed.viewport, p)
            }
          } catch {
            // Génération obsolète (doc détruit, démontage) → stop ; sinon
            // page illisible → ignorée, le scan continue aux suivantes.
            if (gen !== scanGenRef.current) return
            items = []
          }
        }
        // rectIndex = index du rect sur CETTE page (ordre des items puis
        // des matches — le même que celui de buildOverlay).
        const pageOccurrences = []
        let rectIndex = 0
        for (const item of items) {
          for (const start of findItemMatches(item, normalizedQuery)) {
            pageOccurrences.push({ page: p, rectIndex })
            rectIndex += 1
          }
        }
        if (pageOccurrences.length > 0) {
          setOccurrences((prev) => [...prev, ...pageOccurrences])
        }
      }
    }
    runScan()
    return () => {
      scanGenRef.current += 1
    }
  }, [status, query, buildOverlay])

  // Task 5 — ouverture (ou nouveau scan) : saut direct à la première
  // occurrence (changement de page + scrollIntoView via goToOccurrence).
  useEffect(() => {
    if (currentRef.current >= 0 || occurrences.length === 0) return
    goToOccurrence(0)
  }, [occurrences]) // eslint-disable-line react-hooks/exhaustive-deps

  // Échap = fermer (spec §5.3).
  useEffect(() => {
    const onKeyDown = (event) => {
      if (event.key === 'Escape') onClose?.()
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [onClose])

  if (!doc) return null

  const stepZoom = (direction) => {
    applyZoom((zoomRef.current ?? effectiveZoomRef.current) + direction * ZOOM_STEP)
  }
  const resetZoom = () => {
    zoomRef.current = null
    setZoom(null)
  }

  return (
    <section className="ged-viewer" aria-label={`Aperçu : ${title}`}>
      <div className="ged-viewer-toolbar">
        <span
          style={{
            display: 'inline-flex',
            alignItems: 'center',
            gap: 'var(--hub-space-2)',
            flex: '1 1 160px',
            minWidth: 0,
            color: 'var(--hub-color-text)',
          }}
        >
          {isImageDoc ? (
            <Image size={16} aria-hidden="true" style={{ flexShrink: 0, color: 'var(--hub-color-primary)' }} />
          ) : (
            <FileText size={16} aria-hidden="true" style={{ flexShrink: 0, color: 'var(--hub-color-primary)' }} />
          )}
          <span title={title} style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
            {title}
          </span>
        </span>
        {!isImageDoc && (
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-1)' }}>
            <button
              type="button"
              className="hub-button hub-button-secondary hub-button--sm"
              aria-label="Page précédente"
              onClick={() => goToPage(page - 1)}
              disabled={page <= 1}
            >
              <ChevronLeft size={14} />
            </button>
            <span
              style={{
                color: 'var(--hub-color-muted)',
                fontSize: 'var(--hub-font-size-sm)',
                fontVariantNumeric: 'tabular-nums',
                whiteSpace: 'nowrap',
              }}
            >
              {page} / {numPages}
            </span>
            <button
              type="button"
              className="hub-button hub-button-secondary hub-button--sm"
              aria-label="Page suivante"
              onClick={() => goToPage(page + 1)}
              disabled={page >= numPages}
            >
              <ChevronRight size={14} />
            </button>
          </span>
        )}
        {query && status === 'ready' && (occurrences.length > 0 || scanCapped) && (
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-1)' }}>
            <button
              type="button"
              className="hub-button hub-button-secondary hub-button--sm"
              aria-label="Occurrence précédente"
              onClick={() => goToOccurrence(current - 1)}
              disabled={current <= 0}
            >
              <ChevronLeft size={14} />
            </button>
            <span
              title={`Occurrences de « ${query} »`}
              style={{
                color: 'var(--hub-color-muted)',
                fontSize: 'var(--hub-font-size-sm)',
                fontVariantNumeric: 'tabular-nums',
                whiteSpace: 'nowrap',
              }}
            >
              {occurrences.length === 0
                ? '0 / 200+'
                : `${current + 1} / ${scanCapped ? '200+' : occurrences.length}`}
            </span>
            <button
              type="button"
              className="hub-button hub-button-secondary hub-button--sm"
              aria-label="Occurrence suivante"
              onClick={() => goToOccurrence(current + 1)}
              disabled={current < 0 || current >= occurrences.length - 1}
            >
              <ChevronRight size={14} />
            </button>
          </span>
        )}
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-1)' }}>
          <button
            type="button"
            className="hub-button hub-button-secondary hub-button--sm"
            aria-label="Zoom arrière"
            onClick={() => stepZoom(-1)}
          >
            <ZoomOut size={14} />
          </button>
          <span
            style={{
              color: 'var(--hub-color-muted)',
              fontSize: 'var(--hub-font-size-sm)',
              fontVariantNumeric: 'tabular-nums',
              whiteSpace: 'nowrap',
              minWidth: '3.5em',
              textAlign: 'center',
            }}
          >
            {zoom == null ? 'Ajusté' : `${zoom} %`}
          </span>
          <button
            type="button"
            className="hub-button hub-button-secondary hub-button--sm"
            aria-label="Zoom avant"
            onClick={() => stepZoom(1)}
          >
            <ZoomIn size={14} />
          </button>
          <button
            type="button"
            className="hub-button hub-button-secondary hub-button--sm"
            aria-label="Ajuster à la largeur (réinitialiser le zoom)"
            title="Ajuster à la largeur"
            onClick={resetZoom}
          >
            <Maximize2 size={14} />
          </button>
        </span>
        {onDownload && (
          <button
            type="button"
            className="hub-button hub-button-secondary hub-button--sm"
            aria-label={`Télécharger ${title}`}
            title="Télécharger"
            onClick={() => onDownload(doc)}
          >
            <Download size={14} />
          </button>
        )}
        <button
          type="button"
          className="hub-button hub-button-secondary hub-button--sm"
          aria-label="Fermer l'aperçu"
          title="Fermer"
          onClick={() => onClose?.()}
        >
          <X size={14} />
        </button>
      </div>

      {status === 'loading' && (
        <p style={{ color: 'var(--hub-color-muted)', margin: 'var(--hub-space-3)' }}>
          {isImageDoc ? 'Chargement de l’image…' : 'Chargement du PDF…'}
        </p>
      )}
      {status === 'error' && (
        <div
          className="hub-alert hub-alert-danger"
          role="alert"
          style={{ margin: 'var(--hub-space-3)' }}
        >
          <div>
            <p style={{ margin: 0 }}>{errorMsg}</p>
            <button
              type="button"
              className="hub-button hub-button-secondary hub-button--sm"
              onClick={() => setReloadNonce((nonce) => nonce + 1)}
              style={{ marginTop: 'var(--hub-space-2)' }}
            >
              Réessayer
            </button>
          </div>
        </div>
      )}
      {status === 'ready' && (
        <div className="ged-viewer-page" ref={containerRef}>
          {isImage ? (
            /* v3 Task 5 — image : fit dans la largeur du conteneur, zoom
               appliqué en transform: scale (réutilise zoom/stepZoom/
               resetZoom, aucune animation) — le layout ne bouge pas,
               choix perf/stabilité ; pas de couche de surlignage ici. */
            <img
              src={imageUrl}
              alt={title}
              style={{
                display: 'block',
                maxWidth: '100%',
                margin: '0 auto',
                transform: `scale(${(zoom ?? 100) / 100})`,
                transformOrigin: 'center center',
              }}
            />
          ) : (
            /* Wrapper positionné exactement sur le canvas ; Task 5 : la
               couche d'overlay (divs .ged-hl absolues, px viewport) y est
               construite par buildOverlay après chaque rendu — dérivée du
               rendu, jamais d'un état React. pointer-events: none : la
               couche ne capte rien (sélection/clics du PDF préservés). */
            <div style={{ position: 'relative', width: 'fit-content', margin: '0 auto' }}>
              <canvas ref={canvasRef} aria-label={`Page ${page} sur ${numPages}`} />
              <div
                ref={overlayRef}
                aria-hidden="true"
                style={{ position: 'absolute', inset: 0, overflow: 'hidden', pointerEvents: 'none' }}
              />
            </div>
          )}
        </div>
      )}
      {/* Task 5 (design 2026-11-30) : panneau métadonnées sous la
          prévisualisation — lecture seule, badges IA par champ. HORS du
          bloc `ready` : visible même pendant le chargement de la page. */}
      <DocumentMetaPanel docId={doc?.id} types={types} metaFailedIds={metaFailedIds} onEditMetadata={onEditMetadata} />
    </section>
  )
}
