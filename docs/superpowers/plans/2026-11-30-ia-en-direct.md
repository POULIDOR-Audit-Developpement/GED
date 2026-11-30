# IA en direct sur la liste des documents — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Visualiser en direct sur la liste des documents le travail IA du worker (type détecté + métadonnées extraites) : badge pulsant d'étape sur la ligne en cours, étiquettes de métadonnées compactes (nom du champ visible, valeur en infobulle au survol), rafraîchissement ciblé ~2 s pendant les dépôts de la session.

**Architecture:** 100 % frontend, zéro modification backend Rust. Un état « ids surveillés » (documents déposés dans la session) pilote un `refetchInterval` conditionnel sur la query documents ; un helper pur (`lib/aiLive.js`) déduit la phase (extraction / métadonnées) de champs déjà sérialisés dans `DocumentItem` (`type_id`, `aiMetaSuggested`, `aiMetaKeys`, `metadata`). Les étiquettes vivent dans un composant `MetaChips` (max 3 + `+N`, infobulle portée en `createPortal` pour survivre au split view étroit).

**Tech Stack:** React 18 + Vite, TanStack Query (via `useApiQuery` du socle, `refetchInterval` en option plate supporté), lucide-react, CSS tokens `--hub-*` (styles app dans `frontend/src/styles/index.css`, classes préfixées `ged-`).

**Spec:** `docs/superpowers/specs/2026-11-30-ia-en-direct-design.md` (choix utilisateur validés via Visual Companion : étiquettes sous le type, style bleu IA, badge pulsant, polling ciblé, infobulle stylée ; contrainte compacté/split view).

## Global Constraints

- Tokens HUBCSS uniquement : aucune valeur hex/rgba en dur, pas d'override dark manuel (`[data-theme="dark"]` interdit).
- Animations limitées à `opacity` et `transform` (charte perf parc) ; pas de spinner plein écran, pas de shimmer.
- Classes préfixées `ged-` (convention app), pas de préfixe `hub-` (réservé au design system).
- Icônes lucide-react + classe `hub-icon` — jamais d'emoji.
- Un seul `QueryClient` ; les queryKeys existants ne changent PAS (['documents', filters, cursor] / ['documents', 'search', …]).
- Nginx 3 tiers cache intouché (aucun asset non haché, aucun changement de docker/nginx).
- Frontend sans runner de tests unitaires (pas de vitest) : la vérification de chaque tâche = `npm run build` (vite) + `npm run lint:classes`, et le cycle Docker complet en Task 5 (skill app `verify-feature` : build, up, health, logs, checks manuels). Les helpers de `aiLive.js` restent PURES (aucun effet de bord) pour rester vérifiables par inspection/smoke.

## Review Focus

1. **IA désactivée ou en erreur** (GED_AI_ENABLED=0) : la ligne ne doit pas rester « en cours » indéfiniment — deadline 5 min par document, polling stoppé. → encadré par `AI_WATCH_MS` dans `computeProcessing` (Task 1) + check manuel Task 5 (doc non classé retombe au repos).
2. **Split view étroit** (clic ligne → viewer, liste à ~55 %) : jamais de débordement de colonne — max 3 étiquettes + `+N`, troncature ellipsis, infobulle portée au body jamais coupée. → check manuel Task 5 (fenêtre < 820 px et split actif).
3. **Doc typé manuellement au dépôt** (type fourni, extraction meta sans rien à écrire) : `aiMetaSuggested` peut rester false — la phase `meta` doit s'arrêter sur `metadata` non vide OU deadline. → `computeProcessing` (Task 1) + check manuel (dépôt avec type pré-sélectionné).
4. **Pagination keyset** : un id surveillé absent de la page affichée ne doit pas maintenir le polling → prune des ids non visibles (Task 3, effet de nettoyage).
5. **Clavier/AT** : étiquettes focusables (tabIndex 0), infobulle au focus ET au survol, `aria-label` « champ : valeur ». → Task 2 + check manuel Tab Task 5.

---

### Task 1: Helpers purs `aiLive.js` + classes CSS

**Files:**
- Create: `frontend/src/lib/aiLive.js`
- Modify: `frontend/src/styles/index.css` (bloc ajouté après `.ged-ai-badge`, ~ligne 155)

