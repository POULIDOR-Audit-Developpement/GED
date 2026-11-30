import { useLayoutEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { Sparkles } from 'lucide-react'

// Étiquettes de métadonnées sur la ligne document (design 2026-11-30-
// ia-en-direct, choix Visual Companion : style bleu « IA », ≤ 3 étiquettes
// puis « +N ») : nom du champ visible, VALEUR en infobulle au survol ET au
// focus. L'infobulle est portée au body via createPortal + position fixed
// calculée : un tooltip CSS absolu serait CLIPPÉ par le wrapper
// `overflow-x: auto` du tableau — et coupé aux bords en split view étroit
// (contrainte utilisateur forte, cf. spec). « +N » est un SPAN (pas un
// bouton) : le clic traverse le garde `closest('button, …')` de la ligne et
// ouvre le viewer, où DocumentMetaPanel liste tous les champs.
//
// Ordre d'affichage : miroir exact de DocumentMetaPanel.jsx — clés du
// meta_schema du type d'abord (ordre du schéma), extras (clés hors schéma
// posées manuellement) ensuite. Étincelle sur les clés ∈ aiMetaKeys
// (écrites par le job IA — même code couleur que le badge ✦ IA du panneau).
// Apparition animée .ged-chip-in à l'installation du nœud DOM (opacity +
// transform uniquement) : une clé qui apparaît après un tour de polling
// s'anime, les re-rendus suivants non (React conserve le nœud).
const MAX_VISIBLE = 3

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

function Chip({ label, value, isAi }) {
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
        className="ged-meta-chip ged-chip-in"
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
        {isAi && <Sparkles size={10} className="hub-icon" aria-hidden="true" />}
        <span className="ged-meta-chip-label">{label}</span>
      </span>
      {open &&
        createPortal(
          <div
            ref={tipRef}
            className="ged-meta-chip-tip"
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

export default function MetaChips({ doc, types = [] }) {
  const { metadata, labels, orderedKeys } = orderedEntries(doc, types)
  // Valeurs null/' ' = information absente (contrat job IA « mets null,
  // n'invente rien ») : pas d'étiquette vide.
  const entries = orderedKeys
    .map((key) => ({ key, label: labels.get(key) ?? key, value: metadata[key] }))
    .filter((entry) => entry.value !== null && entry.value !== undefined && entry.value !== '')
  if (entries.length === 0) return null

  const aiKeys = new Set(
    (Array.isArray(doc.aiMetaKeys) ? doc.aiMetaKeys : []).filter((k) => typeof k === 'string'),
  )
  const visible = entries.slice(0, MAX_VISIBLE)
  const hiddenCount = entries.length - visible.length

  return (
    <div className="ged-meta-chips">
      {visible.map((entry) => (
        <Chip
          key={entry.key}
          label={entry.label}
          value={String(entry.value)}
          isAi={aiKeys.has(entry.key)}
        />
      ))}
      {hiddenCount > 0 && (
        <span
          className="ged-meta-chip ged-meta-chip--more"
          title={`${hiddenCount} autre${hiddenCount > 1 ? 's' : ''} champ${hiddenCount > 1 ? 's' : ''} — cliquez pour tout voir`}
        >
          +{hiddenCount}
        </span>
      )}
    </div>
  )
}
