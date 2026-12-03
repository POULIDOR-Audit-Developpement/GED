# Modale de dépôt split-view — plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal :** refondre la modale de dépôt en vue 2 colonnes avec l'habillage de l'exemple
validé (header/cartes/tooltip/badge/état vide/résumé pied/responsive) — front only.

**Architecture :** CSS local `ged-upload-*` (tokens) + restructuration JSX de
`DocumentUpload.jsx` ; logique (état, sous-lots, doublons, miroir `type_ids`) inchangée.

**Tech Stack :** React + Vite, tokens HUBCSS, lib `format.js` (v0.26.0).

**Spec :** `docs/superpowers/specs/2026-12-03-modale-depot-splitview-design.md` (validée
par maquette interactive le 2026-12-03 : scope=complet, dates=natif, préfixe=non).

## Global Constraints

- Tokens uniquement, classes `ged-upload-*` locales (convention `ged-`), pas de `hub-` nouveau.
- Immutabilité, clés `${name}:${size}`, FormData/`type_ids`/sous-lots intouchés.
- A11y : labels `htmlFor`/`id` conservés, tooltip focusable, `type="button"` partout,
  aria-labels existants conservés.
- Dates : inputs natifs `type=date` (décision utilisateur), chips déplacées en ligne de label.
- Pas de préfixe de lot, pas de simulation rapide, pas de toast (décisions utilisateur).

## Review Focus

1. **Mode version/avenant** (`parentDocument`) : titre dédié + note d'intro conservés,
   layout split-view identique aux autres modes.
2. **Responsive < 780px** : 1 colonne, la bordure gauche→bas, aucune perte de champ.
3. **Tags de type** : « Type spécifique » ssi override explicite (liseré primaire) ;
   « Lot : {libellé} » ssi type global actif ; « Non typé » sinon — cohérent avec
   l'envoi `type_ids` (miroir v0.26.0).
4. **Tooltip** : visible au survol ET au focus clavier, ne casse pas le layout du label.
5. **Classes mortes** : `ged-file-badge--*`, `ged-upload-file-line`, `ged-upload-queue-head`
   (v0.26) supprimées d'`index.css` ssi plus référencées (grep JSX avant suppression).

---

### Task 1 : CSS split-view — classes `ged-upload-*` + responsive

**Files:**
- Modify: `frontend/src/styles/index.css` (bloc dépôt existant, après `.ged-date-shortcuts`)

**Interfaces:**
- Produces (consommés par Task 2) : `.ged-upload-modal` (max-width 960px),
  `.ged-upload-header-icon`, `.ged-upload-subtitle`, `.ged-upload-grid`,
  `.ged-upload-col-files`, `.ged-upload-col-meta`, `.ged-upload-queue-pill`,
  `.ged-upload-queue-clear`, `.ged-upload-empty`, `.ged-upload-file-card`(+`--override`),
  `.ged-upload-file-ext`(+`--pdf|--doc|--xls|--image|--autre`), `.ged-upload-file-name`,
  `.ged-upload-file-meta`, `.ged-upload-file-tag`(+`--custom`), `.ged-upload-file-select`,
  `.ged-upload-file-remove`, `.ged-upload-label-row`, `.ged-upload-tip`,
  `.ged-upload-tip-content`, `.ged-upload-helper`, `.ged-upload-date-chip`,
  `.ged-upload-footer-summary`.

- [ ] **Step 1 : CSS** — palette strictement tokens (`--hub-color-*-soft` / pleins /
  `--hub-color-surface-muted`, `--radius-hub*`, `--hub-space-*`, `--hub-font-size-*`) ;
  media query `@media (max-width: 780px)` : `.ged-upload-grid` 1 colonne,
  `.ged-upload-col-files` bordure bas (plus de bordure droite). Tooltip : hover + focus
  (`:focus-within`), aucune animation. Supprimer les classes v0.26 mortes APRÈS grep
  (Step 3).

- [ ] **Step 2 : vérifier**

```bash
cd frontend && npm run lint:classes 2>&1 | tail -1 && npm run build 2>&1 | tail -1
```
  Expected : 0 classe fantôme, build vert.

- [ ] **Step 3 : grep classes mortes** — `grep -rn "ged-file-badge--\|ged-upload-file-line\|ged-upload-queue-head" frontend/src --include="*.jsx"`
  : si vide → supprimer ces blocs d'`index.css` (et `.ged-upload-file-name` reste).
  Re-vérifier build.

- [ ] **Step 4 : Commit** — `git add frontend/src/styles/index.css && git commit -m "feat(ui): styles split-view depot — cartes fichier, pilule file, tooltip, responsive"`

### Task 2 : JSX split-view — restructuration de `DocumentUpload.jsx`

**Files:**
- Modify: `frontend/src/components/DocumentUpload.jsx` (structure complète du return ;
  logique/état au-dessus intacts)

**Interfaces:**
- Consumes : classes Task 1 ; `extensionFamily`/`extensionLabel`/`formatBytes` (v0.26) ;
  états existants (`files`, `fileTypes`, `typeId`, `selectedIdentity`, `uploading`,
  `parentDocument`, `allowedTypes`, `totalBytes`, `clearFiles`).
