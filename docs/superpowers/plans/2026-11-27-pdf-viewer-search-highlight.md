# Viewer PDF + zones détectées — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Depuis les résultats de recherche (et la liste), visualiser les PDF dans un viewer embarqué (pdf.js) avec surlignage des occurrences du terme recherché, et afficher un extrait surligné dans chaque hit.

**Architecture:** Backend = 4 champs ajoutés au body Meili + mapping `_formatted.text_content` → `snippet` (spike réel du 27/11 : mapping direct validé, pas de repli SQL). Front = composant `PdfViewer.jsx` (canvas pdf.js + overlays divs), intégration split view dans DocumentsView, rendu sûr du snippet (split sur balises littérales + `hub-highlight-mark`).

**Tech Stack:** Rust/axum + Meilisearch v1.13.3 (côté backend) ; React 18 + Vite 5 + `pdfjs-dist` ^4 + TanStack Query (front). Design system HUBCSS (tokens `--hub-*`).

**Spec:** `docs/superpowers/specs/2026-11-27-pdf-viewer-search-highlight-design.md` (la spec prime en cas de doute ; le plan en est la déclinaison exécutable).

## Global Constraints

- Aucun hex/rgba en dur : tokens/variables HUBCSS uniquement ; dark mode automatique ; classes nouvelles préfixées `ged-` (convention `src/styles/index.css`, layout only) ; `make lint-classes` vert à chaque tâche front.
- Aucune animation ; états `.data-loading` / `.data-error` statiques ; pas de spinner plein écran.
- CSP (`security-headers.conf`, `script-src 'self'`, pas de `worker-src`) : le worker pdf.js est un asset haché same-origin via import Vite `?url`. Interdits : CDN, `blob:`, ajout `worker-src blob:`.
- G2 conservé : `text_content` intégral n'apparaît JAMAIS dans les hits (`SEARCH_ATTRIBUTES_TO_RETRIEVE` inchangé) ; aucune nouvelle route fichier (flux = `download_document` existant).
- Cache nginx 3 tiers inchangé : tout asset nouveau passe par le hash Vite ; ne jamais toucher `index.html` / `/design-system/current/`.
- Dégradé Meili non bloquant : le viewer ne dépend pas de Meili ; un échec Meili bascule le repli existant (`degraded: true`) sans snippet.
- Version cible **0.8.0** (bump-minor au merge via `release-on-main` sous lock — hors périmètre de ce plan, exécuté à l'étape 4 d'agent-isolation-git).
- Si Meili répond 400 en integration : STOP — ne jamais « corriger » en ajoutant `text_content` aux attributesToRetrieve (G2) ; revenir à la spec §5.1.

**Spike (déjà exécuté le 27/11 contre la vraie Meili v1.13.3 du compose, à ne PAS refaire) :**
`_formatted.text_content` EST renvoyé sans `text_content` dans `attributesToRetrieve` ; crop `text_content:30` ≈ 150 caractères ; la forme objet `[{"name":…}]` → 400 confirmée. → Mapping direct, repli SQL de la spec §5.1 NON requis.

## Review Focus

