# Spec — Viewer PDF embarqué + surlignage des zones détectées

- **Date** : 27 novembre 2026
- **App** : ged-am (Rust/axum + PostgreSQL + Meilisearch v1.13, worker embarqué ;
  front React 18 + Vite + TanStack Query, design system HUBCSS)
- **Version cible** : 0.8.0 (minor — feature) ; bump posé au merge par
  `release-on-main`
- **Statut** : design validé en chat (approche A + maquette layout « panneau
  latéral »), spec relue par builder check avant remise
- **Branche** : `feat/pdf-viewer-search-highlight`
- **Sources d'ancrage** : rapport d'exploration 27/11/2026 (documents.rs,
  meili.rs, extraction.rs, DocumentsView.jsx, DocumentsTable.jsx,
  download.js, security-headers.conf)

## 1. Intent et pourquoi

Une recherche dans la GED ne renvoie que des métadonnées : aucun extrait du
texte trouvé, aucune façon de constater **où** le terme a été détecté. Le seul
accès au contenu est le téléchargement manuel. Objectif de la feature :

1. **Visualiser les PDF dans l'app** : action « œil » sur chaque ligne de
   résultats (et de la liste documents) → viewer embarqué, sans téléchargement
   ni onglet externe.
2. **Surligner les zones détectées** : le terme de la recherche en cours est
   surligné dans le PDF rendu, avec navigation occurrence par occurrence.
3. **Extraits dans les résultats** : chaque hit de recherche gagne un snippet
   court avec le contexte du match surligné.

Terrain confirmé par l'utilisateur : fonds majoritairement **PDF natifs**
(texte numérique). La couverture des scans (OCR) est reportée en phase 2.

## 2. Approches considérées

| Approche | Principe | Arbitrage | Décision |
|---|---|---|---|
| **A — Surlignage client (pdf.js)** | Le viewer extrait le texte de chaque page (`getTextContent`) et dessine les rectangles des matches, comme un Ctrl+F ; aucun état serveur nouveau | Ne couvre pas les scans (le texte OCR vit dans Meili/PG, pas dans le PDF qui n'est qu'une image) ; mais **zéro migration de schéma, zéro re-index**, marche immédiatement sur tout l'existant natif | **Retenue (phase 1)** |
| B — Coordonnées serveur | Le worker extrait la position de chaque mot (`pdftotext -bbox-layout` / tesseract hOCR) dans une table JSONB ; endpoint `positions?q=` ; le viewer dessine l'overlay | Couvre natifs **et** scans ; mais migration, ré-extraction de tout l'existant, endpoints supplémentaires, index Meili à enrichir | Phase 2 si les scans deviennent prioritaires |

Approche C (snippets Meili seuls, sans viewer) rejetée : ne répond pas à
« visualiser le PDF ».

Conséquence acceptée : le viewer retrouve le terme **lui-même dans les pages**
(le numéro de page n'est pas remonté par Meili — le `text_content` indexé est
un texte concaténé sans marqueur de page exploitable). C'est le comportement
d'un Ctrl+F : toutes les occurrences du terme sont surlignées, même si Meili
avait matché une variante orthographique que le viewer ne retrouve pas
exactement (accents gérés, voir 5.4).

## 3. Goals / Non-goals / Anti-goals

