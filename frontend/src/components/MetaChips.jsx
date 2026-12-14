import { useLayoutEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'

// Mini-fiche de métadonnées sur la ligne document (design 2026-12-14-
// type-meta-mini-fiche, option C validée Visual Companion) : PLUS de pills
// à bord rond — le premier champ utile est présenté en mini-fiche (libellé
// en capitales au-dessus, VALEUR en dessous, ce que les anciennes étiquettes
// ne montraient pas), puis « +N » carré bordé. « +N » reste un SPAN (pas un
// bouton) : le clic traverse le garde `closest('button, …')` de la ligne et
// ouvre le viewer, où DocumentMetaPanel liste tous les champs.
//
// La valeur complète reste disponible au survol ET au focus clavier via le
// tooltip portal (valeur tronquée par ellipsis, focus clavier). Le tooltip
// est porté au body via createPortal + position fixed calculée : un tooltip
// CSS absolu serait CLIPPÉ par le wrapper `overflow-x: auto` du tableau —
// et coupé aux bords en split view étroit (contrainte utilisateur forte,
// cf. spec 2026-11-30).
//
// Ordre d'affichage : miroir exact de DocumentMetaPanel.jsx — clés du
// meta_schema du type d'abord (ordre du schéma), extras (clés hors schéma
// posées manuellement) ensuite. Apparition animée .ged-chip-in à
// l'installation du nœud DOM (opacity + transform uniquement) : une clé qui
// apparaît après un tour de polling s'anime, les re-rendus suivants non
// (React conserve le nœud).
//
// Document SANS métadonnées exploitable : « — » muted (miroir de la colonne
// Échéance vide), jamais une fiche vide.
const MAX_VISIBLE = 1

const isObjectMap = (value) =>
  value !== null && typeof value === 'object' && !Array.isArray(value)

function orderedEntries(doc, types) {
  const metadata = isObjectMap(doc.metadata) ? doc.metadata : {}
  const type = types.find((item) => item.id === doc.type_id)
  const schema = Array.isArray(type?.meta_schema)
    ? type.meta_schema.filter((field) => field?.key)
    : []
  const labels = new Map(schema.map((field) => [field.key, field.label ?? field.key]))
  const orderedKeys = [
    ...schema.map((field) => field.key).filter((key) => key in metadata),
    ...Object.keys(metadata).filter((key) => !labels.has(key)),
  ]
  return { metadata, labels, orderedKeys }
}

function MetaField({ label, value }) {
  const [open, setOpen] = useState(false)
  const anchorRef = useRef(null)
  const tipRef = useRef(null)
  const [pos, setPos] = useState(null)

  // Position calculée APRÈS montage du tooltip (mesure réelle), puis clamp
  // viewport horizontal + bascule au-dessus si débordement bas.
  useLayoutEffect(() => {
    if (!open) {
      setPos(null)
      return
    }
    const anchor = anchorRef.current
    const tip = tipRef.current
    if (!anchor || !tip) return
    const anchorRect = anchor.getBoundingClientRect()
    const tipRect = tip.getBoundingClientRect()
    const left = Math.min(
      Math.max(8, anchorRect.left + anchorRect.width / 2 - tipRect.width / 2),
      Math.max(8, window.innerWidth - tipRect.width - 8),
    )
    let top = anchorRect.bottom + 6
    if (top + tipRect.height + 8 > window.innerHeight) {
      top = Math.max(8, anchorRect.top - tipRect.height - 6)
    }
    setPos({ left, top })
  }, [open])

  return (
    <>
      <span
        ref={anchorRef}
        className="ged-meta-field ged-chip-in"
        tabIndex={0}
        aria-label={`${label} : ${value}`}
        onMouseEnter={() => setOpen(true)}
        onMouseLeave={() => setOpen(false)}
        onFocus={() => setOpen(true)}
        onBlur={() => setOpen(false)}
        onKeyDown={(event) => {
          if (event.key === 'Escape') setOpen(false)
        }}
      >
        <span className="ged-meta-field-key">{label}</span>
        <span className="ged-meta-field-value">{value}</span>
      </span>
      {open &&
        createPortal(
          <div
            ref={tipRef}
            className="ged-meta-tip"
            role="tooltip"
            style={pos ? { left: pos.left, top: pos.top } : { visibility: 'hidden' }}
          >
            {label} : {value}
          </div>,
          document.body,
        )}
    </>
  )
}

// `leading` (design 2026-12-01-ia-live-badge) : nœud rendu en TÊTE des
// métadonnées — le badge d'étape « Métadonnées en cours… » pendant la phase
// `meta` : il prend la place de la fiche à venir SANS masquer celles déjà
// posées (relance des métadonnées IA sur un document enrichi).
export default function MetaChips({ doc, types = [], maxVisible = MAX_VISIBLE, leading = null }) {
  const { metadata, labels, orderedKeys } = orderedEntries(doc, types)
  // Valeurs null/' ' = information absente (contrat job IA « mets null,
  // n'invente rien ») : pas de fiche vide.
  const entries = orderedKeys
    .map((key) => ({ key, label: labels.get(key) ?? key, value: metadata[key] }))
    .filter((entry) => entry.value !== null && entry.value !== undefined && entry.value !== '')
  // Champ affiché en liste (design 2026-12-14-preview-key) : si le type
  // porte un preview_key PRÉSENT DANS SON SCHÉMA, la mini-fiche affiche CE
  // champ — même sans valeur (« — » : pas de substitution silencieuse) ;
  // clé hors schéma (champ retiré sans re-Enregistrer) → retombée Auto.
  const previewKey = types.find((type) => type.id === doc.type_id)?.preview_key
  const previewEntry =
    previewKey && labels.has(previewKey)
      ? {
          key: previewKey,
          label: labels.get(previewKey) ?? previewKey,
          // '' = champ vide côté édition (DocumentEditDialog garde la string
          // vide) → « — » promis ; null/undefined idem. PAS de `||` : la
          // valeur numérique 0 (kind=number) resterait 0.
          value:
            metadata[previewKey] === null ||
            metadata[previewKey] === undefined ||
            metadata[previewKey] === ''
              ? '—'
              : metadata[previewKey],
        }
      : null
  const ordered = previewEntry
    ? [previewEntry, ...entries.filter((entry) => entry.key !== previewKey)]
    : entries
  if (ordered.length === 0 && !leading) return <span className="ged-meta-empty">—</span>

  const visible = ordered.slice(0, maxVisible)
  const hiddenCount = ordered.length - visible.length

  return (
    <div className="ged-meta-fields">
      {leading}
      {visible.map((entry) => (
        <MetaField
          key={entry.key}
          label={entry.label}
          value={String(entry.value)}
        />
      ))}
      {hiddenCount > 0 && (
        <span
          className="ged-meta-more"
          title={`${hiddenCount} autre${hiddenCount > 1 ? 's' : ''} champ${hiddenCount > 1 ? 's' : ''} — cliquez pour tout voir`}
        >
          +{hiddenCount}
        </span>
      )}
    </div>
  )
}
