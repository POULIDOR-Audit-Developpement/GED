# Type & Métadonnées — mini-fiche (option C) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Remplacer les pills rondes des colonnes TYPE et MÉTADONNÉES de la liste documents par une étiquette type carrée + une mini-fiche clé/valeur (1 champ visible + « +N »).

**Architecture:** UI front uniquement — 2 composants React (`DocumentsTable.jsx`, `MetaChips.jsx`) et leur CSS (`frontend/src/styles/index.css`), tokens `--hub-*` exclusivement (dark mode automatique). Le tooltip portal existant (clippé sinon par `overflow-x: auto`) et l'animation `.ged-chip-in` (opacity/transform) sont conservés.

**Tech Stack:** React + Lucide React (`Sparkles` déjà importé), CSS tokens HUBCSS.

**Spec:** `docs/superpowers/specs/2026-12-14-type-meta-affichage-design.md`

## Global Constraints

- Aucune couleur en dur : uniquement tokens `--hub-*` / `var(--radius-hub-sm)` etc. (header de `index.css`).
- Plus AUCUN `border-radius: var(--radius-hub-full)` sur ces éléments (retours 13/12 + 14/12).
- Conventions de nommage : préfixe `ged-`, BEM-ish `--variante`.
- Icônes = Lucide React + classe `hub-icon` ; jamais d'emoji.
- Pas de nouvelle animation (celles existantes : opacity/transform uniquement).
- `MetaChips` reste un composant par défaut exporté ; props `doc, types, maxVisible, leading` inchangées.
- Ordre des champs inchangé : clés du `meta_schema` puis extras ; valeurs null/'' filtrées.

## Review Focus

1. **Document sans métadonnées** (ex. Konica, ATTESTATION) → cellule « — » muted, jamais une fiche vide. Test (Task 2 step 4 : manuel dans le viewer + grep du return).
2. **Valeur longue** → ellipsis (160px ; 90px en split) + tooltip portal montre `label : value` complet au survol ET focus clavier (Escape ferme).
3. **Sans type** (ex. PXL_…) → étiquette neutre `--none` (surface-muted/muted), pas de bleu primaire.
4. **aiSuggested** → icône Sparkles visible avec tooltip natif ; une modification humaine du type fait tomber `aiSuggested` côté API (déjà le cas, ne pas casser).
5. **Split view étroit** (viewer, `compact`) → `maxVisible=1`, pas de débordement de colonne (table-layout fixed), ellipsis 90px.

---

### Task 1: Cellule TYPE — étiquette carrée + Sparkles

**Files:**
- Modify: `frontend/src/components/DocumentsTable.jsx` (cellule TYPE, bloc l. 505-523)
- Modify: `frontend/src/styles/index.css` (blocs `.ged-ia-dot` l. 572-578, media query `.ged-viewer-split .ged-type-line .hub-badge` l. 801-805)

