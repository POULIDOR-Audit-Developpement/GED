# Modale de dépôt — 3 améliorations ergonomiques : plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal :** badges d'extension + « Non typé » dans la file d'attente de dépôt, en-tête de
file (compteur, volume, Tout vider), raccourcis dates « Aujourd'hui » / « +1 an ».

**Architecture :** helpers purs dans `frontend/src/lib/format.js` (testables via node),
styles tokens dans `frontend/src/styles/index.css` (motif `.ged-badge-muted` existant),
JSX localisé dans `frontend/src/components/DocumentUpload.jsx`. Zéro changement hook/backend.

**Tech Stack :** React 19 + Vite, CSS tokens HUBCSS (`--hub-color-*-soft`), lib `format.js`.

**Spec :** `docs/superpowers/specs/2026-12-02-modale-depot-ergonomie-design.md` (approuvée le 2026-12-02).

## Global Constraints

- Tokens uniquement : `--hub-color-{danger,primary,success,accent,warning}` + `-*-soft` —
  **aucun hex en dur**, pas d'override dark manuel (vérifié présents dans
  `frontend/public/design-system/current/global.css`).
- Convention classes : préfixe `ged-` (app), base badge = `hub-badge` + variante locale
  (motif prouvé de `.ged-badge-muted`, qui surcharge `hub-badge` car `index.css` est
  chargé après `global.css`).
- Immutabilité (spread/filter), clés de liste stables `${name}:${size}` inchangées.
- FormData/contrat HTTP intouchés : `type_ids`, `date_debut`, `date_fin` inchangés.
- Pas de nouvelle dépendance, pas de test runner (parc : UI → vérif via build + lint +
  cycle Docker, cf. spec §contraintes) ; boutons toujours `type="button"`.
- `MAX_FILES`/`MAX_BATCH_*`/dropzone/drag&drop : non touchés.

## Review Focus

1. **Fichier sans extension** (`Makefile`, `.DS_Store`) → pas de badge extension rendu,
   famille `autre` ; badge « Non typé » possible. → check DOM Task 5.
2. **Extension capitalisée** (`.PDF`, `.Xlsx`) → même famille que minuscule
   (lowercase avant lookup). → assertions node Task 1.
3. **29 février** → `plusOneYearISO('2024-02-29') === '2025-02-28'` (jamais 01/03).
   → assertion node Task 1.
4. **« Tout vider » pendant l'upload** → bouton désactivé ; après clic, `files` ET
   `fileTypes` vides (aucun override résiduel). → check DOM Task 5.
5. **Modale version/avenant** (`parentDocument` avec type pré-sélectionné) → aucun
   fichier « Non typé » tant que le type global s'applique. → check DOM Task 5.

---

### Task 1 : Helpers purs — `plusOneYearISO`, `extensionFamily`, `extensionLabel`

**Files:**
- Modify: `frontend/src/lib/format.js` (après `todayISO()`, ligne ~47)

**Interfaces:**
- Produces (consommés par Tasks 3-4) :
  - `plusOneYearISO(dateISO: string | null | undefined): string` — `null`/absent → base
    = `todayISO()` ; +1 an calendaire, clamp `29/02 → 28/02`.
  - `extensionFamily(filename: string): 'pdf' | 'doc' | 'xls' | 'image' | 'autre'`
  - `extensionLabel(filename: string): string` — extension en majuscules, `''` si le
    nom ne contient aucun point.

- [ ] **Step 1 : ajouter les 3 helpers dans `format.js`** (signature exacte ci-dessus).
  Mapping familles (lowercase) : `pdf: ['pdf']` ; `doc: ['doc','docx','odt','rtf']` ;
  `xls: ['xls','xlsx','csv','ods']` ; `image: ['jpg','jpeg','png','webp','gif']` ;
  tout le reste → `'autre'`. `extensionLabel` : `''` si pas de point dans le nom.
  Algorithme `plusOneYearISO` : parser `YYYY-MM-DD`, `new Date(y+1, m-1, d)` ; si
  `getMonth() !== m-1` (overflow 29/02) → `setDate(0)` (clamp dernier jour du mois) ;
  resérialiser en `YYYY-MM-DD` (même style que `todayISO`).