- Produces : rien de nouveau (même contrat props/callbacks ; `onClose` porté aussi par ✕).

- [ ] **Step 1 : header** — badge icône (FileUp, carré `primary-soft`), groupe titre
  (titre existant version/avenant conservé) + `.ged-upload-subtitle` « Importation
  unitaire ou par lot (jusqu'à {MAX_FILES} fichiers • {sizeLabel} max/fichier) »,
  bouton ✕ (`hub-icon-button`, X Lucide, `aria-label="Fermer"`, `disabled={uploading}`,
  `onClick={onClose}`) — remplace le header actuel. La note d'intro version/avenant
  reste en tête de `hub-modal-body`.

- [ ] **Step 2 : grille 2 colonnes** — `.ged-upload-grid` dans `hub-modal-body` :
  - **Gauche** `.ged-upload-col-files` : dropzone existante (texte compact : « Glissez
    vos fichiers ici ou parcourir » + hint limites), file d'attente TOUJOURS rendue :
    `.ged-upload-queue-head` (v0.26) avec pilule `.ged-upload-queue-pill` « N fichier(s) »
    + volume `formatBytes(totalBytes)` + `.ged-upload-queue-clear` « Tout vider » ;
    si `files.length === 0` → `.ged-upload-empty` (« Aucun document dans la file » +
    « Déposez des fichiers ci-dessus. ») ; sinon cartes `.ged-upload-file-card` :
    `.ged-upload-file-ext--{famille}` (label `extensionLabel`, `--autre` si vide),
    `.ged-upload-file-name` (title), `.ged-upload-file-meta` (volume • tag :
    override explicite → « Type spécifique » `.ged-upload-file-tag--custom` + carte
    `--override` ; sinon typeId actif → « Lot : {libellé de typeId} » ; sinon
    « Non typé »), select compact `.ged-upload-file-select` (options inchangées),
    `.ged-upload-file-remove` (X). Recherche `fileTypes[fileKey] || typeId || null`
    et libellé global via `allowedTypes.find((t) => t.id === typeId)?.libelle`.
  - **Droite** `.ged-upload-col-meta` : Identité (label-row : label + tooltip
    `.ged-upload-tip` tabindex 0 aria-label « Aide : identité liée » contenu = « Laissez
    vide = Document général (accessible à tous). Tapez au moins 2 caractères pour
    chercher une identité. » + badge état `hub-badge` neutre « Document général » /
    `hub-badge-success` `{KIND_LABELS[kind]}` ; PersonSearchField/carte identité
    inchangés, les 2 paragraphes verbeux supprimés) ; Type par défaut (label-row +
    helper « Appliqué aux fichiers non typés », label sans parenthèses) ; Titre
    mono-fichier (inchangé, déplacé ici) ; dates (inputs natifs inchangés, chips
    `.ged-upload-date-chip` DANS la label-row à droite, mêmes handlers) ; Notes
    (« Notes / Observations »).

- [ ] **Step 3 : pied** — `.ged-upload-footer-summary` à gauche du footer (avant les
  boutons, alerte doublons inchangée au-dessus) : `files.length === 0` → « Sélectionnez
  au moins un document à déposer » ; sinon « Prêt : **N document(s)** » + badge neutre
  « Dépôt général » ou `hub-badge-success` « Lié à {nom} ». `.ged-upload-modal` ajouté
  sur le `hub-modal` div. Barre de progression inchangée (fin de body).

- [ ] **Step 4 : vérifier**

```bash
cd frontend && npm run lint:classes 2>&1 | tail -1 && npm run build 2>&1 | tail -1 && node --input-type=module -e "import { extensionFamily, extensionLabel, formatBytes, plusOneYearISO } from './src/lib/format.js'; console.assert(extensionLabel('.env')===''&&extensionFamily('.DS_Store')==='autre'); console.assert(plusOneYearISO('2024-02-29')==='2025-02-28'); console.log('OK suite');"
```
  Expected : 0 fantôme, build vert, `OK suite`.

- [ ] **Step 5 : Commit** — `git add frontend/src/components/DocumentUpload.jsx && git commit -m "feat(ui): modale depot split-view — 2 colonnes, cartes fichier, tooltip identite, resume pied"`

### Task 3 : Recette + release

**Files:** aucun (vérification + release)

- [ ] **Step 1 : recette statique complète** (lint + build + suite node).
- [ ] **Step 2 : revue de branche** (subagent contexte frais, modèle le plus capable
  disponible — code-reviewer.md, Review Focus du plan verbatim).
- [ ] **Step 3 : fixes éventuels** (une passe, RED→GREEN si testable).
- [ ] **Step 4 : merge sérialisé sous lock** (agent-isolation étape 4) + `release-on-main`
  (bump minor 0.26.0 → 0.27.0 + CHANGELOG technique + patchnote SI demandé) + push.
- [ ] **Step 5 : recette prod** — `make build && make up && make health` (0.27.0),
  bundle servi contient les classes `ged-upload-*`, cache tiers intacts ; validation
  visuelle utilisateur (SSO inaccessible au headless — cf. v0.26.0).
- [ ] **Step 6 : cleanup** — registre merged, `parc-isolate --cleanup feat/depot-split-view`.