**Goals**
- Ouvrir le PDF depuis la recherche **et** depuis la liste documents (même
  action œil, mêmes gardes d'habilitation que le téléchargement).
- Surligner toutes les occurrences du terme courant dans le PDF ; navigation
  ‹ précédent / suivant › avec compteur (ex. « 3 / 7 ») ; ouverture directement
  sur la première occurrence.
- Contrôles viewer : pages ‹ n/N ›, zoom (ajusté à la largeur par défaut,
  −/+), télécharger, fermer (bouton + Échap).
- Snippet court (~30 mots, soit ~1-2 lignes) par hit, terme surligné, rendu
  sûr (sans `dangerouslySetInnerHTML`).
- Desktop : split view résultats | viewer ; mobile : empilé (viewer sous la
  liste). Dark mode automatique (tokens).

**Non-goals (phase 1)**
- Surlignage des PDF scannés (OCR) — le viewer les ouvre, sans couche
  surlignage ; le snippet Meili reste leur seul « contexte trouvé ».
- Sélection/copie de texte, couche texte interactive, miniatures, mode continu
  multi-pages, annotations, impression.
- Champ de recherche libre dans le viewer (le terme vient de la recherche).
- Toute modification du pipeline d'extraction/OCR (`extraction.rs`, worker).

**Anti-goals**
- Servir `text_content` brut dans les hits (jusqu'à `GED_TEXT_MAX_BYTES` =
  2 Mo/document — interdiction G2 conservée).
- Hex/rgba en dur, animations décoratives, CDN externe (conventions parc).
- Nouvelle route d'accès fichier : le flux passe par `download_document`
  existant (RoleGuard + `ensure_document_allowed`), aucune surface nouvelle.

## 4. Contraintes

- **CSP** (`security-headers.conf`) : `script-src 'self'`, pas de `worker-src`
  ni `blob:`. Le worker pdf.js doit être un **asset same-origin haché par
  Vite** : `new URL('pdfjs-dist/build/pdf.worker.min.mjs', import.meta.url)`.
  Interdits : CDN, worker en `blob:`, évolution de la CSP non justifiée.
- **Auth** : pas de `window.open` (token non transportable dans l'URL) →
  fetch blob via `authFetch` (pattern éprouvé de `frontend/src/lib/
  download.js`, refresh 401 automatique). `Content-Disposition: attachment`
  est ignoré par `fetch()` : **aucune modification backend du download n'est
  nécessaire** pour le viewer.
- **Mode dégradé** (Meili down, `degraded: true`) : pas de snippet (repli SQL
  ILIKE sans texte) — non bloquant ; le viewer ne dépend pas de Meili.
- **Perf front** (charte) : une seule page rendue sur canvas à la fois ;
  contenu texte de page mis en cache (Map page → items) ; overlays = divs
  positionnées ; aucune animation ; états `.data-loading` / `.data-error`
  statiques. `prefers-reduced-motion` : rien à faire (aucune anim ajoutée).
- **Cache nginx 3 tiers** : pdfjs-dist passe par le build Vite (asset haché,
  tier `immutable` existant). Aucun asset nommé en fixe, rien à changer côté
  nginx, `index.html` reste `no-cache`.
- **Garde d'affichage de l'action œil** : critère « est un PDF » = extension
  `.pdf` du `filename` (insensible à la casse) — builder check : les hits
  Meili ne portent PAS `mime_type` (`meili_doc_json` ne l'indexe pas,
  `SEARCH_ATTRIBUTES_TO_RETRIEVE` ne le ramène pas), et indexer le mime
  exigerait un rebuild admin de tout l'existant (le backfill boot ne
  réindexe pas) : hors de proportion phase 1. Ceinture + bretelles : le
  viewer vérifie en plus le `Content-Type` réel de la réponse (doit commencer
  par `application/pdf`) → sinon état `.data-error` « Aperçu indisponible
  pour ce format ». Les non-PDF gardent le téléchargement seul.

## 5. Design détaillé

### 5.1 Backend — snippets Meili

Dans le body de `search_documents` (documents.rs ~2177) :

```rust
json!({
    "q": ..., "facets": SEARCH_FACETS,
    "attributesToRetrieve": SEARCH_ATTRIBUTES_TO_RETRIEVE, // inchangé
    "attributesToHighlight": ["text_content"],
    "attributesToCrop": ["text_content:30"], // 30 MOTS — cropLength compte des mots, pas des caractères
    "highlightPreTag": "<mark>", "highlightPostTag": "</mark>",
    "page": page, "hitsPerPage": page_size
})
```

Mapping de la réponse : pour chaque hit, `snippet =
_formatted.text_content` (string) → champ `snippet` ajouté au hit renvoyé ;
`_formatted` n'est pas propagé.

⚠️ **Syntaxe Meili v1.x (builder check 27/11)** : `attributesToCrop` est un
**array de strings** ; la longueur se porte en suffixe `"champ:N"` (N
**mots**) ou en paramètre top-level `cropLength`. La forme objet
`[{"name":…, "length":…}]` n'existe pas → 400
`invalid_search_attributes_to_crop` → **repli dégradé silencieux de TOUTES
les recherches** (facettes et ranking perdus pour tous,
documents.rs:2209-2251) : erreur inacceptable, d'où le spike ci-dessous
obligatoire avant tout ship. 30 mots ≈ l'intent « extrait court » (~1-2
lignes) ; valeur finale ajustée au spike.