**Interfaces:**
- Consumes: `Sparkles` déjà importé (l. 2 de DocumentsTable.jsx) ; tokens `--hub-color-primary-soft/-strong`, `--hub-color-surface-muted`, `--hub-color-muted`, `--radius-hub-sm`.
- Produces: classes `.ged-type-chip`, `.ged-type-chip--none`, `.ged-ia-spark` (rien d'autre ne les consomme).

- [ ] **Step 1: Remplacer le JSX de la cellule TYPE** (DocumentsTable.jsx, `.ged-type-line`)

Le badge `hub-badge hub-badge--pill` devient `ged-type-chip` (variante `--none` si libellé absent) ; le dot devient l'icône Sparkles dans un wrapper span porteur du `title` natif :

```jsx
<span className="ged-type-line">
  <span
    className={`ged-type-chip${doc.type_libelle ? '' : ' ged-type-chip--none'}`}
    title={doc.aiSuggested && doc.type_libelle
      ? 'Type proposé par l\'IA — modifiez le type pour valider'
      : undefined}
  >
    {doc.type_libelle || 'Sans type'}
  </span>
  {doc.aiSuggested && doc.type_libelle && (
    <span className="ged-ia-spark" title="Type proposé par l'IA — modifiez le type pour valider">
      <Sparkles size={12} className="hub-icon" aria-hidden="true" />
    </span>
  )}
</span>
```

- [ ] **Step 2: CSS — remplacer `.ged-ia-dot` par les nouveaux blocs** (index.css, même section « cellule type »)

`.ged-type-cell` et `.ged-type-line` restent inchangés. Supprimer `.ged-ia-dot` (l. 572-578), ajouter à sa place :

```css
.ged-type-chip {
  display: inline-flex;
  align-items: center;
  padding: 2px 8px;
  border-radius: var(--radius-hub-sm);
  background: var(--hub-color-primary-soft);
  color: var(--hub-color-primary-strong);
  font-size: var(--hub-font-size-xs);
  font-weight: var(--hub-font-weight-semibold);
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.ged-type-chip--none {
  background: var(--hub-color-surface-muted);
  color: var(--hub-color-muted);
}

.ged-ia-spark {
  display: inline-flex;
  flex: none;
  color: var(--hub-color-primary);
}
```

- [ ] **Step 3: Media query split view** — `.ged-viewer-split .ged-type-line .hub-badge { … }` (l. 801-805) devient `.ged-viewer-split .ged-type-chip { … }` (mêmes règles : `max-width: 100%; overflow: hidden; text-overflow: ellipsis`).

- [ ] **Step 4: Vérifier qu'aucune référence morte ne subsiste** — `grep -n "hub-badge--pill\|ged-ia-dot" frontend/src/` ne doit plus retourner la cellule TYPE (nb : `hub-badge` reste utilisé ailleurs : J-X, Bientôt purgeable — NE PAS supprimer globalement).

- [ ] **Step 5: Commit**

```bash
git add frontend/src/components/DocumentsTable.jsx frontend/src/styles/index.css
git commit -m "feat(front): cellule TYPE — étiquette carrée + icône IA Sparkles (design 2026-12-14)"
```

### Task 2: Mini-fiche métadonnées (MetaChips)

**Files:**
- Modify: `frontend/src/components/MetaChips.jsx` (complet, 142 lignes)
- Modify: `frontend/src/styles/index.css` (blocs `.ged-meta-chips/.ged-meta-chip/.ged-meta-chip-label/.ged-meta-chip--more` l. 594-634, `.ged-meta-chip-tip` l. 636-648, media queries l. 796-809)

**Interfaces:**
- Consumes: `createPortal`, `useLayoutEffect` (inchangés) ; garde de ligne de DocumentsTable (le « +N » reste un SPAN, pas un bouton).
- Produces: classes `.ged-meta-fields`, `.ged-meta-field`, `.ged-meta-field-key`, `.ged-meta-field-value`, `.ged-meta-more`, `.ged-meta-empty`, `.ged-meta-tip` ; `MAX_VISIBLE = 1`.

- [ ] **Step 1: Vérifier les usages de MetaChips** — `grep -rn "MetaChips" frontend/src/` : confirme que seul DocumentsTable.jsx l'importe (si un autre usage existe, ne rien changer à sa signature).

- [ ] **Step 2: Réécrire MetaChips.jsx** — mêmes helpers (`isObjectMap`, `orderedEntries`, commentaires d'en-tête mis à jour : design 2026-12-14-type-meta-mini-fiche, MAX_VISIBLE = 1) ; `Chip` devient `MetaField` (même mécanique tooltip : portal + position calculée clampée + Escape + focus), rendu mini-fiche ; le « +N » garde le span + title ; cellule vide → « — » :

```jsx
const MAX_VISIBLE = 1

function MetaField({ label, value }) {
  // état open/pos + useLayoutEffect : IDENTIQUES à l'ex-Chip (portal body,
  // position fixed calculée, clamp viewport, bascule au-dessus).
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
        onKeyDown={(event) => { if (event.key === 'Escape') setOpen(false) }}
      >
        <span className="ged-meta-field-key">{label}</span>
        <span className="ged-meta-field-value">{value}</span>
      </span>
      {open && createPortal(
        <div ref={tipRef} className="ged-meta-tip" role="tooltip"
             style={pos ? { left: pos.left, top: pos.top } : { visibility: 'hidden' }}>
          {label} : {value}
        </div>,
        document.body,
      )}
    </>
  )
}
```

Corps du composant : `entries.length === 0 && !leading` → `return <span className="ged-meta-empty">—</span>` ; conteneur `div.ged-meta-fields` ; visible `MetaField` (key/label/value) ; « +N » :

```jsx
{hiddenCount > 0 && (
  <span
    className="ged-meta-more"
    title={`${hiddenCount} autre${hiddenCount > 1 ? 's' : ''} champ${hiddenCount > 1 ? 's' : ''} — cliquez pour tout voir`}
  >
    +{hiddenCount}
  </span>
)}
```

- [ ] **Step 3: CSS** — remplacer les blocs `.ged-meta-chips`→`.ged-meta-fields`, `.ged-meta-chip`→`.ged-meta-field` (column flex), `.ged-meta-chip-label`→`.ged-meta-field-key` + `.ged-meta-field-value`, `.ged-meta-chip--more`→`.ged-meta-more`, `.ged-meta-chip-tip`→`.ged-meta-tip` (règles du tooltip inchangées) ; garder `.ged-chip-in` et `@keyframes ged-chip-in` tels quels (la classe reste portée par `.ged-meta-field`) ; ajouter `.ged-meta-empty { color: var(--hub-color-muted); }` :

```css
.ged-meta-fields {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--hub-space-2);
  min-width: 0;
}

.ged-meta-field {
  display: inline-flex;
  flex-direction: column;
  gap: 1px;
  min-width: 0;
  cursor: default;
  border-radius: var(--radius-hub-sm);
}

.ged-meta-field-key {
  font-size: 11px;
  font-weight: var(--hub-font-weight-semibold);
  text-transform: uppercase;
  letter-spacing: 0.05em;
  color: var(--hub-color-muted);
  max-width: 160px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.ged-meta-field-value {
  font-size: var(--hub-font-size-sm);
  font-weight: var(--hub-font-weight-semibold);
  color: var(--hub-color-text);
  max-width: 160px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.ged-meta-more {
  display: inline-flex;
  align-items: center;
  flex: none;
  padding: 1px 7px;
  border: 1px solid var(--hub-color-border);
  border-radius: var(--radius-hub-sm);
  color: var(--hub-color-muted);
  font-size: var(--hub-font-size-xs);
  font-weight: var(--hub-font-weight-semibold);
  cursor: default;
}

.ged-meta-empty { color: var(--hub-color-muted); }
```

- [ ] **Step 4: Media queries split view** (l. 796-809) — `.ged-viewer-split .ged-meta-chips { max-width: 100% }` → `.ged-meta-fields` ; `.ged-viewer-split .ged-meta-chip-label { max-width: 90px }` → `.ged-meta-field-key, .ged-meta-field-value { max-width: 90px }`.

- [ ] **Step 5: Vérifier qu'aucune référence morte ne subsiste** — `grep -rn "ged-meta-chip" frontend/src/` retourne zéro ligne ; `grep -n "MAX_VISIBLE\|maxVisible" frontend/src/components/MetaChips.jsx frontend/src/components/DocumentsTable.jsx` cohérent (compact → 1).

- [ ] **Step 6: Commit**

```bash
git add frontend/src/components/MetaChips.jsx frontend/src/styles/index.css
git commit -m "feat(front): métadonnées — mini-fiche clé/valeur + « +N » carré (design 2026-12-14)"
```

### Task 3: Vérification (verify-feature) + finalisation

**Files:** aucun (vérification) ; correctifs éventuels dans les mêmes fichiers.

**Interfaces:** consomme les Tasks 1-2.

- [ ] **Step 1: Cycle verify-feature (skill app)** — rebuild conteneur frontend depuis le worktree, boot logs propres, exercer la liste documents : types facture/sans type/IA, métadonnées avec et sans valeur, tooltip, clic « +N » → viewer. Correctifs éventuels commités au fil.

- [ ] **Step 2: Contrôles Review Focus 1-5** (liste ci-dessus) un par un, en split view ET hors viewer.

- [ ] **Step 3: Commit de clôture si correctifs** — sinon rien.
