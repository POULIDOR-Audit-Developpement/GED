# Vague 2 « Montée en charge » — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rendre l'ingestion/OCR scalable en N workers dédiés (lease + advisory lock, plus de reset global) et passer `GET /api/documents` en pagination keyset pure (plus d'OFFSET/COUNT).

**Architecture:** Migration 005 idempotente (colonnes `jobs.claimed_by`/`lease_until` + index keyset documents) ; le claim pose un bail repris par n'importe quelle instance dès expiration ; sweep RGPD sous advisory lock ; nouveau service compose `worker` (`GED_WORKER_ONLY=1`) pendant que l'api arrête son worker embarqué. Côté liste : extraction partagée du WHERE des filtres, fenêtrage `(created_at, id) < cursor` avec `LIMIT n+1`, `/search` (Meili + repli OFFSET) inchangé.

**Tech Stack:** Rust/axum/sqlx (PG 15), React/Vite/TanStack Query, docker compose v2, Meilisearch v1.13.3.

**Spec:** `docs/superpowers/specs/2026-11-23-vague2-scale-design.md` (lire avant de coder — le plan argumente depuis la spec).

## Global Constraints

- **Socle intouché** : aucun fichier sous `backend/hub-client/` (vendu — divergence interdite).
- Knobs lus **côté app** via `parse_usize_env` (existant, `worker.rs`) : `GED_WORKER_LEASE_SECONDS` défaut 900, borné **60..=3600** ; `GED_WORKER_BATCH_SIZE` 8 (1..=100) et `GED_WORKER_CONCURRENCY` 2 (1..=8) inchangés ; `GED_WORKER_INSTANCE_ID` défaut `HOSTNAME`, fallback uuid4.
- Cursor : base64url de `"{created_at_epoch_micros:i64}|{id}"` ; invalide → 422 `{"detail": "Curseur invalide"}`.
- `page_size` défaut 20, cap 100 (comportement existant). Le param `page` disparaît de `ListQuery` (ignoré si envoyé).
- Réponse liste : `{"items", "next_cursor", "has_more"}` — plus de `total`/`page`.
- `/search` (succès Meili **et** repli SQL) : shape inchangée `{items, total, page, page_size, facets, degraded}`.
- Compose : service `worker` (même image, `GED_WORKER_ONLY=1`, `memory: 2G`, pas de healthcheck, pas de ports) ; `api` passe `GED_WORKER_ENABLED=0` (reste 512M).
- Breaking pagination documenté dans CHANGELOG (release 0.6.0, faite hors plan par `release-on-main`).
- Commandes de test (worktree) :
  `cd backend && DATABASE_URL='postgres://postgres:test@localhost:54329/postgres' CARGO_TARGET_DIR=/home/kkleskk/MyCOMPANY/HUB_stack/POULIDOR/APPS/ged-am/backend/target cargo test …`
- Harness de test : `tests/common/mod.rs` (`setup_test_db`, `fresh_pool`, `apply_app_migrations`, `state_with_jwks`, `app_router`, `request`, `serve`, `mount_meili`, `minimal_pdf`, `has_bin`) — réutiliser, ne rien dupliquer.

## Review Focus