Mapping de la réponse : pour chaque hit, `snippet =
_formatted.text_content` (string) → champ `snippet` ajouté au hit renvoyé ;
`_formatted` n'est pas propagé.

⚠️ **Spike OBLIGATOIRE contre la vraie instance Meili** (builder check :
wiremock simule Meili, un test cargo ne prouve rien sur le comportement
réel) — v1.13.3 du compose dev, `curl` sur `POST /indexes/documents/search`
avec : un q réel du corpus, `attributesToRetrieve` **sans** `text_content`,
`attributesToHighlight` + `attributesToCrop` ci-dessus. À constater :
présence de `_formatted.text_content`, forme du crop (mots), marqueurs.
Résultat consigné en commentaire du handler :
- Si **oui** (comportement attendu) : mapping direct.
- Si **non** : **ne pas** ajouter `text_content` à `attributesToRetrieve`
  (payload jusqu'à 2 Mo/hit) — repli : snippet calculé côté Rust sur la page
  courante, en SQL : `substring(text_content from greatest(1,
  strpos(lower(text_content), lower($q)) - 80) for 220)` sur les ids de la
  page, injection des balises `<mark>` autour de la première occurrence,
  gestion q multi-mots (premier terme), rendu final identique pour le front.

Tests cargo ensuite : wiremock **asserte le corps de requête** envoyé à Meili
(présence des 4 nouveaux champs, valeurs exactes) ; aucun hit ne porte
`text_content` intégral ; sans q (liste) → pas de champ snippet ; mode
dégradé → pas de snippet, `degraded: true` inchangé. La sémantique du snippet
réel est validée au spike + à la verify-feature (PDF réel), pas en wiremock.

### 5.2 Front — dépendance et worker

- `pdfjs-dist` (^4.x) dans `frontend/package.json`.
- `GlobalWorkerOptions.workerSrc = new URL('pdfjs-dist/build/pdf.worker.min.mjs',
  import.meta.url)` → asset haché same-origin : compatible CSP
  (`script-src 'self'`, fallback worker-src absent → script-src) et cache 3
  tiers (hash Vite).
- **Vérification verify-feature obligatoire** : chargement du viewer avec
  console propre (aucune violation CSP). Repli documenté si le worker est
  bloqué par la policy : `disableWorker` (rendu main thread) — à ne acter
  qu'après constat, en commentaire du module viewer.

### 5.3 Front — `PdfViewer.jsx` (nouveau composant, `frontend/src/components/`)

Props : `{ doc, query, onClose }`.

- **Chargement** : `authFetch('/api/documents/' + doc.id + '/download')` →
  garde `Content-Type` (doit commencer par `application/pdf`, cf. §4 — sinon
  `.data-error` « Aperçu indisponible pour ce format ») → `arrayBuffer()` →
  `getDocument({ data })`. États `.data-loading` (aucun spinner plein écran)
  / `.data-error` + bouton réessayer (conventions app). Object URL interne
  révoqué au démontage.
- **Recherche/surlignage** : par page, paresseux — `getTextContent()` mis en
  cache ; matching insensible à la casse **et aux accents** (NFD + retrait des
  diacritiques des deux côtés, cohérent avec le matching Meili) ; rectangles
  calculés depuis les transforms des items → divs absolues `.ged-hl` (fond
  `--hub-color-highlight-bg`) sur le texte trouvé ; occurrence courante
  `.ged-hl--current` (liseré `--hub-color-primary`). Après le premier rendu de
  page, le scan des pages suivantes continue en tâche de fond pour alimenter
  le compteur global.
- **Navigation** : compteur « n / total » ; ‹ › passe à l'occurrence
  précédente/suivante (change de page + scroll vers le rectangle) ; ouverture
  sur la première occurrence (saut direct à sa page). Cap de scan à définir
  par le builder (ex. 200 pages → compteur « n / 200+ ») si constat de coût.
- **Contrôles** : ‹ page / total ›, zoom − / reset (fit-width) / +, borne
  50–300 % ; télécharger (réutilise `useDocumentActions.download`) ; fermer.
  Échap = fermer.
- **Rendu** : canvas à devicePixelRatio ; re-render uniquement sur changement
  de page / zoom / resize (ResizeObserver, fit-width par défaut) ; pas de
  boucle de re-render, pas d'animation.
- **Sans terme (liste documents) ou doc sans texte** : viewer sans couche de
  surlignage ; PDF scanné : viewer sans couche (le fetch rend l'image scan).

### 5.4 Front — intégration vue

- `DocumentsTable.jsx` : action œil en première position des actions, pour
  les lignes dont le `filename` finit par `.pdf` (insensible casse, cf. §4) ;
  `onView(doc)` ; tooltip « Visualiser » ; `aria-label` explicite.
- `DocumentsView.jsx` : état `viewerDoc` ; disponible en mode recherche **et**
  liste ; le viewer reçoit `query = q` (terme courant) en mode recherche, `null`
  en mode liste. Layout split par classe `ged-viewer-split` dans
  `src/styles/index.css` (grid `minmax(0, 1fr) minmax(340px, 44%)`, empilement
  sous 820 px) — layout only, tokens HUBCSS, préfixe `ged-` (convention app).
- **Snippet dans les résultats** : sous le titre du document, texte muted
  court. Rendu sûr : escape HTML de la chaîne puis split sur
  `<mark>`/`</mark>` → nœuds React `<mark className="hub-highlight-mark">`
  (classe HUBCSS existante, token `--hub-color-highlight-bg`, dark auto). Pas
  de `dangerouslySetInnerHTML`.
- Mobile : viewer rendu après la liste ; ancre/scroll au premier rendu, sans
  animation.

### 5.5 Styles

Nouvelles classes `ged-viewer*`, `ged-hl`, `ged-hl--current`,
`ged-viewer-split` dans `src/styles/index.css`, **uniquement** des tokens /
variables HUBCSS (aucun hex, dark mode automatique). `npm run lint:classes`
vert ; pas de nouveau système de nommage.

## 6. Vérification (ordre)

1. **Spike Meili réel d'abord** (§5.1) : compose dev up, `curl` sur
   `POST /indexes/documents/search` avec le body candidat → tranche mapping
   direct vs repli SQL, et ajuste la valeur du crop (mots). Consigné en
   commentaire du handler.
2. `make test` — suite cargo étendue (wiremock asserte le corps de requête
   Meili ; gardes inchangées).
3. `make lint-classes` (+ `verify-ui` Playwright si couverture viewer).
4. Cycle Docker `verify-feature` : upload d'un PDF natif de test, recherche
   sur un terme du PDF, snippets visibles, ouverture viewer, surlignages et
   navigation occurrences, zoom/pages, console navigateur **sans violation
   CSP**, mode dégradé non bloquant, logs api/worker relus.
5. `verification-before-completion` avant toute déclaration de fin.

## 7. Ce qui reste au builder

- Micro-copy des tooltips/aria (le crop 30 mots est posé, ajustable au spike).
- Champ mime : **tranché** (extension `.pdf` + garde `Content-Type`, cf. §4).
- Cap de scan des pages (5.3) si PDF volumineux.
- Repli `disableWorker` uniquement si CSP bloquante constatée (5.2).
- Épaisseurs/espacements fins des overlays (tokens espacements HUBCSS).

## 8. Limites connues (acceptées phase 1)

- PDF entier bufferisé en mémoire au chargement (fetch blob) — OK pour des
  documents de GED (contrats, bulletins) ; pas de streaming Range en phase 1.
- Scans : ouverture sans surlignage (phase 2 = approche B si besoin).
- Si Meili matche une variante (OCR approximatif sur doc natif, faute de
  frappe), le viewer peut ne pas retrouver l'occurrence exacte — le snippet
  reste la trace du match.

## 9. Release

Merge sérialisé sous lock (`agent-isolation-git` étape 4, lock tenu sur toute
la durée) + `release-on-main` : bump **0.8.0** (minor — feature) + CHANGELOG
technique ; push différé à rejouer si le réseau est absent (worktree créé
offline le 27/11/2026).