- [ ] **Step 2 : vérifier par assertions node** (aucune dépendance, format.js est ESM pur)

```bash
cd frontend && node --input-type=module -e "
import { plusOneYearISO, extensionFamily, extensionLabel, todayISO } from './src/lib/format.js';
console.assert(plusOneYearISO('2024-02-29') === '2025-02-28', 'clamp 29/02');
console.assert(plusOneYearISO('2026-12-02') === '2027-12-02', 'même jour');
console.assert(plusOneYearISO(null) === plusOneYearISO(todayISO()), 'null → base aujourd hui (ruling ledger : la BASE défaut à aujourd hui, pas le résultat)');
console.assert(extensionFamily('a.PDF') === 'pdf', 'case insensible');
console.assert(extensionFamily('b.xlsx') === 'xls', 'xlsx');
console.assert(extensionFamily('c.png') === 'image', 'png');
console.assert(extensionFamily('Makefile') === 'autre', 'sans extension');
console.assert(extensionLabel('r.pdf') === 'PDF' && extensionLabel('Makefile') === '', 'labels');
console.log('OK helpers');
"
```
  Expected : `OK helpers` (tout sinon = assert qui bipe).

- [ ] **Step 3 : Commit**

```bash
git add frontend/src/lib/format.js
git commit -m "feat(ui): helpers depot — plusOneYearISO + familles d'extension (format.js)"
```

### Task 2 : Setup npm du worktree + styles CSS (badges, en-tête, raccourcis)

**Files:**
- Modify: `frontend/src/styles/index.css` (bloc badges, après `.ged-badge-muted`, ligne ~68)

**Interfaces:**
- Produces (consommés par Tasks 3-4) :
  - `.ged-file-badge--pdf|--doc|--xls|--image` (fond `--*-soft`, texte `--*` plein) ;
    variante neutre = `.ged-badge-muted` EXISTANTE (réutilisée, pas de nouvelle classe).
  - `.ged-upload-queue-head` (flex space-between), `.ged-upload-file-line`
    (flex wrap, minWidth 0), `.ged-date-shortcuts` (marge haute, flex).

- [ ] **Step 1 : setup npm une fois** — le worktree n'a ni `node_modules` ni le symlink
  `socle` (gitignored, cible `../../HUBsocle` vue du checkout principal) :

```bash
ln -s /home/kkleskk/MyCOMPANY/HUB_stack/POULIDOR/HUBsocle socle
cd frontend && npm ci && cd ..
```
  Expected : install sans erreur (`file:../socle/frontend` résout via le symlink).

- [ ] **Step 2 : ajouter les classes dans `index.css`** (motif `.ged-badge-muted` :
  une seule classe CSS qui surcharge `hub-badge`, commentaires paires token/fonction) :

```css
/* Badges d'extension de la file d'attente de dépôt (design
   2026-12-02-modale-depot-ergonomie) : variantes locales des hub-badge —
   fond token *_soft + texte token plein, dark mode automatique. Famille
   « autre » = .ged-badge-muted (neutre), « Non typé » idem. */
.ged-file-badge--pdf { background: var(--hub-color-danger-soft); color: var(--hub-color-danger); }
.ged-file-badge--doc { background: var(--hub-color-primary-soft); color: var(--hub-color-primary); }
.ged-file-badge--xls { background: var(--hub-color-success-soft); color: var(--hub-color-success); }
.ged-file-badge--image { background: var(--hub-color-accent-soft); color: var(--hub-color-accent); }

/* En-tête de la file d'attente (compteur + volume + Tout vider). */
.ged-upload-queue-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--hub-space-2);
  margin: var(--hub-space-3) 0 0;
}

/* Ligne fichier : badge extension + nom (ellipsis) + badge « Non typé ». */
.ged-upload-file-line {
  display: flex;
  align-items: center;
  gap: var(--hub-space-2);
  min-width: 0;
  flex-wrap: wrap;
}

/* Rangée de raccourcis sous un champ date (Aujourd'hui / +1 an). */
.ged-date-shortcuts {
  display: flex;
  gap: var(--hub-space-1);
  margin-top: var(--hub-space-1);
}
```

