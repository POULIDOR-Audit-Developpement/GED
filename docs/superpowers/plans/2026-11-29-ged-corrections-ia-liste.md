# Plan d'implémentation — GED : corrections documents, IA v2, titre au dépôt, liste compacte, clic droit

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rendre l'identité des documents modifiable après dépôt, câbler la classification IA 7B vision + job `meta` (titre/dates/métadonnées suggérés), ajouter le titre au dépôt, compacter la liste (clic-ligne + menu « … ») et ajouter le menu contextuel clic droit avec champs de métadonnées suggérés par type.

**Architecture:** Backend Rust axum : migration 009 additive (`ai_meta_suggested`, `document_types.meta_schema`, CHECK `jobs.job_type` +`'meta'`), PUT documents étendu (identité en `dual_option`, réindexation systématique), worker : vision dans `classify_document` + nouveau job `meta` avec écritures gardées. Frontend React : `DocumentEditDialog` (identité + dirty-tracking), `DocumentUpload` (titre mono-fichier), `DocumentsTable` (compacte + kebab + clic droit), `TypeForm` (éditeur `meta_schema`).

**Tech Stack:** Rust (axum, sqlx, PostgreSQL, wiremock en tests), React JSX + `@poulidor/hub-socle`, HUBCSS, Ollama (qwen2.5vl:7b, API OpenAI-compatible), poppler (pdftoppm, déjà présent pour l'OCR).

**Spec:** `docs/superpowers/specs/2026-11-29-ged-corrections-ia-liste-design.md` (lire AVANT de commencer — le plan argumente depuis la spec, les numéros de lignes du code y sont référencés).

## Global Constraints

- Tokens HUBCSS uniquement (`--hub-*` / alias `styles` app) — zéro hex/rgba en dur, pas d'animation décorative, icônes Lucide `hub-icon`.
- IA **best-effort** : jamais d'échec d'ingestion, jamais autoritaire ; `GED_AI_ENABLED=0` → comportement inchangé.
- Résolution d'identité **fail-closed serveur** (proxy-metier → cache local → 422) ; le client ne transmet jamais `ext_nom/ext_prenom`.
- PUT sémantique `dual_option` existante : champ absent = inchangé, `null` = remise à NULL / détachement.
- Migrations SQL **additives et idempotentes** ; la nouvelle est `009_ai_v2.sql` (008 = `ai_events`, prise).
- Tests IA **sans GPU** : wiremock (`GED_AI_URL` par test), pattern `test_ai_classify.rs`.
- Règle parc : exécution dans un **worktree dédié** (`bash scripts/parc-isolate feat/ged-corrections-ia "..."` à la première tâche, cleanup en fin).
- `GED_AI_MODEL` défaut → `qwen2.5vl:7b` ; `GED_AI_MAX_TEXT_BYTES` défaut → `8000` (settings.rs:144,146).

## Review Focus

1. **PUT identité seule sans réindexation** → recherche Meili périmée (ext_id/ext_kind indexés). Attendu : tout PUT qui change l'identité enfile un job `sync`. — Épinglé Task 2.
2. **Job `meta` déclenché par une réindexation** (PUT ou admin) → enrichissement rétroactif surprise du corpus. Attendu : `meta` uniquement à la première extraction. — Épinglé Task 5.
3. **Titre humain écrasé par l'IA.** Attendu : jamais (garde `titre = filename` dans l'UPDATE). — Épinglé Task 5.
4. **Timeout GPU doublé par un fallback vision.** Attendu : timeout = arrêt (1 seul appel) ; fallback texte seul uniquement sur échec d'image/4xx. — Épinglé Task 4.
5. **Clic-ligne déclenché par un clic sur un bouton d'action**, ou menu natif supprimé hors lignes. Attendu : `stopPropagation` sur les cellules interactives ; `contextmenu` natif conservé hors lignes. — Épinglé Tasks 9-10 (vérif manuelle + code).

---

### Task 1: Migration 009 + settings + `meta_schema` des types

**Files:**
- Create: `backend/migrations/009_ai_v2.sql`
- Modify: `backend/src/settings.rs:144,146` ; `backend/src/routes/document_types.rs` (struct `DocumentType` l.68-98, inputs create/update l.398-401, validations l.168-209)
- Modify: `.env.example` (bloc IA)
- Test: `backend/tests/test_document_types.rs`