1. **Body Meili invalide → dégradé global silencieux** (facettes/ranking perdus pour tous) : tout nouveau champ doit être syntaxiquement exact. *Piné par Task 1 step 1 : wiremock asserte le corps de requête exact (4 champs, valeurs pinnées).*
2. **Hit sans `_formatted`** (doc sans texte indexé / degraded) : pas de clé `snippet`, rendu sans marque, pas de crash. *Piné par Task 1 step 1 (hit sans `_formatted`) et Task 2 (guard `typeof doc.snippet === 'string'`).*
3. **Filename menteur** (`.pdf` sur un non-PDF, ou PDF sans extension) : l'œil suit l'extension, le viewer valide le `Content-Type` réel → erreur propre « Aperçu indisponible pour ce format », jamais un crash ni un garbage canvas. *Piné par Task 3 (guard) + constat Task 6 (upload `.txt` renommé `.pdf`).*
4. **Query avec métacaractères/HTML** (`<b>`, `(`, `a)` ) : matching par `indexOf` sur chaînes normalisées (aucune regex sur l'input), snippet découpé sur les seules balises littérales `<mark>`/`</mark>` + échappement React → aucune injection. *Piné par Task 2 (split littéral) + Task 5 (pas de regex) + constat Task 6 (recherche « (test »).*
5. **PDF scanné (image+OCR) avec query actif** : `getTextContent` renvoie ~rien → viewer s'ouvre, aucune couche, aucune exception, pas de boucle. *Piné par Task 5 (skip si aucune occurrence) + constat Task 6.*

---

### Task 1: Backend — snippets Meili (TDD)

**Files:**
- Modify: `backend/src/routes/documents.rs` (body json de `search_documents` ~l.2177 ; bras `Ok(result)` de `client.search` ~l.2188)
- Test: `backend/tests/test_search.rs` (nouveau test, miroir du montage de `search_injects_domain_filter`)

**Interfaces:**
- Consumes: `MeiliClient::search(&self, body: Value) -> Result<Value, String>` (meili.rs:197, inchangée) ; helpers `received_json` de `backend/tests/common/mod.rs`.
- Produces: chaque item de `GET /api/documents/search` peut porter `snippet: string` (extrait ~30 mots, occurrenced en `<mark>…</mark>`) ; `_formatted` et `text_content` jamais présents dans les items.

- [ ] **Step 1: Écrire les tests qui échouent** (dans `test_search.rs`, réutiliser les imports/montages existants)

Test A `search_sends_highlight_params` : monter le mock search comme dans `search_injects_domain_filter` (réponse avec 1 hit minimal), appeler la route via le helper de requête authentifié existant, puis :

```rust
let sent = received_json(&server, SEARCH_ROUTE).await;
assert_eq!(sent["attributesToHighlight"], json!(["text_content"]));
assert_eq!(sent["attributesToCrop"], json!(["text_content:30"]));
assert_eq!(sent["highlightPreTag"], json!("<mark>"));
assert_eq!(sent["highlightPostTag"], json!("</mark>"));
```

Test B `search_maps_formatted_to_snippet` : mock dont le hit porte `_formatted.text_content = "…contexte <mark>dupont</mark> suite…"` → assert `items[0]["snippet"] == "…contexte <mark>dupont</mark> suite…"`, `items[0].get("_formatted").is_none()`, `items[0].get("text_content").is_none()` ; second hit SANS `_formatted` → `items[1].get("snippet").is_none()`.

- [ ] **Step 2: Vérifier l'échec** — Run: `cargo test --test test_search search_sends_highlight_params search_maps_formatted_to_snippet` — Expected: FAIL (champs absents du body / pas de snippet).

- [ ] **Step 3: Implémenter** dans `documents.rs` — (1) étendre le `json!` du body avec exactement :

```rust
"attributesToHighlight": ["text_content"],
"attributesToCrop": ["text_content:30"],
"highlightPreTag": "<mark>",
"highlightPostTag": "</mark>",
```

(2) dans le bras `Ok`, avant `"items": items` : itérer le tableau `hits` mut — si l'objet porte `_formatted.text_content` en string, insérer `"snippet"` avec cette valeur et retirer `"_formatted"` (helper local `fn attach_snippet(hit: &mut Value)` + commentaire « spike 27/11 : mapping direct validé contre Meili v1.13.3, _formatted suit même sans retrieve »).

- [ ] **Step 4: Vérifier le passage** — Run: `cargo test --test test_search` puis `make test` — Expected: PASS partout (les autres tests search inchangés).

- [ ] **Step 5: Commit**

```bash
git add backend/src/routes/documents.rs backend/tests/test_search.rs
git commit -m "feat(ged-am): snippets Meili dans /documents/search (highlight+crop, spike validé)"
```

### Task 2: Front — rendu sûr du snippet dans les résultats

**Files:**
- Modify: `frontend/src/components/DocumentsTable.jsx` (cellule Document, bloc titre/identité ~l.78-88) ; `frontend/src/styles/index.css` (classe `.ged-snippet`)

**Interfaces:**
- Consumes: `doc.snippet` (Task 1) ; classe HUBCSS existante `hub-highlight-mark`.
- Produces: helper local `renderSnippet(snippet)` (DocumentsTable, non exporté) ; classe `.ged-snippet`.

- [ ] **Step 1: Implémenter le rendu** — dans la cellule Document, après le bloc titre/identité :

```jsx
{typeof doc.snippet === 'string' && doc.snippet.length > 0 && (
  <div className="ged-snippet">{renderSnippet(doc.snippet)}</div>
)}
```

avec (import `Fragment` de react) :

```jsx
function renderSnippet(snippet) {
  return snippet.split(/<\/?mark>/).map((part, index) =>
    index % 2 === 1
      ? <mark key={index} className="hub-highlight-mark">{part}</mark>
      : <Fragment key={index}>{part}</Fragment>,
  )
}
```

Décision pinnée : split sur les seules balises littérales (pas de `dangerouslySetInnerHTML`), le texte reste échappé par React — cf. Review Focus 4.

- [ ] **Step 2: Styles** — `.ged-snippet` dans `src/styles/index.css` : `color: var(--hub-color-muted); font-size: var(--hub-font-size-xs); margin-top: var(--hub-space-1);` (rien d'autre ; `hub-highlight-mark` apporte le fond jaune token).

- [ ] **Step 3: Vérifier** — Run: `cd frontend && npm run build && npm run lint:classes` — Expected: build OK, lint-classes vert.

- [ ] **Step 4: Commit**

```bash
git add frontend/src/components/DocumentsTable.jsx frontend/src/styles/index.css
git commit -m "feat(ged-am): extrait surligné (snippet) dans les résultats de recherche"
```

### Task 3: Front — PdfViewer core (dépendance, chargement, rendu, contrôles)

**Files:**
- Modify: `frontend/package.json` (+ `pdfjs-dist` ^4)
- Create: `frontend/src/lib/pdf.js`, `frontend/src/components/PdfViewer.jsx`
- Modify: `frontend/src/styles/index.css` (`.ged-viewer`, `.ged-viewer-toolbar`, `.ged-viewer-page`, `.ged-viewer-error`, réservation `.ged-hl`, `.ged-hl--current` pour Task 5)

**Interfaces:**
- Produces: `isPdfDocument(doc) -> boolean` (`doc.filename` finit par `.pdf`, insensible casse) ; `PdfViewer({ doc, query, onClose, onDownload })` (query/onDownload consommés respectivement en Task 5 / passés par Task 4) ; classes CSS listées ci-dessus.

- [ ] **Step 1: Dépendance** — Run: `cd frontend && npm install pdfjs-dist@^4` — Expected: package.json mis à jour, lock file commité.

- [ ] **Step 2: `lib/pdf.js`**

```js
export function isPdfDocument(doc) {
  return typeof doc?.filename === 'string' && doc.filename.toLowerCase().endsWith('.pdf')
}
```

- [ ] **Step 3: `PdfViewer.jsx`** — signature exacte `export default function PdfViewer({ doc, query, onClose, onDownload })` ; comportement pinné par spec §5.3 (SANS couche surlignage dans cette tâche — `query` accepté, inutilisé, commentaire « Task 5 ») :
  - worker : `import workerUrl from 'pdfjs-dist/build/pdf.worker.min.mjs?url'` puis `pdfjsLib.GlobalWorkerOptions.workerSrc = workerUrl` (asset haché same-origin — CSP OK) ;
  - chargement : `const { authFetch } = useAuth()` (socle) → `authFetch('/api/documents/${doc.id}/download')` → garde `response.headers.get('content-type')?.startsWith('application/pdf')` sinon erreur dédiée « Aperçu indisponible pour ce format » → `arrayBuffer()` → `getDocument({ data })` ; AbortController annulé au démontage ;
  - états : `.data-loading` (« Chargement du PDF… ») / `.data-error` + bouton « Réessayer » (remount du fetch) ; aucun spinner plein écran ;
  - rendu : page courante sur `<canvas>` à `devicePixelRatio`, échelle fit-width par défaut ; ResizeObserver → re-render ; re-render UNIQUEMENT sur changement page/zoom/resize ;
  - contrôles (`.ged-viewer-toolbar`) : ‹ › page avec « n / N » ; zoom − / reset (fit-width) / +, bornes 50–300 % ; bouton télécharger → `onDownload(doc)` ; bouton fermer + `keydown` Échap → `onClose()` ;
  - en-tête : icône FileText + `doc.titre`/filename tronqué ;
  - cleanup : `renderTask?.cancel()`, `pdf?.destroy()` au démontage et avant chaque re-render (task annulée).

- [ ] **Step 4: Styles** — `.ged-viewer` (hub-panel-like : surface/border/radius tokens, flex column), `.ged-viewer-toolbar` (flex wrap gap tokens), `.ged-viewer-page` (conteneur `position: relative; overflow: auto; background: var(--hub-color-surface-muted);`), `.ged-viewer-error` (variante `.hub-alert hub-alert-danger` réutilisée côté JSX plutôt que classe nouvelle si suffisant), `.ged-hl` / `.ged-hl--current` réservées (fond `--hub-color-highlight-bg`, liseré `--hub-color-primary`) — tokens uniquement.

- [ ] **Step 5: Vérifier** — Run: `cd frontend && npm run build` — Expected: OK (pdf.worker émis en asset haché, visible dans `dist/assets/`).

- [ ] **Step 6: Commit**

```bash
git add frontend/package.json frontend/package-lock.json frontend/src/lib/pdf.js frontend/src/components/PdfViewer.jsx frontend/src/styles/index.css
git commit -m "feat(ged-am): PdfViewer pdf.js (chargement auth, rendu page, zoom, cleanup)"
```

### Task 4: Intégration vue — action œil + split layout

**Files:**
- Modify: `frontend/src/components/DocumentsTable.jsx` (props + cellule Actions ~l.168-186), `frontend/src/components/DocumentsView.jsx` (état + layout), `frontend/src/styles/index.css` (`.ged-viewer-split`)

**Interfaces:**
- Consumes: `isPdfDocument` (Task 3) ; `PdfViewer` (Task 3) ; `actions.download` (useDocumentActions, existant).
- Produces: prop DocumentsTable `onView(doc)` ; layout `ged-viewer-split` actif quand le viewer est ouvert.

- [ ] **Step 1: DocumentsTable** — nouvelle prop `onView` (défaut undefined) ; bouton œil INSÉRÉ avant le bouton Télécharger, rendu seulement si `onView && isPdfDocument(doc)` (ne PAS réutiliser `onOpen` — sémantique DeadlinesView « Voir dans les documents ») :

```jsx
{onView && isPdfDocument(doc) && (
  <button type="button" className="hub-button hub-button-secondary hub-button--sm"
    aria-label={`Visualiser ${doc.titre}`} title="Visualiser le PDF"
    onClick={() => onView(doc)}>
    <Eye size={14} />
  </button>
)}
```

- [ ] **Step 2: DocumentsView** — `const [viewerDoc, setViewerDoc] = useState(null)` ; envelopper la `<section>` résultats existante dans `<div className={viewerDoc ? 'ged-viewer-split' : undefined}>` (section inchangée à l'intérieur) ; passer `onView={setViewerDoc}` à DocumentsTable ; après la section, dans le même wrapper : `{viewerDoc && <PdfViewer doc={viewerDoc} query={searchMode ? (filters.q || null) : null} onClose={() => setViewerDoc(null)} onDownload={actions.download} />}` (import PdfViewer). Commentaire : query seulement en mode recherche (liste = viewer sans surlignage).

- [ ] **Step 3: Styles split** — `.ged-viewer-split { display: grid; grid-template-columns: minmax(0, 1fr) minmax(340px, 44%); gap: var(--hub-space-4); align-items: start; }` + `@media (max-width: 820px) { .ged-viewer-split { grid-template-columns: 1fr; } }` (layout only, tokens).

- [ ] **Step 4: Vérifier** — Run: `cd frontend && npm run build && npm run lint:classes` — Expected: OK, vert.

- [ ] **Step 5: Commit**

```bash
git add frontend/src/components/DocumentsTable.jsx frontend/src/components/DocumentsView.jsx frontend/src/styles/index.css
git commit -m "feat(ged-am): action Visualiser + viewer split dans la vue Documents"
```

### Task 5: Surlignage + navigation occurrences (couche texte pdf.js)

**Files:**
- Modify: `frontend/src/components/PdfViewer.jsx` (uniquement ; interfaces externes inchangées)

**Interfaces:**
- Consumes: `query` prop (Task 3) ; classes `.ged-hl` / `.ged-hl--current` (Task 3).
- Produces: helpers module-local `normalizeForMatch(s)` (NFD + retrait diacritiques + lowercase), `findItemMatches(item, normalizedQuery)` → offsets (cf. Step 1) — non exportés.

- [ ] **Step 1: Matching littéral normalisé** — par item `getTextContent()` ({str, width, height, transform}) : `normalizeForMatch(item.str).indexOf(normalizeForMatch(query))` en boucle (AUCUNE regex sur l'input utilisateur — Review Focus 4) ; rectangle par occurrence : largeur proportionnelle `item.width * (matchLen / item.str.length)` (longueur comparée sur chaînes normalisées), x départ = transform[4] + `item.width * (start / item.str.length)`, y/hauteur depuis `viewport.convertViewportPdfRect` ou transform×viewport (choix libre, un seul mécanisme).

- [ ] **Step 2: Overlay** — conteneur `.ged-viewer-page` en `position: relative` (déjà Task 3) ; divs absolues `.ged-hl` (et `.ged-hl--current` pour l'occurrence courante) positionnées en px viewport, re-rendues à chaque render de page (dérivées du rendu, pas d'état fantôme).

- [ ] **Step 3: Modèle occurrences + scan progressif** — état `occurrences` `[{page, rectIndex}]` : après le PREMIER rendu de page, scan async page par page (cache Map page→items ; cap 200 pages → compteur « n / 200+ ») ; ouverture du viewer → saut direct à la première occurrence (change page + `scrollIntoView({ block: 'center' })` sans smooth) ; boutons ‹ › occurrence : page cible + scroll vers le rect ; compteur « n / total » dans la toolbar ; query absent/null → skip complet de la couche (aucun getTextContent, Review Focus 5 : scan PDF image ~rien → 0 occurrence, pas d'exception, pas de boucle).

- [ ] **Step 4: Vérifier** — Run: `cd frontend && npm run build && npm run lint:classes` — Expected: OK, vert. (Comportement réel constaté en Task 6.)

- [ ] **Step 5: Commit**

```bash
git add frontend/src/components/PdfViewer.jsx
git commit -m "feat(ged-am): surlignage des occurrences du terme recherché dans le viewer"
```

### Task 6: Vérification complète (verify-feature) + cache check

**Files:** aucun (cycle Docker + constats manuels ; corrections éventuelles dans les fichiers des Tasks 1-5, commit séparé `fix(ged-am): …`).

- [ ] **Step 1: Suite backend complète** — Run: `make test` — Expected: vert.
- [ ] **Step 2: Cycle Docker** — Run: `make build && make up && make health` — Expected: images reconstruites, health OK.
- [ ] **Step 3: Recette UI** (navigateur, console ouverte) — upload d'un PDF natif de test → recherche sur un terme PRÉSENT dans le PDF → constats attendus :
  1. chaque hit porte l'extrait avec le terme surligné (jaune `hub-highlight-mark`) ;
  2. l'œil n'apparaît que sur les lignes `.pdf` ; clic → viewer en split à droite, première occurrence surlignée et visible ;
  3. navigation occurrences (compteur « n / total » cohérent), pages ‹ ›, zoom −/reset/+ fonctionnels ;
  4. console SANS violation CSP (le worker pdf.js se charge — sinon acter le repli `disableWorker` documenté en commentaire, spec §5.2) ;
  5. recherche « (test » (métacaractères) → aucun crash, matching littéral ;
  6. upload d'un `.txt` renommé `.pdf` → l'œil s'affiche (extension) mais le viewer montre « Aperçu indisponible pour ce format » (Review Focus 3) ;
  7. PDF scanné (si disponible) : ouverture sans couche, aucune erreur ;
  8. recherche avec Meili coupé (`docker stop ged-am-meilisearch` puis recherche) → chip « Recherche dégradée », pas de snippet, PAS de 500 ; `docker start ged-am-meilisearch`.
- [ ] **Step 4: Logs** — Run: `make logs-api` (et logs worker) — Expected: aucune erreur runtime nouvelle.
- [ ] **Step 5: Cache 3 tiers** — Run: `curl -sI http://localhost:46956/ | grep -i cache-control` (attendu `no-cache, must-revalidate`) et `curl -sI http://localhost:46956/assets/<un-nouveau-js-haché> | grep -i cache-control` (attendu `immutable`). Les 3 tiers restent inchangés — aucun réglage nginx à toucher.
- [ ] **Step 6: Clôture** — `verification-before-completion` : tous les constats faits avant d'annoncer la fin. La release (bump 0.8.0 + CHANGELOG + merge sous lock) est l'étape 4 d'agent-isolation-git avec `release-on-main` — hors de ce plan.