1. **Cursor invalide ou falsifié** (garbage, base64 d'un autre format) → 422 propre « Curseur invalide », jamais 500 ni page vide silencieuse. Piné : Task 6 `keyset_invalid_cursor_422`.
2. **`created_at` identiques** (import batch) → tiebreaker `id` stable, aucun doublon ni trou entre pages. Piné : Task 6 `keyset_stable_tiebreaker`.
3. **Instance crashée** (job `running`, lease expiré) → repris par une autre instance sans intervention. Piné : Task 1 `expired_lease_reclaimable`.
4. **Sweep concurrent** (2 instances à 24 h) → une seule purge à la fois (advisory lock), pas de purge_log en double. Piné : Task 2 `sweep_skipped_when_lock_held`.
5. **Ancien client envoyant `page=3`** → réponse keyset normale (param ignoré), pas de 500. Piné : Task 6 `keyset_old_page_param_ignored`.

---

### Task 1: Lease de jobs — claim instance-scopé, plus de reset global

**Files:**
- Create: `backend/migrations/005_worker_scale.sql`
- Modify: `backend/src/worker.rs` (claim_jobs, worker_loop, boot)
- Test: `backend/tests/test_worker.rs`

**Interfaces:**
- Consumes: `parse_usize_env` (existant), harness `mount()` de test_worker.
- Produces (pour Tasks 2-4) :
  - `pub async fn claim_jobs(pool: &PgPool, instance_id: &str, lease_secs: u64, limit: i64) -> Vec<(String, String, String, i32)>`
  - `pub async fn run_batch(state: &Arc<AppState>, instance_id: &str, lease_secs: u64, batch_size: usize, concurrency: usize) -> usize`
  - `pub async fn boot_worker(pool: &PgPool) -> usize` (backfill uniquement ; **le reset global est supprimé**) — retourne jobs backfillés
  - SQL migration 005 : `ALTER TABLE jobs ADD COLUMN IF NOT EXISTS claimed_by TEXT; ALTER TABLE jobs ADD COLUMN IF NOT EXISTS lease_until TIMESTAMPTZ; CREATE INDEX IF NOT EXISTS idx_documents_keyset ON documents (created_at DESC, id DESC) WHERE deleted_at IS NULL;`

- [ ] **Step 1: Écrire la migration `005_worker_scale.sql`** (statements exacts ci-dessus, licence header miroir 004).
- [ ] **Step 2: Écrire les 4 tests rouges** dans `test_worker.rs` (helpers existants `insert_document`, `insert_job`, `reset_pending`, `job_row` ; INSERT direct des colonnes lease pour les cas running) :
  - `claim_sets_owner_and_lease` : `claim_jobs(&pool, "inst-a", 900, 1)` sur un job pending → 1 job retourné ; en base `claimed_by="inst-a"`, `lease_until > NOW()`.
  - `expired_lease_reclaimable` : INSERT job `running, claimed_by='old', lease_until=NOW()-interval '1 hour'` → `claim_jobs(&pool, "inst-b", 900, 1)` le retourne, `claimed_by="inst-b"`.
  - `valid_lease_protects` : INSERT job `running, claimed_by='other', lease_until=NOW()+interval '1 hour'` → `claim_jobs(&pool, "me", 900, 1)` ne le retourne PAS.
  - `boot_does_not_reset_foreign_running` : le même job `running` d'une autre instance à lease valide → `boot_worker(&pool)` → toujours `state='running'` (et le backfill enqueue toujours les docs pending sans job).
- [ ] **Step 3: Run** `cargo test --test test_worker -- claim_sets_owner expired_lease valid_lease boot_does_not` → **FAIL** (signature/colonnes absentes).
- [ ] **Step 4: Implémenter** : migration (Step 1 déjà écrite), `claim_jobs` nouvelle signature (SET `claimed_by=$1`, `lease_until=NOW()+make_interval(secs=>$2)` ; WHERE `state='pending' AND backoff OR state='running' AND lease_until < NOW()` ; SKIP LOCKED + re-tri created_at inchangés), `run_batch` passe instance/lease, `boot_worker` extrait le boot SANS reset global, `worker_loop` lit `GED_WORKER_INSTANCE_ID`/`GED_WORKER_LEASE_SECONDS` et appelle les nouvelles signatures. **Mettre à jour `run_once`** (tests) : `claim_job` conservé tel quel pour le claim unitaire 1 job (tests existants) — pas de changement de signature côté `claim_job`.
- [ ] **Step 5: Run** `cargo test --test test_worker` → **PASS (tous, y compris les 12 existants)** puis suite entière `cargo test` → PASS (les autres suites utilisent `run_once`/`claim_job` inchangés).
- [ ] **Step 6: Commit** `feat(worker): lease de jobs instance-scopé + boot sans reset global (migration 005)`.

### Task 2: Sweep RGPD sous advisory lock

**Files:**
- Modify: `backend/src/worker.rs` (`sweep_retention`)
- Test: `backend/tests/test_worker.rs`

**Interfaces:**
- Consumes: `sweep_retention(state: &Arc<AppState>, today: NaiveDate) -> usize` (signature inchangée).
- Produces: comportement lock : `pg_try_advisory_lock(hashtext('ged-am:sweep'))` avant tout, `pg_advisory_unlock` déféré (guard ou fermeture explicite avant tout `return`).

- [ ] **Step 1: Écrire les 2 tests** :
  - `sweep_skipped_when_lock_held` : sur une 2ᵉ pool du même test DB, `SELECT pg_advisory_lock(hashtext('ged-am:sweep'))` → doc échu en base → `sweep_retention(&ctx.state, today)` retourne **0**, purge_log vide, fichier intact → `pg_advisory_unlock` → `sweep_retention` retourne 1 (purge normale après libération).
  - `sweep_runs_when_free` : sans lock concurrent → purge normale (régression, miroir `sweep_purges_expired` en compact).
- [ ] **Step 2: Run** → **FAIL** (lock ignoré aujourd'hui : la purge s'exécute malgré le lock tenu).
- [ ] **Step 3: Implémenter** le try-lock/unlock dans `sweep_retention` (déferral : pas de `?` entre lock et unlock).
- [ ] **Step 4: Run** `cargo test --test test_worker` → PASS, suite entière → PASS.
- [ ] **Step 5: Commit** `feat(worker): sweep RGPD sous advisory lock (une purge à la fois)`.

### Task 3: Mode `GED_WORKER_ONLY` dans main.rs

**Files:**
- Modify: `backend/src/main.rs`

**Interfaces:**
- Consumes: `worker::spawn(state)`, `run_lifespan` (existant).
- Produces: branche `GED_WORKER_ONLY=1` → lifespan + spawn + attente signal, pas de routeur/serveur. Lu via `std::env::var("GED_WORKER_ONLY") == Ok("1")` (wiring, pas un knob Config).

- [ ] **Step 1: Implémenter la branche** dans main.rs : après `run_lifespan`, si `GED_WORKER_ONLY=1` → `worker::spawn` puis `tokio::signal::ctrl_c`+SIGTERM (miroir du graceful existant) au lieu de `axum::serve`+router. Sinon chemin actuel inchangé.
- [ ] **Step 2: Run** `cargo build` → compile ; `cargo test` (suite) → PASS (aucun changement de comportement sans l'env).
- [ ] **Step 3: Commit** `feat(worker): mode GED_WORKER_ONLY (service dédié, pas de serveur HTTP)`.
- Vérification runtime réelle différée au verify-feature final (Task 8).

### Task 4: Service compose `worker` + docs d'exploitation

**Files:**
- Modify: `docker-compose.yml`, `.env.example`, `README.md`

**Interfaces:**
- Consumes: `GED_WORKER_ONLY` (Task 3), knobs `GED_WORKER_*` déjà câblés api (0.5.0).
- Produces: service `worker` scalable (`--scale worker=N`), api sans worker.

- [ ] **Step 1: Compose** : dupliquer le bloc service `api` en service `worker` **sans** `ports`, sans healthcheck, `GED_WORKER_ONLY=1`, `GED_WORKER_ENABLED=1`, `memory: 2G`, même `depends_on` (postgres healthy, meili started), même volume uploads + réseau ; sur `api` : `GED_WORKER_ENABLED=0` + commentaire « ingestion déportée sur le service worker ».
- [ ] **Step 2: Vérifier** `docker compose config` (service worker présent, pas de ports, limits mémoire corrects) — commande : `docker compose config | sed -n '/worker:/,/logging/p'`.
- [ ] **Step 3: Docs** `.env.example` (bloc worker : `GED_WORKER_ONLY`, `GED_WORKER_LEASE_SECONDS`, `GED_WORKER_INSTANCE_ID`, note lease/double-traitement idempotent) + README (table knobs + section « Scaling ingestion » : `docker compose up -d --scale worker=N`, api sans worker).
- [ ] **Step 4: Commit** `feat(compose): service worker dédié (2G, scalable) — api sans worker embarqué`.

### Task 5: Refactor — extraction du WHERE des filtres documents (comportement inchangé)

**Files:**
- Modify: `backend/src/routes/documents.rs` (`list_documents_sql`, recherche Meili)
- Test: `backend/tests/test_documents.rs`, `backend/tests/test_search.rs` (verts inchangés)

**Interfaces:**
- Produces (pour Task 6) :
  - `enum FilterValue { Text(String), TextList(Vec<String>), Jsonb(Value) }` (privé)
  - `fn build_documents_filters(params: &ListFilters, domains: Option<&Vec<String>>, next_param: &mut usize) -> Result<(String, Vec<FilterValue>), Response>`
    — retourne la clause WHERE (sans le mot-clé WHERE) + binds ordonnés ; `next_param` permet au keyset d'ajouter ses propres binds à la suite. `ListFilters` = struct extraite des champs filtres de `ListQuery` (`ext_id, type_id, status, q, meta, domain, ext_kind`).
  - `fn bind_filters(query, &Vec<FilterValue>)` : applique les binds dans l'ordre (match enum → `.bind`).

- [ ] **Step 1: Extraire** `build_documents_filters` + `bind_filters` depuis `list_documents_sql` (les clauses enum 422 `domain`/`ext_kind`, fail-closed `Some([])`, habilitations parenthésées restent dans la fonction extraite) ; `list_documents_sql` et le repli `/search` (construction de `ListParams` déjà commune) utilisent l'extraction. AUCUN changement de requête/shape.
- [ ] **Step 2: Run** `cargo test --test test_documents --test test_documents_v2 --test test_search` → **PASS sans modif de test** (refactor pur).
- [ ] **Step 3: Commit** `refactor(documents): extraction build_documents_filters (partagée liste/repli search)`.

### Task 6: Keyset pur sur `GET /api/documents`

**Files:**
- Modify: `backend/src/routes/documents.rs` (`ListQuery`, handler `list_documents`, nouveau `list_documents_keyset`, codec cursor)
- Create: `backend/tests/test_keyset.rs`
- Modify: `backend/tests/test_documents.rs` (tests de la liste passent au keyset)

**Interfaces:**
- Consumes: `build_documents_filters` + `bind_filters` (Task 5), migration 005 index keyset (Task 1).
- Produces: `GET /api/documents?cursor=&page_size=` → `{"items":[…], "next_cursor":"…|null", "has_more":bool}` ; codec privé `keyset_encode_cursor(created_at: chrono::DateTime<Utc>, id: &str) -> String` / `keyset_decode_cursor(&str) -> Result<(i64, String), ()>` (base64url engine `URL_SAFE_NO_PAD` — base64 est déjà une dep, à vérifier dans Cargo.toml sinon l'encoder en hex simple ; **décision** : hex `format!("{micros:016x}{id}")` sans sep, décodage par split à 16 chars — zéro dep).

- [ ] **Step 1: Écrire les 8 tests rouges** dans `test_keyset.rs` (harness `mount` miroir test_documents : state+router+tokens, fixtures via INSERT direct de documents avec `created_at` backdatés distincts via SQL) :
  - `keyset_pages_no_gap_no_overlap` : 25 docs, page_size 10 → page1 10 items, page2 10, page3 5 ; union = les 25 ids, intersections vides.
  - `keyset_has_more_false_at_end` : page3 → `has_more=false`, `next_cursor=null`.
  - `keyset_stable_tiebreaker` : 3 docs même `created_at` → 2 pages de fenêtrage : union complète, aucun doublon (ordre `id DESC` dans une même seconde).
  - `keyset_with_filters` : filtre `type_id` seed `contrat` + cursor → la fenêtre ne contient que ce type.
  - `keyset_invalid_cursor_422` : `cursor=garbage` → 422 `{"detail":"Curseur invalide"}`.
  - `keyset_page_size_cap` : `page_size=500` → 100 items max (cap existant).
  - `keyset_concurrent_insert_no_duplicate` : 15 docs, page1 (10) → INSERT 1 doc récent → page2 via cursor → les 5 restants attendus, pas de doublon avec page1.
  - `keyset_old_page_param_ignored` : `?page=3&page_size=5` → réponse keyset normale page 1 (pas de 500, pas de 422).
- [ ] **Step 2: Run** `cargo test --test test_keyset` → **FAIL** (param cursor absent → 404/422 inattendus).
- [ ] **Step 3: Implémenter** : `ListQuery` (remplacer `page: Option<i64>` par `cursor: Option<String>`), codec hex 16 chars micros + id (décodage strict → 422), `list_documents_keyset(pool, filters, cursor, page_size, domains) -> Result<(Vec<DocumentRow>, Option<String>, bool), Response>` : WHERE tuple `(d.created_at, d.id) < ($n::timestamptz, $n::text)` quand cursor présent, `LIMIT page_size+1`, `has_more` si n+1, `next_cursor` sur la page_size-ième ligne ; handler branché sur `GET /api/documents`. **Mettre à jour les tests existants de la liste** dans `test_documents.rs` (shape `{items, total, page}` → keyset ; les tests qui naviguent par `page=` naviguent par cursor).
- [ ] **Step 4: Run** `cargo test --test test_keyset --test test_documents --test test_search --test test_documents_v2` → **PASS** (repli search inchangé) puis suite entière `cargo test` → PASS.
- [ ] **Step 5: Docs** `docs/API.md` (contrat keyset : params, shape, breaking `page` supprimé, cursor hex micros|id) + note CHANGELOG reportée à la release.
- [ ] **Step 6: Commit** `feat(documents): pagination keyset pure (cursor, plus de OFFSET/COUNT)`.

### Task 7: Front — KeysetPagination + DocumentsView mode liste

**Files:**
- Create: `frontend/src/components/KeysetPagination.jsx`
- Modify: `frontend/src/components/DocumentsView.jsx` (mode liste : cursor + stack ; mode recherche inchangé)

**Interfaces:**
- Consumes: réponse keyset `{items, next_cursor, has_more}` (Task 6) ; réponse `/search` inchangée.
- Produces: `<KeysetPagination hasMore onPrev onNext canPrev />` (boutons hub-*, disabled, « fin de liste » quand `hasMore=false`).

- [ ] **Step 1: KeysetPagination.jsx** : deux boutons `.hub-button hub-button-secondary` (Précédent/Suivant), disabled selon `canPrev`/`hasMore`, ligne `text-muted text-xs` « Fin de la liste » quand `!hasMore`. Classes réelles HUBCSS uniquement (lint-classes).
- [ ] **Step 2: DocumentsView.jsx** mode liste : `const [cursorStack, setCursorStack] = useState([])` + `cursor = cursorStack.at(-1) ?? ''` ; queryKey `['documents', filtres, cursor]` ; endpoint passe `cursor` (+ `page_size: 20`) ; « Suivant » → push du `next_cursor` reçu ; « Précédent » → pop ; changement de filtre → stack vide. Mode recherche : `Pagination` actuel conservé tel quel (`total` Meili).
- [ ] **Step 3: Vérifier** `cd frontend && npm run build` → OK ; `make lint-classes` → **0 classe fantôme** ; suite backend entière → PASS.
- [ ] **Step 4: Commit** `feat(front): pagination keyset en mode liste (précédent/suivant, fin de liste)`.

### Task 8: Vérification finale (verify-feature Docker + bench)

**Files:** aucun (cycle de vérification uniquement)

- [ ] **Step 1: Suite backend complète** `cargo test` → PASS (baseline : 138 + ~14 nouveaux).
- [ ] **Step 2: `make build && make up`** → images rebuildées, `docker compose up -d --scale worker=2`.
- [ ] **Step 3: Boot logs** : api logue « worker GED désactivé » ; chaque worker logue « worker GED démarré / batch=8, concurrence=2 » ; aucune erreur.
- [ ] **Step 4: Smoke API** : `curl /api/health/deps` (healthy) ; `curl '/api/documents?cursor=&page_size=5'` (JWT) → shape keyset ; naviguer avec `next_cursor` → page suivante sans doublon.
- [ ] **Step 5: Logs runtime** `docker compose logs --tail=80 api worker` → aucun nouveau WARN/ERROR.
- [ ] **Step 6: Bench** `cargo test --test test_worker bench_ingestion -- --ignored --nocapture` → pas de régression (la baseline 196,5 jobs/s reste la référence concurrence 2 ; le gain scale vient des N workers Docker, hors bench in-process).
- La release 0.6.0 (bump + CHANGELOG breaking + merge sous lock) est la finalisation hors plan (`release-on-main`).

---

## Self-review (effectuée)

1. **Spec coverage** : migration 005 (T1), lease + boot (T1), advisory lock (T2), worker-only (T3), compose/docs (T4), extraction filtres (T5), keyset + codec + tests (T6), front (T7), verify-feature + bench (T8). Release hors plan = finalisation parc. Aucun trou.
2. **Step scan** : chaque étape = une action checkable (test nommé, signature exacte, commande, commit) ; pas de « handle edge cases ».
3. **Type consistency** : `claim_jobs(pool, instance_id, lease_secs, limit)` utilisée telle quelle en T1 (tests) et T1 Step 4 (worker_loop) ; `build_documents_filters(params, domains, next_param)` en T5/T6 ; `{items, next_cursor, has_more}` constant partout.
4. **Review Focus** : 5 modes → 5 tests pinés (T6 ×3, T1 ×1, T2 ×1).
5. **Proportion** : le plan reste en signatures/assertions ; les corps ne sont écrits que pour les algorithmes non déterminés (codec hex, guard advisory lock).
