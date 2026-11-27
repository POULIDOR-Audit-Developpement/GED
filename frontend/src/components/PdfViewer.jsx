import { useCallback, useEffect, useRef, useState } from 'react'
import {
  ChevronLeft,
  ChevronRight,
  Download,
  FileText,
  Maximize2,
  X,
  ZoomIn,
  ZoomOut,
} from 'lucide-react'
import { useAuth } from '@poulidor/hub-socle'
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
// Task 5 (surlignage) : la prop `query` est acceptée mais encore
// inutilisée dans cette tâche — la couche texte (getTextContent, overlays
// .ged-hl / .ged-hl--current) s'y branchera sans changer les interfaces.
export default function PdfViewer({ doc, query, onClose, onDownload }) {
  const { authFetch } = useAuth()
  const [status, setStatus] = useState('loading') // 'loading' | 'error' | 'ready'
  const [errorMsg, setErrorMsg] = useState(null)
  const [numPages, setNumPages] = useState(0)
  const [page, setPage] = useState(1)
  const [zoom, setZoom] = useState(null) // null = fit-width
  const [reloadNonce, setReloadNonce] = useState(0)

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

  const title = doc?.titre || doc?.filename || 'Document'

  const goToPage = (next) => {
    const bounded = Math.min(numPages, Math.max(1, next))
    pageRef.current = bounded
    setPage(bounded)
  }

  const applyZoom = (next) => {
    const bounded = Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, next))
    zoomRef.current = bounded
    setZoom(bounded)
  }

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
  }, [])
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

  // Chargement du PDF : flux /download existant (Bearer via authFetch) →
  // garde Content-Type → arrayBuffer → getDocument({ data }). Le Réessayer
  // incrémente reloadNonce (remount du fetch). AbortController annulé au
  // démontage et au changement de document.
  useEffect(() => {
    if (!doc?.id) return undefined
    const controller = new AbortController()
    let cancelled = false
    let loadingTask = null
    setStatus('loading')
    setErrorMsg(null)
    ;(async () => {
      try {
        const response = await authFetchRef.current(
          `/api/documents/${doc.id}/download`,
          { signal: controller.signal },
        )
        if (cancelled) return
        if (!response.ok) {
          setStatus('error')
          setErrorMsg(`Chargement impossible (erreur ${response.status})`)
          return
        }
        // Review Focus 3 : le filename ne suffit pas, le Content-Type réel
        // tranche (« application/pdf » attendu du backend).
        const contentType = response.headers.get('content-type') || ''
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
      controller.abort()
      renderTaskRef.current?.cancel()
      renderTaskRef.current = null
      if (pdfRef.current) {
        pdfRef.current.destroy()
        pdfRef.current = null
      }
      if (loadingTask) loadingTask.destroy()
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
    <section className="ged-viewer" aria-label={`Aperçu PDF : ${title}`}>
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
          <FileText size={16} aria-hidden="true" style={{ flexShrink: 0, color: 'var(--hub-color-primary)' }} />
          <span title={title} style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
            {title}
          </span>
        </span>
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
          Chargement du PDF…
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
          {/* Wrapper positionné exactement sur le canvas : Task 5 accroche
              ici les overlays .ged-hl en coordonnées viewport (origine =
              coin haut-gauche du canvas). */}
          <div style={{ position: 'relative', width: 'fit-content', margin: '0 auto' }}>
            <canvas ref={canvasRef} aria-label={`Page ${page} sur ${numPages}`} />
          </div>
        </div>
      )}
    </section>
  )
}
