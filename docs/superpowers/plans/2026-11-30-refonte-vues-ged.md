# Refonte vues GED — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rendre les 3 vues GED plus lisibles : modale d'édition 2 colonnes, tableau avec colonne Métadonnées dédiée + indicateur IA discret + actions sur une ligne en mode viewer, types de documents triés alphabétiquement avec compteur de champs IA cliquable.

**Architecture:** Frontend React (3 composants + CSS applicatif), backend Rust (1 clause ORDER BY). Aucune migration DB. Le dirty-tracking du PUT document et la sémantique API restent inchangés.

**Tech Stack:** React 18 + TanStack Query 5 + Vite, Rust Axum + sqlx/PostgreSQL, HUBCSS (`--hub-*` tokens), Lucide React.

**Spec:** `docs/superpowers/specs/2026-11-30-refonte-vues-ged-design.md` (approuvé le 30/11/2026).

## Global Constraints

- Tokens `--hub-*` uniquement (aucun hex/rgba en dur, aucun override dark manuel — dark auto).
- Classes existantes : `hub-*` (socle) + `ged-*` (`frontend/src/styles/index.css`) ; ne pas renommer l'existant ; pas de préfixe `hub-` nouveau.
- Aucune animation nouvelle (masquage de colonnes en CSS pur ; le dot IA est un span statique).
- Dirty-tracking PUT documents inchangé ; sémantique API types inchangée (`sort_order` reste accepté par POST/PUT).
- Icônes Lucide React (`hub-icon`) ; le dot IA est un span CSS, pas une icône.
- Assets hachés Vite (ne rien nommer en fixe) ; ne pas toucher aux règles nginx de cache.
- Backend : `make test-docker` = commande canonique des tests Rust de l'app.

## Review Focus