**Interfaces:**
- Produces: colonne `documents.ai_meta_suggested` (booléen, défaut FALSE) ; colonne `document_types.meta_schema` (JSONB nullable) ; `job_type` acceptant `'meta'` ; `DocumentType.meta_schema: Option<serde_json::Value>` exposé dans GET/POST/PUT `/api/document-types` ; défauts settings `qwen2.5vl:7b` / `8000`. Tasks 3, 5, 8 consomment.

- [ ] **Step 1: Écrire la migration `009_ai_v2.sql`** (idempotente) :

```sql
ALTER TABLE documents ADD COLUMN IF NOT EXISTS ai_meta_suggested BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE document_types ADD COLUMN IF NOT EXISTS meta_schema JSONB;
ALTER TABLE jobs DROP CONSTRAINT IF EXISTS jobs_job_type_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_job_type_check CHECK (job_type IN ('extract','sync','meta'));
```

- [ ] **Step 2: Ajuster les défauts** `GED_AI_MODEL` → `"qwen2.5vl:7b"`, `GED_AI_MAX_TEXT_BYTES` → `8_000` (settings.rs) + `.env.example` (commentaire « 7B vision, ~6 Go VRAM ; textes : `qwen2.5:3b-instruct` »).
- [ ] **Step 3: `meta_schema` dans l'API types** — `DocumentType.meta_schema: Option<Value>` ; inputs POST/PUT l'acceptent ; validation 422 : valeur `NULL` ou tableau d'objets `{key (≤64 car.), label, kind ∈ text|number|date}`.
- [ ] **Step 4: Test round-trip + validation** dans `test_document_types.rs` :

```rust
// meta_schema_roundtrip_and_validation
// POST /api/document-types {code:"t-meta", libelle:"Test", applies_to:"both",
//   meta_schema:[{"key":"mois","label":"Mois","kind":"text"}]} → 200/201, GET renvoie meta_schema identique
// POST {meta_schema:[{"key":"","label":"x","kind":"text"}]} → 422
// POST {meta_schema:[{"key":"a","label":"x","kind":"money"}]} → 422 (kind invalide)
```

- [ ] **Step 5: Run** — `make test-docker` (ou `cargo test --test test_document_types`). Expected: PASS (les tests existants restent verts).
- [ ] **Step 6: Commit** — `git add -A && git commit -m "feat(ged): migration 009 ai_meta/meta_schema + job meta + settings 7B"`

### Task 2: PUT — rattachement identité modifiable

**Files:**
- Modify: `backend/src/routes/documents.rs` — struct `DocumentUpdate` (l.1906-1924), `update_document` (l.1968-2238), extraction du résolveur d'identité depuis `upload_documents` (l.965-1023), hook réindex (l.2220-2224)
- Test: `backend/tests/test_documents.rs`