- [ ] **Step 3 : vérifier build + classes**

```bash
cd frontend && npm run lint:classes && npm run build && cd ..
```
  Expected : lint sans nouvelle classe fantôme, build vite vert.

- [ ] **Step 4 : Commit**

```bash
git add frontend/src/styles/index.css
git commit -m "feat(ui): styles depot — badges extension (tokens soft), en-tete file, raccourcis dates"
```

### Task 3 : File d'attente — en-tête (compteur, volume, Tout vider) + badges par fichier

**Files:**
- Modify: `frontend/src/components/DocumentUpload.jsx` (imports ligne ~2 ; état près de
  `removeFile` ~ligne 160 ; bloc `{files.length > 0 && (` lignes 354-405)

**Interfaces:**
- Consumes : `extensionFamily`, `extensionLabel`, `formatBytes` (Task 1-2) ;
  `.ged-upload-queue-head`, `.ged-upload-file-line`, `.ged-file-badge--*`, `.ged-badge-muted` (Task 2).
- Produces : `totalBytes` (number, useMemo), `clearFiles()` (vide `files` ET `fileTypes`),
  règle type effectif `fileTypes[key] || typeId || null` (MIROIR exact de l'envoi ligne ~254).

- [ ] **Step 1 : imports** — ajouter à la ligne d'import `format.js` existante ou créer :
  `import { extensionFamily, extensionLabel, formatBytes } from '../lib/format.js'`
  (aucun import encore présent vers format.js dans ce fichier).

- [ ] **Step 2 : état dérivé + handler** (près de `removeFile`) :

```jsx
const totalBytes = useMemo(() => files.reduce((sum, file) => sum + file.size, 0), [files])
// « Tout vider » : la file ET les overrides de type partent ensemble (immutables).
const clearFiles = () => {
  setFiles([])
  setFileTypes({})
}
```

- [ ] **Step 3 : JSX** — remplacer le bloc `{files.length > 0 && ( <ul>…</ul> )}` par
  fragment `<>` : en-tête `.ged-upload-queue-head` (compteur + `formatBytes(totalBytes)` +
  bouton « Tout vider » `hub-button hub-button-secondary hub-button--sm`,
  `disabled={uploading}`) puis la `<ul>` (margin haute réduite `var(--hub-space-2) 0 0`).
  Chaque `<li>` : première cellule = `<span className="ged-upload-file-line">` contenant
  ① badge extension si `extensionLabel(file.name) !== ''` (classe
  `hub-badge ged-file-badge--{famille}`, famille `autre` → `hub-badge ged-badge-muted`) ;
  ② le span nom existant (inchangé) dont la taille passe à `formatBytes(file.size)` ;
  ③ badge `<span className="hub-badge ged-badge-muted">Non typé</span>` ssi
  `!(fileTypes[key] || typeId)`. Le `key` reste `${file.name}:${file.size}` ; select et
  bouton de retrait inchangés.

- [ ] **Step 4 : vérifier build**

```bash
cd frontend && npm run build && cd ..
```
  Expected : build vert (aucun usage de variable non définie).

- [ ] **Step 5 : Commit**

```bash
git add frontend/src/components/DocumentUpload.jsx
git commit -m "feat(ui): file d'attente depot — en-tete compteur/volume, tout vider, badges extension + non type"
```

### Task 4 : Raccourcis dates « Aujourd'hui » / « +1 an »

**Files:**
- Modify: `frontend/src/components/DocumentUpload.jsx` (grille dates, ancrage contenu :
  `<div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr'` — après Task 3)

**Interfaces:**
- Consumes : `todayISO()`, `plusOneYearISO()` (Task 1), `.ged-date-shortcuts` (Task 2).
- Produces : rien (JSX + handlers inline).

- [ ] **Step 1 : imports** — compléter l'import Task 3 :
  `import { extensionFamily, extensionLabel, formatBytes, plusOneYearISO, todayISO } from '../lib/format.js'`.

- [ ] **Step 2 : restructurer les 2 champs de la grille** (bouton JAMAIS imbriqué dans
  un `<label>` — a11y ; `div.hub-field` + `label.hub-label[htmlFor]` + `input[id]`) :
  champ début : `htmlFor/id="depot-date-debut"`, input inchangé sinon, puis
  `.ged-date-shortcuts` avec bouton « Aujourd'hui » (`onClick={() => setDateDebut(todayISO())}`,
  `disabled={uploading}`). Champ échéance : `htmlFor/id="depot-date-fin"`, input inchangé,
  bouton « +1 an » (`onClick={() => setDateFin(plusOneYearISO(dateDebut || null))}`,
  `disabled={uploading}`, `title` = `dateDebut ? 'À partir de la date de début' : 'À partir d\'aujourd\'hui'`).
  La grille `1fr 1fr` et les `onChange` des inputs restent inchangés.

