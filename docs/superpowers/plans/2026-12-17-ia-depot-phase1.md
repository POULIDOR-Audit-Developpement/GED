# IA au dépôt — phase 1 : Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Au dépôt d'un document, un échec d'extraction texte locale ne court-circuite plus l'IA (bascule vers doc-ia au premier échec, envoi unique après attente de disponibilité), les échecs IA deviennent visibles côté UI, et un dépôt peut opter pour « sans détection » (case à cocher + champ API `ai_detect`).

**Architecture:** Backend Rust/Axum — restructuration de `process_extract` (chaîne IA partagée entre chemin succès et chemin échec d'extraction), attente de disponibilité doc-ia bornée avant chaque envoi (classify + meta), nouvel event `classify_failed` exposé par le ticker `/ai-progress` (clé renommée `ai_failed`), colonne `documents.ai_opt_out` alimentée par le champ multipart `ai_detect`. Frontend React — case à cocher dans la fenêtre de dépôt, badge d'échec statique en liste, mention d'opt-out dans le panneau métadonnées.

**Tech Stack:** Rust (tokio, sqlx, axum), PostgreSQL (migrations SQL), React + TanStack Query, tests Rust wiremock + PG jetable.

**Spec:** `docs/superpowers/specs/2026-12-17-ged-ia-depot-phase1-design.md` (approuvée, avec ajustement utilisateur : pas de retries — attendre la disponibilité IA, envoi unique, next au premier fail).

## Global Constraints

- Best-effort IA absolu : aucun échec IA ne fait échouer l'ingestion ni le worker (miroir `docia.rs:22-24`).
- Décision utilisateur 2026-12-17 : **zéro retry** sur extraction et envois IA — une seule tentative, au premier échec on passe à la suite ; seule exception conservée : les retries du job `sync` (Meili) et le fail_job retryable des erreurs DB transitoires (lecture document / écriture text_content).
- Jamais d'écrasement de valeurs humaines (gardes UPDATE existantes : `AND type_id IS NULL`, titre seulement si `= filename`, etc. — inchangées).
- RGPD : rien de nouveau persisté côté contenu (events uniquement, sans le champ `text`).
- Pas de nouvelle variable d'environnement : la borne d'attente de disponibilité réutilise `GED_AI_TIMEOUT_MS`.
- Rust : `cargo fmt` + `cargo clippy -- -D warnings` avant chaque commit (git-test-hygiene).
- Front : tokens/classes existants uniquement (pas de hex en dur, pas d'animation) ; front sans runner de tests → vérification par cycle Docker (verify-feature).
- Travail dans le worktree `feat/ia-depot-phase1` uniquement.

## Review Focus

1. **PDF corrompu déposé pendant une panne doc-ia** → document `search_status='failed'` + event `classify_failed`, job `sync` enfilé quand même, worker continue les autres jobs, aucune boucle. *(piné par le test « panne doc-ia » de la Task 5.)*
2. **Champ `ai_detect` invalide** (ex. `"peut-être"`) → 422 avant toute écriture DB/disque, aucun fichier orphelin. *(piné par le test 422 de la Task 2.)*
3. **Document opt-out pendant IA ON** → aucun POST vers doc-ia, aucun event, extraction + sync normaux ; la relance manuelle manager reste possible. *(piné par le test opt-out de la Task 3.)*
4. **Échec puis relance réussie** → l'id sort de `ai_failed` dès qu'un event plus récent gagne (`DISTINCT ON … ORDER BY created_at DESC`) ; un id actif (job en vol) n'affiche pas l'échec pendant l'attente. *(piné par le test Task 6 + exclusion des actifs côté vue Task 8.)*
5. **Chemin historique (extraction réussie)** → comportement strictement inchangé (gardes, ordre classify→meta→identity→sync) — régression zéro sur le corpus existant. *(piné par la suite complète `make test` Task 9 + test « succès inchangé » Task 4.)*

---

### Task 1: Migration `ai_opt_out` + exposition shape API

**Files:**
- Create: `backend/migrations/021_ai_opt_out_classify_failed.sql`
- Modify: `backend/src/routes/documents.rs` (`SELECT_DOCUMENT` ~280, `DocumentRow` struct ~220-240, `document_item_json` ~297-332)

**Interfaces:**
- Produces: colonne `documents.ai_opt_out BOOLEAN NOT NULL DEFAULT FALSE` ; champ `DocumentRow.ai_opt_out: bool` ; clé JSON `"aiOptOut"` dans `document_item_json` ; event `classify_failed` accepté par le CHECK `ai_events_event_check`. Tasks 2, 3, 4, 6, 8 consomment.

- [ ] **Step 1: Écrire la migration**

```sql
-- 021_ai_opt_out_classify_failed.sql (style miroir de 019)
ALTER TABLE documents ADD COLUMN ai_opt_out BOOLEAN NOT NULL DEFAULT FALSE;

ALTER TABLE ai_events DROP CONSTRAINT IF EXISTS ai_events_event_check;
ALTER TABLE ai_events ADD CONSTRAINT ai_events_event_check CHECK (
    event IN ('suggested', 'accepted', 'corrected', 'cleared',
              'identity_auto', 'meta_failed', 'meta_done', 'manual_edit',
              'classify_failed'));
```

- [ ] **Step 2: Test d'abord (fail)** — nouveau `backend/tests/test_ai_opt_out.rs`, miroir du montage `test_type_optional.rs` (DB jetable + JWKS wiremock) : INSERT direct pool d'un document avec `ai_opt_out = true`, `GET /api/documents/{id}` (USER token, helpers `request`/`serve`) → assert `"aiOptOut" == true`. Sans la colonne dans la shape → FAIL.
- [ ] **Step 3: Run** `cd backend && cargo test --test test_ai_opt_out` → FAIL (champ absent / compile error sur `DocumentRow`).
- [ ] **Step 4: Implémenter** — ajouter `d.ai_opt_out` à `SELECT_DOCUMENT` (avant les champs ext_*), champ `ai_opt_out: bool` dans `DocumentRow` (position alignée au SELECT), clé `"aiOptOut": row.ai_opt_out` dans `document_item_json` (après `"aiMetaKeys"`).
- [ ] **Step 5: Run** `cargo test --test test_ai_opt_out` → PASS ; `cargo test --test test_documents_v2` → PASS (shape inchangée par ailleurs).
- [ ] **Step 6: Commit** `feat(ia): colonne ai_opt_out + exposition aiOptOut (migration 021)`

### Task 2: Champ multipart `ai_detect` sur POST /api/documents

**Files:**
- Modify: `backend/src/routes/documents.rs` (parse champs ~854-862, INSERT ~1262-1303)
- Test: `backend/tests/test_ai_opt_out.rs`

**Interfaces:**
- Consumes: Task 1 (colonne + shape).
- Produces: champ multipart `ai_detect` (`"true"`/`"false"`, défaut `"true"`, lot entier) → INSERT avec `ai_opt_out = !ai_detect`. Task 3 consomme (la valeur lue par le worker).

- [ ] **Step 1: Test d'abord** — dans `test_ai_opt_out.rs` (multipart miroir `test_type_optional.rs`) : (a) upload avec `ai_detect=false` → 201, `items[0].aiOptOut == true` ; (b) upload sans champ → `aiOptOut == false` ; (c) `ai_detect="peut-être"` → 422, aucun document ni fichier écrit.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implémenter** — après le bloc `metadata` (3bis) : parse strict

```rust
let ai_opt_out = match fields.get("ai_detect").map(|s| s.trim()) {
    None | Some("") => false,
    Some("false") => true,
    Some("true") => false,
    Some(_) => return detail_response(StatusCode::UNPROCESSABLE_ENTITY,
        "Champ ai_detect invalide (attendu : true ou false)".to_string()),
};
```

puis INSERT : colonne `ai_opt_out` en fin de liste, `$20`, bind `ai_opt_out`.
- [ ] **Step 4: Run** → PASS ; `cargo test --test test_documents_v2 --test test_type_optional` → PASS (défaut non régressif).
- [ ] **Step 5: Doc** — `docs/API.md` section upload (~571-648) : ligne documentant `ai_detect` (défaut true, lot entier).
- [ ] **Step 6: Commit** `feat(ia): champ ai_detect au dépôt (opt-out par lot)`

### Task 3: Garde opt-out dans le worker

**Files:**
- Modify: `backend/src/worker.rs` (`process_extract` 571-742 : SELECT tuple 4→5 champs + gardes)
- Test: `backend/tests/test_worker.rs`

**Interfaces:**
- Consumes: Task 1/2 (colonne écrite).
- Produces: lecture `ai_opt_out: bool` dans le SELECT de `process_extract` ; Task 4 réutilise cette lecture.

- [ ] **Step 1: Test d'abord** — miroir des tests worker existants (wiremock doc-ia) : document avec `ai_opt_out=true`, job `extract` enfilé → `process_extract` : wiremock ne reçoit **aucun** POST `/api/v1/analyses`, aucun event, aucun job `meta`/`identity` ; job `extract` done, `sync` enfilé.
- [ ] **Step 2: Run** → FAIL (le POST part aujourd'hui).
- [ ] **Step 3: Implémenter** — SELECT : ajouter `ai_opt_out` (5ᵉ champ du tuple) ; garder `classify/meta/identity` derrière `&& !ai_opt_out` ; `sync` et extraction inconditionnels. NB : la garde vit **uniquement** dans `process_extract` — `classify_document` ne check pas l'opt-out (la relance manuelle manager doit rester possible).
- [ ] **Step 4: Run** → PASS ; suite worker existante PASS.
- [ ] **Step 5: Commit** `feat(ia): opt-out respecté par le pipeline automatique du worker`

### Task 4: Fin du court-circuit — extract 1 tentative, bascule IA au premier échec

**Files:**
- Modify: `backend/src/worker.rs` (`process_extract` branche `Err` de `extract_text` ~735-738 ; extraction de la chaîne IA partagée)
- Test: `backend/tests/test_worker.rs`

**Interfaces:**
- Consumes: Task 3 (lecture `ai_opt_out`).
- Produces: helper partagé

```rust
/// Chaîne IA classification→meta (miroir exact du bloc succès) :
/// classify si IA ON && sans type (classify_document refuse les typés) ;
/// meta si IA ON && (classifié || déjà typé). Jamais d'identity ici
/// (sans texte local, le scan ne peut pas tourner). Best-effort total.
async fn run_classify_and_meta(
    state: &Arc<AppState>, ged: &Arc<GedSettings>,
    document_id: &str, had_type: bool, had_text: bool,
)
```

appelée par le chemin succès (`had_text = true`, conditions inchangées : `had_text` garde la règle « première extraction ») ET par le chemin échec (`had_text = false`) ; en échec : plus d'appel `fail_job(retryable)` pour `extract_text` — écriture directe `jobs.state='error', last_error` + `documents.search_status='failed'` (mêmes SQL que le final de `fail_job`, worker.rs:896-916), puis chaîne IA (si `!ai_opt_out && ged.ged_ai_enabled`), puis enqueue `sync`. Les branches d'erreur DB transitoire (lecture document, écriture text_content) **conservent** `fail_job(retryable=true)`.

- [ ] **Step 1: Test d'abord** — (a) **succès inchangé** : PDF texte valide → sequence inchangée (classify mocké → type posé, meta, identity, sync) ; (b) **pivot** : octets PDF corrompus (`"%PDF-1.4\r\n%%EOF"` tronqué sans trailer → `pdftotext` code 1) + doc-ia wiremock qui répond done avec un code de type → job `extract` state='error', `search_status='failed'`, `type_id` posé + `ai_suggested=true`, event `suggested`, job `meta` enfilé, job `sync` enfilé, **une seule** exécution (pas de state 'pending' intermédiaire après coup).
- [ ] **Step 2: Run** → (b) FAIL (today : retry×3 puis rien).
- [ ] **Step 3: Implémenter** — extraire le bloc classify+meta du chemin succès dans `run_classify_and_meta` (comportement identique), réécrire la branche `Err(err)` de `extract_text` comme décrit. `MAX_ATTEMPTS`/`fail_job` inchangés (utilisés par `sync` et les erreurs DB).
- [ ] **Step 4: Run** `cargo test --test test_worker` → PASS (a et b).
- [ ] **Step 5: Commit** `feat(ia): bascule doc-ia au premier échec d'extraction (fin du court-circuit)`

### Task 5: Attente de disponibilité doc-ia, envoi unique, event `classify_failed`

**Files:**
- Modify: `backend/src/docia.rs` (helper d'attente, après `get_models_with_timeout` ~227)
- Modify: `backend/src/ai.rs` (`classify_document` 50-225 avant `post_analysis` ~140 ; `extract_meta` avant son `post_analysis` ; écriture event `classify_failed` à côté de `meta_failed` 357-370)
- Test: `backend/tests/test_docia_client.rs`, `backend/tests/test_ai_classify.rs`

**Interfaces:**
- Produces: `pub async fn wait_for_docia(state: &AppState) -> bool` — sonde `get_models_with_timeout(state, PROBE_TIMEOUT)` toutes les 2 s jusqu'à joignable ou échéance `GED_AI_TIMEOUT_MS` ; event `classify_failed` (dernier event du doc = échec) consommé par Task 6.

- [ ] **Step 1: Test d'abord** — (a) `wait_for_docia` avec doc-ia wiremock absent → `false` après ~`GED_AI_TIMEOUT_MS` borné (config test à durée courte, ex. 200 ms via `GedSettings`) ; (b) `classify_document` avec doc-ia muet (route POST absente du mock) → `false` + ligne `ai_events` `classify_failed` ; (c) doc-ia qui répond 503 au POST → idem, **exactement un** POST reçu (envoi unique).
- [ ] **Step 2: Run** → FAIL (pas d'event classify_failed aujourd'hui).
- [ ] **Step 3: Implémenter** — helper `wait_for_docia` (miror `poll_analysis` : boucle `tokio::time::sleep(2s)`, deadline `Instant` sur `ged.ged_ai_timeout_ms`) ; dans `classify_document` et `extract_meta` : `if !wait_for_docia(state).await { event/retour échec }` puis envoi unique ; sur `post_analysis → None` ou analyse `error/skipped` : écrire `classify_failed` (classify) — `meta_failed` existe déjà (meta). Aucun retry.
- [ ] **Step 4: Run** → PASS ; `cargo test --test test_ai_admin` PASS (sonde santé inchangée).
- [ ] **Step 5: Commit** `feat(ia): attente de disponibilité doc-ia, envoi unique, event classify_failed`

### Task 6: Ticker `/ai-progress` → clé `ai_failed` (meta + classify)

**Files:**
- Modify: `backend/src/routes/documents.rs` (`ai_progress` 1938-2019 : SQL latest-event + clé réponse)
- Test: `backend/tests/test_ai_progress.rs`

**Interfaces:**
- Consumes: Task 5 (event classify_failed en base).
- Produces: réponse ticker : clé `ai_failed: string[]` (remplace `meta_failed`) = ids dont le DERNIER event ∈ ('meta_failed','classify_failed'). Front Task 8 consomme.

- [ ] **Step 1: Test d'abord** — miroir des tests meta_failed existants : doc avec dernier event `classify_failed` → présent dans `ai_failed` ; event plus récent (`suggested`) → absent ; `meta_failed` conserve son comportement historique (test existant adapté à la nouvelle clé).
- [ ] **Step 2: Run** → FAIL (clé inconnue).
- [ ] **Step 3: Implémenter** — SQL : `WHERE event IN ('meta_failed','classify_failed')` ; clé JSON `ai_failed`. Compat : une seule release back+front (déploiement compose atomique), l'ancienne clé disparaît.
- [ ] **Step 4: Run** → PASS.
- [ ] **Step 5: Commit** `feat(ia): ticker ai-progress expose ai_failed (meta + classify)`

### Task 7: Front — case à cocher « Détection IA » au dépôt

**Files:**
- Modify: `frontend/src/components/DocumentUpload.jsx` (state ~zone header du composant ; UI près du sélecteur global de type 586-601 ; `submit` fields 245-297)

**Interfaces:**
- Consumes: Task 2 (champ `ai_detect`).

- [ ] **Step 1: Implémenter** — `const [aiDetect, setAiDetect] = useState(true)` ; checkbox (label « Détection IA », title explicatif) alignée sur la ligne du sélecteur de type, classes miroir des contrôles existants ; dans `fields` : `ai_detect: aiDetect ? 'true' : 'false'` (chaîne non vide → passée par le FormData du hook tel quel).
- [ ] **Step 2: Vérifier** — `cd frontend && npm run build` → OK ; `make lint-classes` → OK.
- [ ] **Step 3: Commit** `feat(ia): case « Détection IA » dans la fenêtre de dépôt`

### Task 8: Front — échec IA visible en liste + bandeau renommé + mention opt-out

**Files:**
- Modify: `frontend/src/components/DocumentsView.jsx` (113-114 : `ticker.data?.ai_failed` ; passage aux enfants)
- Modify: `frontend/src/components/PdfViewer.jsx` (prop `metaFailedIds` → `aiFailedIds`, 123 + 789)
- Modify: `frontend/src/components/DocumentMetaPanel.jsx` (prop renommée ; bandeau 278-282 ; mention `aiOptOut`)
- Modify: `frontend/src/components/DocumentsTable.jsx` (nouvelle prop `aiFailedIds`, badge statique en ligne)

**Interfaces:**
- Consumes: Task 6 (`ai_failed`), Task 1 (`aiOptOut`).

- [ ] **Step 1: Implémenter** — `aiFailedIds` = `new Set(ticker.data?.ai_failed?.filter(id => !activeIds?.has(id)))` (même exclusion des actifs que l'existant) ; bandeau panneau : texte « Détection IA indisponible — relancez via « Détecter par l'IA » plus tard. » ; `DocumentsTable` : quand `aiFailedIds.has(doc.id)` → badge statique discret « IA indisponible » (miroir du badge muted existant de la même table, pas d'animation) ; `DocumentMetaPanel` : si `detail.data?.aiOptOut` → ligne muted « Détection IA désactivée au dépôt. » (au-dessus des champs, après le bandeau éventuel).
- [ ] **Step 2: Vérifier** — `npm run build` OK ; `make lint-classes` OK.
- [ ] **Step 3: Commit** `feat(ia): échec IA visible en liste et panneau, mention opt-out`

### Task 9: Vérification complète (verify-feature) dans le worktree

**Files:** aucun (vérification)

- [ ] **Step 1: Suite backend complète** — `cd backend && cargo fmt && cargo clippy -- -D warnings` → OK ; `make test` → PASS complet (si skip pour absence DB, exporter `HUB_TEST_DATABASE_URL` vers le PostgreSQL local, creds dans `.env` — la crée/jette des bases jetables).
- [ ] **Step 2: Boot Docker du worktree** — `make sync-env && make build && make up` (projet compose séparé : nom de dir `feat-ia-depot-phase1`, ports alloués par sync-env → aucune collision avec la stack tournante) ; `curl -s http://localhost:$PORT/api/health` → OK ; logs worker : migration 021 appliquée, worker up.
- [ ] **Step 3: Smoke UI** — `make verify-ui APP=./frontend` → OK ; contrôle visuel liste + modale dépôt (checkbox présente cochée par défaut).
- [ ] **Step 4: Down du stack worktree** — `make down` (nettoyage).
- [ ] **Step 5: Commit final éventuel + rapport** — aucune erreur console/worker ; préparer la validation live post-merge (re-déposer un des PDF corrompus sur la stack réelle → type + métadonnées attendus).

---

## Self-Review (fait à l'écriture)

- **Spec coverage** : court-circuit (T4), attente dispo + envoi unique (T5), classify_failed visible (T5+T6+T8), opt-out case+API+colonne+garde worker (T1-T3+T7), sync conservé (T4), relance manager non bloquée (T3 note), identity uniquement avec texte (T4). Phase 2 explicitement hors plan. ✓
- **Step scan** : chaque step = une action checkable ; corps de code seulement pour les signatures/algo non déterminés (parse strict, helper d'attente). ✓
- **Type consistency** : `ai_failed` (T6→T8), `aiOptOut` (T1→T8), `ai_detect` (T2→T7), `run_classify_and_meta(state, ged, document_id, had_type, had_text)` (T4). ✓
- **Review Focus** : 5 lignes, chacune pinée par un test listé. ✓
- **Proportion** : plan ~identique en taille à la spec, corps de code minimaux. ✓