1. **Édition d'un type existant** → `sort_order` ne doit jamais être réécrit (le backend fait `unwrap_or(0)` : absent = 0). Vérif : Task 4 étape 5 + Task 5 étape 4 (PUT puis GET → valeur inchangée).
2. **Viewer fermé / écran étroit (< 820 px)** → Rétention et Indexation doivent réapparaître quand le split s'empile. Vérif : CSS Task 2 restreint à `min-width: 821px`, contrôle visuel Task 5.
3. **Document IA sans libellé de type** → pas de dot si `type_libelle` est vide (même condition que l'ancien `Bot` : `aiSuggested && type_libelle`). Vérif : Task 2 étape 3 (condition identique) + Task 5 visuel.
4. **`initialSection="metadata"`** (clic « Modifier » depuis le panneau viewer) → le scroll/focus vers Métadonnées fonctionne dans le layout 2 colonnes ET en 1 colonne (< 640 px). Vérif : Task 3 étape 3 + Task 5 visuel.
5. **Tooltip des chips** → la suppression de l'étincelle ne doit pas casser l'infobulle portalée (valeur au survol/focus, clippée sinon). Vérif : Task 2 étape 4 (aucun changement au mécanisme `useLayoutEffect`/`createPortal`).

---

### Task 1: Backend — tri alphabétique des types de documents

**Files:**
- Modify: `backend/src/routes/document_types.rs:355-365` (clause ORDER BY + commentaire)
- Modify: `backend/tests/test_document_types.rs` (assertions d'ordre du seed : en-tête l. 8-9/34, attentes l. 62-65, message l. 88, assertions l. 108-120)
- Modify: `docs/API.md:991` (phrase de tri)

**Interfaces:**
- Produces: `GET /api/document-types` retourne `actif DESC, lower(libelle) ASC, code ASC`. Toutes les vues front (selects, badges filtres, liste admin) héritent sans changement de code.

- [ ] **Step 1: Adapter le test d'ordre à la nouvelle spec (rouge)**

Dans `backend/tests/test_document_types.rs`, réécrire les attentes d'ordre du seed : au lieu de `sort_order 1..14`, l'ordre attendu est `lower(libelle) ASC` (calculer l'attendu en triant les libellés seedés dans le test, comparer la liste retournée) ; mettre à jour le message d'échec (l. 88) et les commentaires (l. 8-9, 34, 62-65). Ajouter une assertion ciblée : deux types créés par le test avec `sort_order` inversé volontairement (ex. « aaa » avec sort_order 99, « zzz » avec sort_order 1) apparaissent dans l'ordre alphabétique — prouve que `sort_order` n'influence plus l'ordre.

- [ ] **Step 2: Vérifier le rouge**

Run: `make test-docker`
Expected: FAIL sur les assertions d'ordre de `test_document_types.rs`.

- [ ] **Step 3: Changer le ORDER BY**

Dans `document_types.rs` (l. 365) : `ORDER BY actif DESC, lower(libelle) ASC, code ASC`. Mettre à jour le commentaire (l. 355-357 : tri alphabétique demandé par le design 2026-11-30, `sort_order` conservé en base mais ignoré par le tri).

- [ ] **Step 4: Vérifier le vert**

Run: `make test-docker`
Expected: PASS (tous les tests backend).

- [ ] **Step 5: Mettre à jour la doc API**

`docs/API.md:991` : remplacer « trié `actif DESC, sort_order ASC, code ASC` » par « trié `actif DESC, lower(libelle) ASC, code ASC` ».

- [ ] **Step 6: Commit**

```bash
git add backend/src/routes/document_types.rs backend/tests/test_document_types.rs docs/API.md
git commit -m "feat(types): tri alphabetique par libelle (sort_order ignore)"
```

---

### Task 2: Tableau documents — colonne Métadonnées, dot IA, actions nowrap

**Files:**
- Modify: `frontend/src/components/DocumentsTable.jsx` (thead l. 342-350, cellule Type l. 413-465, cellule Actions l. 540-564)
- Modify: `frontend/src/components/MetaChips.jsx` (import l. 3, prop `isAi` l. 41/126, rendu l. 85, commentaire l. 15-18)
- Modify: `frontend/src/styles/index.css` (autour de `.ged-type-cell` l. 200 et `.ged-viewer-split` l. 299)

**Interfaces:**
- Consumes: rien de nouveau.
- Produces: `MetaChips` sans prop d'affichage IA (signature publique `{ doc, types }` inchangée) ; classes CSS `.ged-type-line`, `.ged-ia-dot`, `.ged-col-meta`, `.ged-col-retention`, `.ged-col-indexation`, `.ged-col-actions` utilisées par Task 5 (vérification visuelle).

- [ ] **Step 1: Nouvelle colonne « Métadonnées »**

Dans `DocumentsTable.jsx` : `<th>Métadonnées</th>` après Type ; nouvelle `<td className="ged-col-meta"><MetaChips doc={doc} types={types} /></td>` après la cellule Type ; retirer `<MetaChips … />` de la cellule Type (l. 463). Le badge pulsant IA live (`.ged-ai-work`, l. 455-462) RESTE dans la colonne Type (état de travail transitoire).

- [ ] **Step 2: Dot IA à la place de l'icône Bot**

Remplacer les 2 rendus `<Bot size={14} … />` (l. 437, 451) par un wrapper `<span className="ged-type-line">` autour du badge, suivi du dot conditionnel `<span className="ged-ia-dot" title="Type suggéré par l'IA" />` — même condition que l'ancien `Bot` (`doc.aiSuggested && doc.type_libelle` ; pour la branche `phase`, `doc.aiSuggested` seul, cf. commentaire l. 425-428). Retirer l'import `Bot` si devenu inutilisé.

- [ ] **Step 3: MetaChips sans étincelle**

Dans `MetaChips.jsx` : retirer l'import `Sparkles` (l. 3), le rendu `{isAi && <Sparkles …/>}` (l. 85), la prop `isAi` et son calcul `aiKeys` (l. 113-115, 126) ; mettre à jour le commentaire d'en-tête (l. 15-18 : les clés IA se lisent via le dot du badge type et le panneau viewer). NE PAS toucher au mécanisme tooltip (`useLayoutEffect` + `createPortal`, l. 47-99).

- [ ] **Step 4: CSS — dot, nowrap actions, masquage viewer**

Dans `index.css` :
- `.ged-type-line { display: inline-flex; align-items: center; gap: 6px; }` et `.ged-ia-dot { width: 7px; height: 7px; border-radius: var(--radius-hub-full); background: var(--hub-color-primary); flex: none; }`
- `.ged-col-actions { white-space: nowrap; width: 1%; }` (th + td) — les 3 boutons (Download, Pencil, menu « … », l. 540-564) restent sur une ligne, la colonne Document absorbe la compression.
- Masquage dégradable, actif seulement en split large (l'empilement < 820 px garde toutes les colonnes) :
  ```css
  @media (min-width: 821px) {
    .ged-viewer-split .ged-col-retention,
    .ged-viewer-split .ged-col-indexation { display: none; }
  }
  ```
  (`.ged-viewer-split` n'existe que dans `DocumentsView` — `DeadlinesView` non affecté.)

- [ ] **Step 5: Build + lint classes**

Run: `cd frontend && npm run build && npm run lint:classes`
Expected: build OK, aucune classe fantôme signalée.

- [ ] **Step 6: Commit**

```bash
git add frontend/src/components/DocumentsTable.jsx frontend/src/components/MetaChips.jsx frontend/src/styles/index.css
git commit -m "feat(documents): colonne metadonnees dediee, dot IA discret, actions nowrap en viewer"
```

---

### Task 3: Modale d'édition — hub-modal--lg, 2 colonnes, sections titrées

**Files:**
- Modify: `frontend/src/components/DocumentEditDialog.jsx` (l. 284 `hub-modal` → variante ; l. 293-590 réagencement du body, logique/états inchangés)
- Modify: `frontend/src/styles/index.css` (grille + titres de section)

**Interfaces:**
- Consumes: tout l'existant du composant (états, `metadataSectionRef`, `PersonSearchField`, dirty-tracking l. 240-279).
- Produces: classes `.ged-modal-grid`, `.ged-modal-col`, `.ged-sec-title` (Task 5 : vérification visuelle light/dark).

- [ ] **Step 1: Grille responsive**

Dans `index.css` :
- `.ged-modal-grid { display: grid; grid-template-columns: 1fr 1fr; gap: var(--hub-space-4) var(--hub-space-5); }`
- `.ged-modal-grid .ged-modal-col { min-width: 0; }`
- `.ged-modal-grid .ged-modal-full { grid-column: 1 / -1; }`
- `.ged-sec-title { font-size: var(--hub-font-size-xs); font-weight: var(--hub-font-weight-semibold); color: var(--hub-color-muted); border-bottom: 1px solid var(--hub-color-border); padding-bottom: var(--hub-space-1); margin-bottom: var(--hub-space-2); }`
- `@media (max-width: 640px) { .ged-modal-grid { grid-template-columns: 1fr; } }`

- [ ] **Step 2: Réagencer le body (aucune logique changée)**

Dans `DocumentEditDialog.jsx` : `className="hub-modal hub-modal--lg"` (l. 284) ; body en `<div className="ged-modal-grid">` :
- Colonne gauche `ged-modal-col` — titre de section « Document » puis : Titre* (l. 300-312), Identité liée (l. 314-365), Type de document + `coherenceWarning` (l. 367-386).
- Colonne droite `ged-modal-col` — titre « Dates & cycle de vie » puis : grille dates début/échéance (l. 388-397), Statut, Fin de conservation.
- Pleine largeur `ged-modal-full` — section « Métadonnées » (conserver `ref={metadataSectionRef}`), section « Notes », puis sections conditionnelles actuelles (versions, partages FileTransfert) telles quelles.

- [ ] **Step 3: « Prolonger d'un an » compact**

Dans la section purge : même bouton mais `hub-button--sm`, libellé « +1 an », `title="Prolonger d'un an"`, posé en `inline-flex` collé à l'input date (même handler `plusOneYearISO()` + `retentionDirty` — ne rien changer à la logique).

- [ ] **Step 4: Vérifier metadataSectionRef + build**

`initialSection="metadata"` doit toujours scroller/focus la section Métadonnées (ref déplacée avec le bloc). Run: `cd frontend && npm run build && npm run lint:classes`
Expected: build OK, lint OK.

- [ ] **Step 5: Commit**

```bash
git add frontend/src/components/DocumentEditDialog.jsx frontend/src/styles/index.css
git commit -m "feat(documents): modale d'edition large 2 colonnes, sections titre, +1 an compact"
```

---

### Task 4: TypesPanel — colonne Champs IA cliquable, retrait Ordre, sort_order préservé

**Files:**
- Modify: `frontend/src/components/AdminView.jsx` (TypeForm l. 65-265 : state l. 69, body l. 103-109, champ Ordre l. 159-167 ; TypesPanel l. 269-404 : thead l. 316-323, lignes l. 326-363, mount TypeForm l. 375-380)

**Interfaces:**
- Consumes: `GET /api/document-types` (Task 1 pour l'ordre alpha ; `meta_schema` déjà exposé).
- Produces: `TypeForm` reçoit `{ type, onClose, focusSchema }` ; `TypesPanel` ouvre `setFormState({ type, focusSchema: true })` depuis le compteur.

- [ ] **Step 1: TypeForm — retrait du champ Ordre, sort_order préservé**

Supprimer le state `sortOrder` (l. 69) et le champ « Ordre d'affichage » (l. 159-167). Dans le body du submit (l. 103-109) : `sort_order: type?.sort_order ?? 0` — **valeur stockée renvoyée telle quelle au PUT** (le backend fait `unwrap_or(0)` : ne jamais omettre le champ à l'édition), `0` à la création. Mettre un commentaire citant le design (piège `unwrap_or(0)`).

- [ ] **Step 2: TypeForm — focus sur les champs suggérés**

Ajouter prop `focusSchema` : quand vrai, focus automatique du premier input clé de la section « Champs suggérés » au montage (`useEffect` + ref sur le bloc ; l'`autoFocus` du Libellé (l. 136) ne se met que si `!focusSchema`).

- [ ] **Step 3: TypesPanel — colonne « Champs IA » cliquable**

Remplacer th « Ordre » (l. 320) et td `{type.sort_order}` (l. 331) par th « Champs IA » et td : bouton-badge `<button type="button" className="hub-badge ged-badge-muted" title="Voir/éditer les champs suggérés" onClick={() => setFormState({ type, focusSchema: true })}>{n} champ{n > 1 ? 's' : ''}</button>` avec `n = Array.isArray(type.meta_schema) ? type.meta_schema.length : 0` (« 0 champ » inclus — jamais de « — »). Le compteur reste cliquable aussi sur les types désactivés (formulaire en lecture fonctionnelle).

- [ ] **Step 4: Build + lint**

Run: `cd frontend && npm run build && npm run lint:classes`
Expected: build OK, lint OK.

- [ ] **Step 5: Vérifier sort_order non réécrit**

Requête manuelle (curl ou UI) : PUT d'un type existant sans toucher l'ordre → `GET /api/document-types` montre `sort_order` inchangé pour ce type.

- [ ] **Step 6: Commit**

```bash
git add frontend/src/components/AdminView.jsx
git commit -m "feat(admin): colonne Champs IA cliquable, retrait Ordre, sort_order preserve"
```

---

### Task 5: Vérification complète (verify-feature)

**Files:**
- Aucun fichier (cycle de vérification Docker/make + revue visuelle).

- [ ] **Step 1: Tests backend complets**

Run: `make test-docker`
Expected: PASS (y compris le tri alpha de Task 1).

- [ ] **Step 2: Reconstruire et démarrer**

Run: `make build && make up && make health`
Expected: health OK (5002 selon .env, cf. `make health-detailed`).

- [ ] **Step 3: Exercer l'API**

Run: `curl -s http://localhost:$(grep APP_API_PORT .env | cut -d= -f2)/api/document-types -H "Authorization: Bearer $(…)"` (token admin du .env) — vérifier l'ordre alphabétique par libellé, actifs d'abord. Alternative : `make logs-api` sans erreur après les étapes UI.

- [ ] **Step 4: Revue visuelle des 3 écrans (light + dark)**

Dans l'app (rôle manager/admin) : 1) modale d'édition d'un document IA (2 colonnes, +1 an compact, scroll métadonnées depuis le panneau viewer) ; 2) tableau Documents avec viewer ouvert (actions sur une ligne, Rétention/Indexation masquées), viewer fermé (colonnes revenues), fenêtre < 820 px (colonnes revenues) ; 3) Admin/Types (tri alpha, compteur cliquable y compris « 0 champ », édition d'un type → `sort_order` inchangé via GET). Vérifier le tooltip d'un chip et du dot.

- [ ] **Step 5: Logs + smoke UI**

Run: `make logs-api` (aucune erreur runtime) puis `make lint-classes` et, si Playwright disponible, `make verify-ui APP=./frontend`.
Expected: aucune erreur, classes résolues.

- [ ] **Step 6: Commit final (si ajustements)**

```bash
git add -A && git commit -m "fix(ged): ajustements apres verification complete"
```