**Interfaces:**
- Produces: `resolve_identity(state, ext_kind, ext_id) -> Result<ResolvedPerson, ApiError>` (fonction partagée, extraite de l'upload ; `ResolvedPerson {ext_source, ext_kind, ext_id, ext_nom, ext_prenom}`) — Task 10 (front) consomme le contrat HTTP, pas la fonction.
- Contrat PUT : `ext_kind`/`ext_id` en `dual_option` (absents = inchangés ; tous deux `null` = détachement → général ; les deux fournis = rattachement). Erreurs 422 : un seul des deux fournis ; identité inconnue/non vérifiable ; type résiduel incohérent avec la nouvelle identité quand `type_id` absent du PUT (message : « Type incohérent avec la nouvelle identité — changez aussi le type »).

- [ ] **Step 1: Écrire les tests qui échouent** dans `test_documents.rs` :

```rust
// put_attach_identity: doc général (type "both") → PUT {ext_kind:"salarie", ext_id:"X", type_id: bulletin} → 200,
//   GET renvoie ext_kind/ext_id/ext_nom (snapshot serveur), ai_suggested inchangé si non modifié.
// put_detach_identity_with_reserved_type_422: doc rattaché (type salarie) → PUT {ext_kind:null, ext_id:null} → 422 message ci-dessus.
// put_detach_identity_with_both_type_200: même doc → PUT {ext_*:null, type_id:"facture"} → 200, ext_* tous NULL.
// put_identity_unknown_fail_closed: wiremock proxy 404 + cache vide → 422 « Identité inconnue ».
// put_identity_partial_422: PUT {ext_kind seul} → 422.
// put_identity_untouched_when_absent: PUT {notes:"x"} → ext_* inchangés (pin existant conservé, test_documents.rs:1593).
// put_identity_only_enqueues_sync: PUT identité seule (type inchangé) → une ligne jobs 'sync' insérée pour le doc.
```

- [ ] **Step 2: Run** — Expected: FAIL (champs ignorés aujourd'hui).
- [ ] **Step 3: Implémenter** — extraire le résolveur (`resolve_identity`) de l'upload ; dans `update_document` : si `ext_*` présents → résoudre, écrire les **5 colonnes ensemble** (CHECK 003 tout-ou-rien ; détachement = 5×NULL), rafraîchir le snapshot ; revalider `check_coherence` (l.428-447) sur le kind **effectif après changement** avec le type final (PUT ou existant) ; étendre le hook l.2220 : réindex `sync` aussi quand seul l'identité change.
- [ ] **Step 4: Run** — Expected: PASS, suite complète verte.
- [ ] **Step 5: Commit** — `git commit -m "feat(ged): PUT documents — rattachement identité modifiable (dual_option, fail-closed)"`

### Task 3: Flag `ai_meta_suggested` — exposition + chute sur PUT

**Files:**
- Modify: `backend/src/routes/documents.rs` — `DocumentRow`/`SELECT_DOCUMENT`, `update_document`
- Test: `backend/tests/test_ai_classify.rs` (ou `test_documents.rs`)

**Interfaces:**
- Produces: `ai_meta_suggested: bool` dans les réponses documents (mapping front camelCase `aiMetaSuggested`, même chaîne que `ai_suggested`→`aiSuggested`).

- [ ] **Step 1: Tests qui échouent** :

```rust
// put_meta_flag_semantics: (prérequis : UPDATE manuel SET ai_meta_suggested=TRUE en setup)
//   PUT {metadata: <valeur identique>} → flag reste TRUE
//   PUT {metadata: <valeur différente>} → flag FALSE
//   PUT {titre: <même valeur>} → flag FALSE (présent = voulu, dual_option)
//   PUT {notes seulement} → flag inchangé
// get_documents_exposes_ai_meta_suggested: GET liste/détail → champ présent.
```

- [ ] **Step 2: Run** — Expected: FAIL.
- [ ] **Step 3: Implémenter** — exposition dans `DocumentRow`/réponses ; dans `update_document` : flag → FALSE si `titre`/`date_debut`/`date_fin` **présent**, ou `metadata` présent **ET ≠ valeur stockée** (le front renvoie toujours metadata — comparaison JSONB requise ; titre/dates partent en dirty-tracking côté front, Task 6).
- [ ] **Step 4: Run** — Expected: PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat(ged): exposition + chute du flag ai_meta_suggested"`

### Task 4: Classification 7B vision (image 1ʳᵉ page + fallback échec d'image)

**Files:**
- Modify: `backend/src/ai.rs` (`classify_document` l.91+, `AiClient` l.42) ; `backend/src/extraction.rs` (ou nouveau module `raster.rs`) ; `backend/src/worker.rs` (point d'appel `process_extract`, branche `ExtractOutcome::Text` l.584)
- Test: `backend/tests/test_ai_classify.rs`

**Interfaces:**
- Produces: `first_page_image(storage_path, mime_type) -> Option<(String /*data-mime*/, Vec<u8>)>` — PDF : pdftoppm `-png -f 1 -l 1 -r 100` ; `image/*` : octets du fichier ; `None` sinon/échec. Task 5 consomme la même fonction.
- Produces: corps de requête chat : contenu tableau `[{type:"text",...},{type:"image_url",image_url:{url:"data:<mime>;base64,..."}}]` quand image dispo, texte seul sinon.

- [ ] **Step 1: Tests wiremock qui échouent** :

```rust
// classify_sends_image_when_available: dépôt d'un PNG (fixture) + wiremock capture le corps → contient "image_url" + "data:image/png;base64".
// classify_vision_4xx_retries_text_only: 1ʳᵉ réponse 400 → 2ᵉ appel capturé SANS "image_url" → type appliqué.
// classify_timeout_stops: réponse lente/500 → UN SEUL appel capturé, document sans type, job OK.
// classify_rasterization_failure_falls_back: PDF corrompu (pdftoppm échoue) → appel texte seul direct.
```

- [ ] **Step 2: Run** — Expected: FAIL.
- [ ] **Step 3: Implémenter** — `first_page_image` (invocation `pdftoppm` via `tokio::process`, timeout court, sortie temporaire sous `std::env::temp_dir()`) ; dans `classify_document` : image → contenu tableau ; **4xx/échec de construction d'image → 1 retry texte seul** ; **5xx/timeout → `warn!` + `Ok(None)` sans retry** (Review Focus 4). Température 0 et parse strict inchangés.
- [ ] **Step 4: Run** — Expected: PASS (tests v1 restent verts : le mock v1 répond à du texte seul).
- [ ] **Step 5: Commit** — `git commit -m "feat(ged): classification IA vision — image 1ʳᵉ page, fallback texte seul sur échec d'image"`

### Task 5: Job `meta` — titre/dates/métadonnées suggérés

**Files:**
- Modify: `backend/src/worker.rs` (`process_job` l.529 dispatch, `process_extract` l.547-633, nouveau `process_meta`) ; `backend/src/ai.rs` (fonction `extract_meta(...)` miroir de `classify_document`, incluant `meta_schema` du type dans le prompt)
- Test: `backend/tests/test_worker.rs` + `test_ai_classify.rs`

**Interfaces:**
- Consomme: Task 1 (`ai_meta_suggested`, `meta_schema`, `'meta'` dans le CHECK), Task 4 (`first_page_image`, client chat).
- Produces: invariant worker — `meta` enfile UNIQUEMENT en fin de `process_extract` **première extraction** (gardes existantes : `text_content IS NULL` avant extraction) quand classification OK **ou** document déjà typé ; JAMAIS sur les `extract` de réindexation. Prompt : JSON strict `{"titre_suggere":…, "date_debut":…, "date_fin":…, "meta":{clés du schéma}}`.

- [ ] **Step 1: Tests wiremock qui échouent** :

```rust
// meta_job_happy: dépôt sans type sans titre, wiremock répond classification puis meta complet →
//   titre/dates posés, clés meta fusionnées, ai_meta_suggested=TRUE, recompute rétention, job 'sync' enfile.
// meta_never_touches_human_title: dépôt puis PUT titre="Mon titre" AVANT extraction? (impossible) →
//   variante : doc déposé avec multipart titre personnalisé → meta répond titre_suggere différent → titre INCHANGÉ, dates/meta posées.
// meta_never_overwrites_existing_meta_keys: metadata pré-remplie {mois:"décembre"} → meta répond {mois:"janvier"} → "décembre" conservé.
// meta_no_meta_job_on_reindex: PUT d'un doc déjà extrait (job extract de réindex) → AUCUN job 'meta' enfile (Review Focus 2).
// meta_classification_failed_skips: classification timeout → pas de job 'meta'.
// meta_invalid_json_no_writes: meta répond "hors-sujet" → aucune écriture, flag FALSE, job OK.
// meta_timeout_no_writes: job meta timeout → warn, aucune écriture, ingestion OK.
```

- [ ] **Step 2: Run** — Expected: FAIL.
- [ ] **Step 3: Implémenter** — dispatch `'meta'` dans `process_job` ; enqueue `'meta'` en fin de la branche première-extraction de `process_extract` selon l'invariant ci-dessus ; `process_meta` : UPDATEs gardés (`SET titre=$t WHERE id=$1 AND titre = filename` ; dates `WHERE … IS NULL` ; merge metadata clés absentes avec garde `IS NOT DISTINCT FROM` sur l'ancien JSONB), `ai_meta_suggested=TRUE`, puis `recompute_for_document` + enqueue `'sync'` (ordre : AVANT l'enqueue sync, miroir v1).
- [ ] **Step 4: Run** — Expected: PASS, suite verte.
- [ ] **Step 5: Commit** — `git commit -m "feat(ged): job meta — titre/dates/métadonnées suggérés par l'IA (première extraction uniquement)"`

### Task 6: Front — `DocumentEditDialog` : identité modifiable + dirty-tracking + tooltip IA

**Files:**
- Modify: `frontend/src/components/DocumentEditDialog.jsx` (bloc identité l.222-251, `allowedTypes` l.137-147, `submit` l.174-196) ; éventuellement `frontend/src/hooks/useDocumentActions.js` (mutation partagée)

**Interfaces:**
- Consomme: contrat PUT Task 2/3 (`ext_kind`/`ext_id` dual_option ; `titre`/dates présents = voulus ; `aiMetaSuggested`).
- Produces: prop `initialSection?: "metadata"` (Task 10 : ouvre le dialogue ancré sur les métadonnées).

- [ ] **Step 1: Identité éditable** — état local `identity` initialisé depuis le doc ; bloc lecture-seule remplacé par `PersonSearchField` + carte identité + bouton « Détacher » (miroir `DocumentUpload.jsx:368-419`, `changeIdentity` l.151-168) ; le select type se refiltre sur le nouveau kind en direct ; le type devenu incohérent retombe sur « Sans type » ; warning de cohérence pré-PUT conservé.
- [ ] **Step 2: Dirty-tracking** — `titre`, `date_debut`, `date_fin` : envoyés au PUT **seulement si modifiés** (miroir `retentionDirty` l.104,193) ; `ext_kind`/`ext_id` envoyés seulement si l'identité a changé (les deux `null` si détachée) ; tooltip sur le champ titre quand `doc.aiMetaSuggested` : « Titre et dates proposés par l'IA — modifiez pour valider ».
- [ ] **Step 3: Vérifier** — `npm run build` (zéro erreur) + `make lint-classes` + `make restart-frontend` ; manuel : rattacher un salarié à un doc général → « Bulletin de salaire » apparaît dans le select → enregistrer → 200, badge Bot du type toujours cohérent ; modifier seulement les notes → PUT sans titre (onglet réseau).
- [ ] **Step 4: Commit** — `git commit -m "feat(ged): édition — identité modifiable, dirty-tracking titre/dates, tooltip IA"`

### Task 7: Front — titre optionnel au dépôt (mono-fichier)

**Files:**
- Modify: `frontend/src/components/DocumentUpload.jsx` (zone champs l.421-470, `submit` l.212-226)

- [ ] **Step 1: Champ « Titre » optionnel**, affiché **uniquement si `files.length === 1`** ; envoyé (`fields.titre`) seulement si non vide ; hint « sinon : nom du fichier ».
- [ ] **Step 2: Vérifier** — `npm run build` + `make restart-frontend` ; manuel : dépôt 1 fichier avec titre → liste montre le titre ; dépôt 2 fichiers → champ masqué, titres = filenames.
- [ ] **Step 3: Commit** — `git commit -m "feat(ged): titre optionnel au dépôt mono-fichier"`

### Task 8: Front — Admin `TypeForm` : éditeur `meta_schema`

**Files:**
- Modify: `frontend/src/components/AdminView.jsx` (`TypeForm` l.42-143)

- [ ] **Step 1: Éditeur** — lignes `clé | libellé | genre (texte/nombre/date)` avec ajout/retrait (ids stables, jamais l'index) ; vide → `meta_schema: null` au POST/PUT ; erreurs 422 affichées telles quelles.
- [ ] **Step 2: Vérifier** — `npm run build` + `make lint-classes` ; manuel : créer un type « Bulletin de salaire » avec `mois` (texte) + `net_a_payer` (nombre) → dépôt d'un doc de ce type → l'éditeur de métadonnées préremplit les libellés (Task 6).
- [ ] **Step 3: Commit** — `git commit -m "feat(ged): admin types — champs de métadonnées suggérés (meta_schema)"`

### Task 9: Front — liste compacte (`DocumentsTable`)

**Files:**
- Modify: `frontend/src/components/DocumentsTable.jsx` (structure l.78-293) ; vérifier les appels dans `DocumentsView.jsx`, `DeadlinesView.jsx`

**Interfaces:**
- Produces: entrées de menu centralisées (builder `menuEntries(doc, handlers)` consommé par Task 10 pour le clic droit) ; prop-compat : `onOpen` (fallback clic-ligne DeadlinesView), `onView`, `onVersions`, `onDownload`, `onEdit`, `onToggleStatus`, `onDelete`, `onShare`, `onReindex` inchangés.

- [ ] **Step 1: Clic-ligne = visualiser** — `tr.doc-row` `tabIndex=0`, Enter/Space ; clic → `onView(doc)` si `isViewableDocument` sinon `onOpen(doc)` si fourni ; `stopPropagation` sur la cellule Actions et tout bouton interne.
- [ ] **Step 2: Actions compactes** — suppression des DEUX boutons œil ; primaires inline : Télécharger + Modifier (canWrite) ; menu « … » (popover sans lib : état local, fermeture clic-extérieur/Échap, `aria-expanded`) = Versions, Archiver/Désarchiver, Envoyer via FileTransfert, Supprimer (danger).
- [ ] **Step 3: Colonnes 9 → 7** — « Taille » et « Déposé » fusionnées dans le sous-titre Document (« par {uploaded_by} · {taille} · {date} ») ; Échéance, Rétention, Statut, Indexation inchangées ; zéro `overflow-x` à 1280 px.
- [ ] **Step 4: Vérifier** — `npm run build` + `make lint-classes` + `make restart-frontend` ; manuel : cliquer une ligne ouvre le viewer ; cliquer un bouton n'ouvre PAS le viewer ; DeadlinesView fonctionne (onOpen) ; pas d'ascenseur horizontal.
- [ ] **Step 5: Commit** — `git commit -m "feat(ged): liste compacte — clic-ligne, menu …, colonnes fusionnées"`

### Task 10: Front — menu contextuel clic droit + popover type rapide

**Files:**
- Modify: `frontend/src/components/DocumentsTable.jsx` (clic droit + popover) ; `frontend/src/components/DocumentEditDialog.jsx` (prop `initialSection`, Task 6) ; vue appelante pour l'état du dialogue si nécessaire

**Interfaces:**
- Consomme: Task 9 (`menuEntries`), types filtrés par kind (même logique que le dialogue).

- [ ] **Step 1: `onContextMenu` sur les lignes** (`canWrite` requis pour les entrées d'édition) — `preventDefault()` UNIQUEMENT sur les lignes ; menu fixe positionné près du curseur (clamp aux bords) : en tête « Modifier le type » + « Modifier les métadonnées », puis `menuEntries` ; fermeture clic-extérieur/Échap.
- [ ] **Step 2: Popover « Modifier le type »** — liste des types permis pour le kind effectif du doc (badge kind si identité) ; clic = PUT `{type_id}` immédiat (mutation existante, invalidations `['documents']`…) + fermeture ; 422 affichée.
- [ ] **Step 3: « Modifier les métadonnées »** — ouvre `DocumentEditDialog` avec `initialSection="metadata"` (scroll + focus sur la section métadonnées).
- [ ] **Step 4: Vérifier** — `npm run build` + `make restart-frontend` ; manuel : clic droit sur une ligne → menu complet ; clic droit ailleurs → menu natif du navigateur ; changement de type via popover → badge Bot disparaît (flag tombé).
- [ ] **Step 5: Commit** — `git commit -m "feat(ged): menu contextuel clic droit + retype rapide"`

### Task 11: Vérification finale + docs

**Files:**
- Modify: `docs/API.md` (PUT documents : `ext_*` dual_option + 422 ; `ai_meta_suggested` ; `meta_schema` types ; job `meta` ; fallback vision) ; `README.md` (section IA : modèle 7B vision, job meta, `make ai-pull` si pull nécessaire — le modèle est déjà sur disque)

- [ ] **Step 1: Cycle complet** — `make build && make up` puis `make test-docker`, `make health`, `make health-deps`, `make logs-api` (zéro erreur au boot, migration 009 appliquée).
- [ ] **Step 2: Checklist manuelle bout-en-bout** — (a) dépôt d'un bulletin SANS identité → IA le classe (vision) → clic droit → rattacher le salarié → retype « Bulletin de salaire » en 2 clics ; (b) job `meta` : titre/dates posés, tooltip IA ; (c) titre au dépôt mono-fichier ; (d) liste : clic-ligne viewer, menu « … », pas d'ascenseur ; (e) clic droit : retype rapide + métadonnées préremplies par le schéma du type ; (f) `GED_AI_ENABLED=0` (var d'env temporaire) → aucun changement de comportement.
- [ ] **Step 3: Docs** — API.md + README à jour.
- [ ] **Step 4: Commit** — `git commit -m "docs(ged): API/README — IA v2, rattachement modifiable, meta_schema"`

## Self-Review

- **Spec coverage** : A → Tasks 2/6 ; C → Tasks 1/3/4/5 (+ tooltip Task 6) ; titre → Task 7 ; liste → Task 9 ; E (clic droit + schémas) → Tasks 1/8/6/10 ; docs → Task 11. Arbitrages (trigger méta, flag, fallback) → Tasks 5/3/4. ✓
- **Step scan** : chaque step = une action vérifiable ; signatures/clés épinglées (resolve_identity, first_page_image, invariants worker) ; corps laissés au builder sauf algorithmes (fallbacks, gardes SQL). ✓
- **Type consistency** : `meta_schema` (Task 1) consommé par Tasks 5/8 ; `aiMetaSuggested` camelCase cohérent avec `aiSuggested` existant ; `initialSection` défini Task 6, consommé Task 10. ✓
- **Review Focus** : 5 lignes, chacune épinglée (Tasks 2, 5, 5, 4, 9-10). ✓
- **Proportion** : plan ≈ spec ; aucun transcript de code. ✓