**Interfaces:**
- Produces (consumés par Tasks 2-4) :
  - `AI_POLL_INTERVAL_MS = 2000`, `AI_WATCH_MS = 5 * 60 * 1000`
  - `registerUploaded(createdDocs, now, prevMap) -> Map<id, deadline>` — fusion immuable avec `prevMap` (ids des items de réponse d'upload)
  - `aiPhase(doc, deadline, now) -> null | 'extract' | 'meta'` — `null` = pas en cours ; `'extract'` si `!doc.type_id` ; `'meta'` si `doc.type_id && !doc.aiMetaSuggested && !hasMeta(doc)` ; finalisé (null) si `doc.aiMetaSuggested || hasMeta(doc)` ; `deadline` dépassé → null. `hasMeta(doc)` = `doc.metadata` objet non-array avec ≥ 1 clé.
  - `computeProcessing(documents, watched, now) -> Map<id, phase>` (uniquement les ids présents dans `documents`)
  - `pruneWatched(watched, documents, now) -> Map` — retire finalisés, expirés et non visibles ; retourne l'instance d'origine si rien à retirer (stabilité référentielle pour l'effet Task 3).

- [ ] **Step 1: Écrire `frontend/src/lib/aiLive.js`** — fonctions pures ci-dessus, JSDoc une ligne chacune, aucune importation React.

- [ ] **Step 2: Ajouter le bloc CSS dans `frontend/src/styles/index.css`** (après `.ged-ai-badge`, mêmes conventions de commentaire `/* … */` que le fichier) :
  - `.ged-ai-work` : pill identique aux `hub-badge` (inline-flex, align-items center, gap 6px, padding 2px 10px, border-radius full, `background: var(--hub-color-primary-soft)`, `color: var(--hub-color-primary)`, `font-size: var(--hub-font-size-xs)`, `font-weight: var(--hub-font-weight-semibold)`)
  - `.ged-ai-work i` : 3 points 4×4px, border-radius full, `background: currentColor`, `animation: ged-blink 1.1s infinite` ; `.ged-ai-work i:nth-child(2)` delay `.18s`, `:nth-child(3)` delay `.36s`
  - `@keyframes ged-blink { 0%, 80%, 100% { opacity: 0.25 } 40% { opacity: 1 } }`
  - `.ged-type-cell` : `display: flex; flex-direction: column; align-items: flex-start; gap: 4px;`
  - `.ged-meta-chips` : `display: flex; flex-wrap: wrap; gap: 4px;`
  - `.ged-meta-chip` : pill (inline-flex, gap 4px, align-items center, padding 1px 8px, border-radius full, `background: var(--hub-color-primary-soft)`, `color: var(--hub-color-primary)`, `font-size: var(--hub-font-size-xs)`, `font-weight: var(--hub-font-weight-semibold)`, `cursor: default`) ; enfant `.ged-meta-chip-label` : `max-width: 140px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;`
  - `.ged-meta-chip--more` : variante neutre (`background: var(--hub-color-surface-muted)`, `color: var(--hub-color-muted)`)
  - `.ged-chip-in { animation: ged-chip-in 0.25s ease-out }` + `@keyframes ged-chip-in { from { opacity: 0; transform: translateY(4px) } }`
  - `.ged-meta-chip-tip` : infobulle position fixed portée au body (`background: var(--hub-color-text)`, `color: var(--hub-color-surface)`, `padding: 4px 9px`, `border-radius: var(--radius-hub)`, `font-size: var(--hub-font-size-xs)`, `max-width: 260px`, `overflow-wrap: anywhere`, `box-shadow: var(--shadow-hub-raised)`, `z-index: var(--hub-z-sticky)`, `pointer-events: none`) — position calculée en JS (Task 2), le CSS ne fixe ni left ni top.

- [ ] **Step 3: Vérifier** — `cd frontend && npm run build && npm run lint:classes`. Attendu : build OK, 0 classe fantôme.

- [ ] **Step 4: Commit**

```bash
git add frontend/src/lib/aiLive.js frontend/src/styles/index.css
git commit -m "feat: helpers aiLive + styles badges/etiquettes IA en direct"
```

### Task 2: Composant `MetaChips` (étiquettes + infobulle portal)

**Files:**
- Create: `frontend/src/components/MetaChips.jsx`

**Interfaces:**
- Consumes: `types` (shape existant : `{ id, code, libelle, meta_schema: [{key, label, kind}] }`), `doc.metadata`, `doc.aiMetaKeys` (chaînes), `doc.type_id`.
- Produces: `export default function MetaChips({ doc, types = [] })` → null si aucune métadonnée ; sinon `.ged-meta-chips` avec ≤ 3 `.ged-meta-chip` + éventuel `.ged-meta-chip--more` « +N ». Chaque chip : `tabIndex={0}`, `aria-label={`${label} : ${value}`}`, icône `Sparkles` (lucide, size 10, `className="hub-icon"`) si clé ∈ `aiMetaKeys`, apparition `.ged-chip-in`. Infobulle : `createPortal` vers `document.body`, classe `.ged-meta-chip-tip`, contenu `${label} : ${value}`, visible au hover ET au focus, position fixed calculée (ci-dessous).

- [ ] **Step 1: Écrire `MetaChips.jsx`** :
  - Ordre des clés : miroir exact de `DocumentMetaPanel.jsx:62-77` (clés du `meta_schema` du type d'abord, dans l'ordre du schéma ; extras ensuite). Label = `field.label ?? key`.
  - Decoupe : `visible = ordered.slice(0, 3)`, `hiddenCount = ordered.length - visible.length`.
  - Chip « +N » : simple `<span className="ged-meta-chip ged-meta-chip--more">+{hiddenCount}</span>` avec `title={`${hiddenCount} autre(s) champ(s) — cliquez pour tout voir`}` (PAS un bouton : le clic traverse et ouvre le viewer via le onClick de ligne, qui montre tout dans `DocumentMetaPanel`).
  - Sous-composant `Chip({ label, value, isAi })` : gère hover/focus (état `open` + ref de l'ancre). Portail rendu quand `open` : div fixe ; `useLayoutEffect` mesure le tooltip (ref), positionne : `top = rect.bottom + 6`, bascule AU-DESSUS (`top = rect.top - height - 6`) si débordement bas ; `left` clampé à `[8, window.innerWidth - width - 8]`. Nettoyage : `onMouseLeave`, `onBlur`, `onKeyDown` Échap → `open=false`.
  - Aucun style inline hors position calculée du portail (tout le reste en classes Task 1).

- [ ] **Step 2: Vérifier** — `cd frontend && npm run build && npm run lint:classes`. Attendu : build OK (composant pas encore importé — la vérif réelle d'usage est en Task 4).

- [ ] **Step 3: Commit**

```bash
git add frontend/src/components/MetaChips.jsx
git commit -m "feat: composant MetaChips (etiquettes metadata + infobulle portal)"
```

### Task 3: DocumentsView — surveillance des dépôts + polling ciblé

**Files:**
- Modify: `frontend/src/components/DocumentsView.jsx` (imports, état watched, `documentsQuery`, effet prune, props rendus)

**Interfaces:**
- Consumes: `registerUploaded`, `computeProcessing`, `pruneWatched`, `AI_POLL_INTERVAL_MS` (Task 1) ; `onUploaded(createdAll)` DÉJÀ émis par `DocumentUpload.jsx:243` (aucune modif de DocumentUpload ni de useDocumentUpload).
- Produces: nouvelle prop DocumentsTable `processing` (Map `id → 'extract' | 'meta'`, Task 4) ; `refetchInterval` conditionnel sur `documentsQuery`.

- [ ] **Step 1: Imports + état** — importer les 4 symboles de `../lib/aiLive.js` ; ajouter :
  ```js
  const [watched, setWatched] = useState(() => new Map())
  const handleUploaded = (createdDocs) =>
    setWatched((prev) => registerUploaded(createdDocs, Date.now(), prev))
  ```
  (signature `registerUploaded(createdDocs, now, prevMap)` — fusion immuable ; ajuster Task 1 en conséquence.)

- [ ] **Step 2: Brancher l'upload** — passer `onUploaded={handleUploaded}` au `<DocumentUpload … />` (ligne ~315).

- [ ] **Step 3: Polling conditionnel** — sur `documentsQuery` (ligne ~116) ajouter l'option plate `refetchInterval: hasProcessing ? AI_POLL_INTERVAL_MS : false`, où `const hasProcessing = processingMap.size > 0` calculé APRÈS `documents` (ligne ~181) :
  ```js
  const processingMap = computeProcessing(visibleDocuments, watched, Date.now())
  ```
  (calcul au rendu, ≤ 20 items — pas de memo nécessaire ; `visibleDocuments` déjà filtré rétention.)

- [ ] **Step 4: Effet de prune** — après le calcul :
  ```js
  useEffect(() => {
    setWatched((prev) => pruneWatched(prev, visibleDocuments, Date.now()))
  }, [visibleDocuments])
  ```
  (les ids finalisés/expirés/non visibles sortent du watched → le polling s'arrête tout seul quand `processingMap` est vide.)

- [ ] **Step 5: Passer la prop** — `<DocumentsTable … processing={processingMap} />` (la prop `types` est déjà passée, ligne ~273).

- [ ] **Step 6: Vérifier** — `cd frontend && npm run build`. Attendu : build OK.

- [ ] **Step 7: Commit**

```bash
git add frontend/src/components/DocumentsView.jsx
git commit -m "feat: surveillance des depots + polling cible 2s pendant le traitement IA"
```

### Task 4: DocumentsTable — badge d'étape + étiquettes dans la colonne Type

**Files:**
- Modify: `frontend/src/components/DocumentsTable.jsx` (cellule Type, lignes ~408-424)

**Interfaces:**
- Consumes: `MetaChips` (Task 2), `processing` Map (Task 3, défaut `new Map()`).
- Produces: rien (feuille de rendu ; aussi montée par DeadlinesView avec `processing` absent → défaut).

- [ ] **Step 1: Nouvelle prop** — `processing = new Map()` dans la signature de `DocumentsTable`.

- [ ] **Step 2: Restructurer la cellule Type** (mirroir de la maquette validée) :
  ```jsx
  <td>
    <div className="ged-type-cell">
      {phase ? (
        phase === 'meta' && doc.type_libelle ? (
          <span className="hub-badge hub-badge--pill" title="Type proposé par l'IA — modifiez le type pour valider">
            {doc.type_libelle}
            <Bot size={14} className="hub-icon" aria-hidden="true" />
          </span>
        ) : (
          <span className="hub-badge hub-badge--pill">Sans type</span>
        )
      ) : (
        <span className="hub-badge hub-badge--pill" title={doc.aiSuggested && doc.type_libelle ? 'Type proposé par l\'IA — modifiez le type pour valider' : undefined}>
          {doc.type_libelle || 'Sans type'}
          {doc.aiSuggested && doc.type_libelle && <Bot size={14} className="hub-icon" aria-hidden="true" />}
        </span>
      )}
      {phase && (
        <span className="ged-ai-work" role="status" aria-live="polite">
          <i aria-hidden="true" /><i aria-hidden="true" /><i aria-hidden="true" />
          {phase === 'extract' ? 'Extraction du texte…' : 'Métadonnées en cours…'}
        </span>
      )}
      <MetaChips doc={doc} types={types} />
    </div>
  </td>
  ```
  avec `const phase = processing.get(doc.id) ?? null` en tête du `map`. Badge « Sans type » masqué en phase `meta` (le type vient d'être posé). Les étiquettes apparaissent dès que `metadata` est non vide (docs anciens compris — comportement voulu : tags sur toute ligne).

- [ ] **Step 3: Vérifier** — `cd frontend && npm run build && npm run lint:classes`. Attendu : build OK, 0 classe fantôme (toutes les classes `ged-*` existent depuis Task 1).

- [ ] **Step 4: Commit**

```bash
git add frontend/src/components/DocumentsTable.jsx
git commit -m "feat: rendu IA en direct dans la colonne Type (badge etape + etiquettes)"
```

### Task 5: Cycle de vérification (skill app `verify-feature`)

**Files:** aucun (vérification uniquement)

**Interfaces:** consomme l'app construite des Tasks 1-4.

- [ ] **Step 1: Charger le skill app `verify-feature`** et suivre son cycle avec ce Makefile : `make build` (vite build dans l'image → attrape toute erreur JSX), `make up`, `make health`, `make logs` (aucune erreur runtime front), `docker compose logs frontend` après navigation.

- [ ] **Step 2: Checks manuels UI** (via le navigateur, user manager+) :
  1. **Étiquettes statiques** : une doc avec métadonnées existantes → ≤ 3 étiquettes bleues IA sous le badge de type, étincelle sur les clés IA, troncature ellipsis, `+N` affiché au-delà de 3.
  2. **Infobulle** : hover ET focus (Tab) → « champ : valeur » jamais coupé au bord ; Échap ferme.
  3. **Split view** : cliquer la ligne (viewer ouvert, liste étroite) → pas de débordement, chips compactes, tooltip porté au body toujours visible ; < 820 px (viewer empilé) idem.
  4. **Clic `+N`** → ouvre le viewer, `DocumentMetaPanel` liste tous les champs.
  5. **Polling** : déposer une doc SANS type → badge pulsant « Extraction du texte… » dans la colonne Type ; réseau (DevTools) : GET /api/documents toutes les ~2 s tant que la ligne est en cours, puis STOP. Si le service `ai` (profil compose, GED_AI_ENABLED=1, Ollama) est disponible dans l'env : vérifier la séquence complète type posé (Bot) → « Métadonnées en cours… » → étiquettes en apparition → badge disparu. Sinon : vérifier au minimum la disparition du badge (deadline 5 min) en accélérant la lecture du code + un dépôt AVEC type pré-sélectionné (badge `meta` bref puis repos).
  6. **Clavier** : Tab atteint les chips, aria-label correct.
  7. **Dark mode** : toggle thème → tokens basculent (fond soft, texte primary), aucune couleur en dur.

- [ ] **Step 3: Régression** — liste et recherche Meili toujours fonctionnelles (filtres, pagination keyset), DeadlinesView rend sans erreur (DocumentsTable montée sans `processing`).

- [ ] **Step 4: Commit final éventuel** (fixes issus des checks) :

```bash
git add -A frontend/
git commit -m "fix: retours de verification UI ia-en-direct"
```

La finalisation (merge `main` sous lock + `release-on-main` + push) se fait selon `agent-isolation-git` étape 4, HORS périmètre de ce plan.