- [ ] **Step 3 : vérifier build + raccourcis**

```bash
cd frontend && npm run build && node --input-type=module -e "
import { plusOneYearISO, todayISO } from './src/lib/format.js';
console.assert(plusOneYearISO('2024-02-29') === '2025-02-28');
console.assert(plusOneYearISO(null) === plusOneYearISO(todayISO())); // ruling ledger : base défaut = aujourd hui
console.log('OK dates');
" && cd ..
```
  Expected : `OK dates`, build vert.

- [ ] **Step 4 : Commit**

```bash
git add frontend/src/components/DocumentUpload.jsx
git commit -m "feat(ui): raccourcis dates Aujourd'hui / +1 an dans la modale de depot"
```

### Task 5 : Vérification complète (verify-feature) — cycle Docker + inspection

**Files:** aucun (vérification seule)

- [ ] **Step 1 : recette statique complète**

```bash
cd frontend && npm run lint:classes && npm run build && cd ..
```

- [ ] **Step 2 : cycle Docker via l'atelier** (worktree = branche isolée ; NE PAS lancer
  `make up` brut — collision avec l'instance principale). Charger le skill parc
  `app-workshop-mover` et suivre sa procédure (projet `-p ged-am-ws` + `.workshop.env`,
  clone DB) pour booter l'app depuis CE worktree. Expected : `make health` vert
  (port atelier), logs sans erreur.

- [ ] **Step 3 : inspection navigateur** (panel navigateur OpenChamber sur l'URL atelier) :
  ouvrir la modale « Déposer », ajouter des fichiers (PDF, image, xlsx, un fichier sans
  extension) → vérifier : badges/familles, « Non typé » ssi sans type effectif,
  en-tête (compteur, volume formaté fr), « Tout vider » (vide tout, disabled pendant
  upload), « Aujourd'hui » pose la date du jour, « +1 an » échéance = début+1 an
  (sinon aujourd'hui+1 an), Review Focus 1→5. Expected : tous les checks passent,
  screenshots parlants dans la réponse finale.

- [ ] **Step 4 (fallback documenté)** : si l'atelier est indisponible, merger d'abord
  (étape 4 `agent-isolation-git`, lock + `release-on-main`) puis sur l'app principale :
  `make build && make up && make health` + inspection navigateur — le dire
  explicitement à l'utilisateur AVANT le merge dans ce cas.
