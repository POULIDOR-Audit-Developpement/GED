# Phase 2 — Provenance + callback IA vers l'app déposante : Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Toute app du parc qui dépose un document dans ged-am avec le header `X-App-Slug` reçoit, en fin de chaîne IA et avec **livraison garantie outbox**, les résultats (type, métadonnées, identité, statut) sur `POST /api/m2m/ged-results` — et `documents.source_app` trace la provenance.

**Architecture:** ged-am (Rust) : colonne `source_app` (migration 022 + backfill inv-si), header lu à l'upload, job `notify` enfilé par `meta` à sa complétion (ou par `extract` dans les branches sans méta — première extraction uniquement), traité par `process_notify` qui résout le slug par découverte Hub et enfile un POST dans l'outbox (`state.outbox.enqueue`, auth M2M régénérée à la livraison). inv-si (Python) : header ajouté au `ged_client`, endpoint récepteur `POST /api/m2m/ged-results` (gate `require_service_account`) avec upsert idempotent dans `ged_ai_results`.

**Tech Stack:** Rust (axum, sqlx, tokio), PostgreSQL, React (1 ligne panneau), Python FastAPI/SQLModel (inv-si), wiremock + PG jetable (ged-am), pytest (inv-si).

**Spec:** `docs/superpowers/specs/2026-12-20-ged-phase2-provenance-callback-design.md` (approuvée 2026-12-20, incluant le principe architecte : la GED reste générique, zéro spécialisation par app).

## Global Constraints

- **Principe architecte (utilisateur)** : la GED ne contient AUCUN code spécifique à une app déposante — slug générique (`source_app`) seulement. Toute personnalisation vit dans l'app déposante.
- Best-effort : l'enfilage et le traitement de `notify` ne font JAMAIS échouer l'ingestion ni le worker (miroir sync).
- Zéro secret dans le code : l'auth du callback est portée par l'`auth_context` de l'outbox (token M2M régénéré à la livraison).
- Callback sur **première extraction uniquement** ; jamais pour l'auto-dépôt (`source_app == app_slug`) ; jamais sans `source_app`.
- Rust : `cargo fmt` + `cargo clippy --all-targets` sans nouvelle erreur avant chaque commit. Python inv-si : suivre le style pytest existant (`backend/tests/`, conftest).
- Deux dépôts → deux worktrees isolés (`agent-isolation-git`) : ged-am `feat/phase2-provenance-callback` (créé) ; inv-si `feat/phase2-ged-results` (à créer à la Task 7).
- Les flaky `test_ai_classify` (~1/7 parallèle, ruling phase 1) : valider en `--test-threads=1` ce binaire.

## Review Focus

1. **Dépôt humain (sans header) → JAMAIS de callback** : aucun job `notify` enfilé, aucune ligne outbox. *(piné Task 3.)*
2. **Un SEUL job `notify` par ingestion** : extract (branche sans méta) ET meta ne doivent jamais enfiler tous les deux pour la même ingestion ; les branches à méta n'enfilent que via méta. *(piné Task 3 — compteur jobs `notify`.)*
3. **Réindex manager → pas de callback** : garde « première extraction » (`text_content` NULL avant extraction). *(piné Task 3.)*
4. **Échec de livraison outbox ≠ re-notification ged-am** : `process_notify` est `complete` après enqueue réussi ; les retries sont portés par l'outbox seule (job `notify` jamais re-enfilé pour la même ingestion). *(piné Task 4.)*
5. **Header `X-App-Slug` hostile** (> 100 car., caractères hors `[a-z0-9-]`) → 422 avant toute écriture, aucun fichier orphelin. *(piné Task 2.)*

---

## PARTIE A — ged-am (worktree `feat/phase2-provenance-callback`)

### Task 1: Migration 022 (source_app + event `ai_notified` + backfill) + shape `sourceApp`

**Files:**
- Create: `backend/migrations/022_source_app_notify.sql`
- Modify: `backend/src/routes/documents.rs` (`SELECT_DOCUMENT`, `DocumentRow`, `document_item_json`)
- Test: `backend/tests/test_source_app.rs` (nouveau)

**Interfaces:**
- Produces: colonne `documents.source_app VARCHAR(100) NULL` ; `DocumentRow.source_app: Option<String>` ; clé `"sourceApp"` ; event `ai_notified` au CHECK. Tasks 2, 3, 4, 5 consomment.

- [ ] **Step 1: Migration** — miroir 021 :
  `ALTER TABLE documents ADD COLUMN source_app VARCHAR(100) NULL;`
  CHECK events : ajouter `'ai_notified'` ;
  backfill : `UPDATE documents SET source_app='inv-si' WHERE source_app IS NULL AND metadata->>'source' = 'inv-si';`
- [ ] **Step 2: Test d'abord (fail)** — miroir `test_ai_opt_out.rs` : INSERT direct `source_app='inv-si'` → GET détail → `"sourceApp" == "inv-si"` ; INSERT sans → `"sourceApp" == null`.
- [ ] **Step 3: Run** → FAIL (clé absente).
- [ ] **Step 4: Implémenter** — `d.source_app` dans `SELECT_DOCUMENT` (bloc ext_*), champ `DocumentRow`, clé `"sourceApp": row.source_app`.
- [ ] **Step 5: Run** → PASS + `test_documents test_documents_v2 test_type_optional` PASS.
- [ ] **Step 6: Commit** `feat(m2m): colonne source_app + backfill inv-si + shape sourceApp (migration 022)`

### Task 2: Header `X-App-Slug` sur POST /api/documents

**Files:**
- Modify: `backend/src/routes/documents.rs` (signature handler + parse + INSERT `$21`)
- Modify: `docs/API.md` (section dépôt M2M)
- Test: `backend/tests/test_source_app.rs`

**Interfaces:**
- Consumes: Task 1.
- Produces: `source_app: Option<String>` à l'INSERT — Task 3 consomme.

- [ ] **Step 1: Test d'abord** — (a) upload multipart avec header `X-App-Slug: inv-si` → 201 + `items[0].sourceApp == "inv-si"` ; (b) sans header → `sourceApp == null` ; (c) header `GED-AM` (majuscules/underscore) → 422 « Header X-App-Slug invalide » + `COUNT(*) == 0`.
- [ ] **Step 2: Run** → FAIL ((a) : sourceApp null).
- [ ] **Step 3: Implémenter** — handler : ajouter extracteur `headers: HeaderMap` ; validation `source_app` (trim, non vide, ≤ 100, `[a-z0-9-]+`) → 422 sinon ; INSERT `, source_app` + `$21` + bind.
- [ ] **Step 4: Run** → PASS ; suites dépôt existantes PASS.
- [ ] **Step 5: docs/API.md** — section « Dépôt par une app (M2M) » : header (défaut absent = dépôt humain, convention parc ft_shares, trace incontestable = `uploaded_by`), contrat callback (Task 4), avertissement « header = engagement à implémenter le récepteur ».
- [ ] **Step 6: Commit** `feat(m2m): header X-App-Slug à l'upload (provenance de dépôt)`

### Task 3: Enfilage du job `notify` (première extraction, branches sans méta)

**Files:**
- Modify: `backend/src/worker.rs` (`run_classify_and_meta` → retourne `meta_enqueued: bool` ; branches d'extract)
- Modify: `backend/src/ai.rs` (arm `meta` de `process_job` → enqueue notify après complétion)
- Test: `backend/tests/test_source_app.rs`

**Interfaces:**
- Consumes: Task 1 (`source_app`), phase 1 (`run_classify_and_meta`).
- Produces: helper
  `async fn enqueue_notify_if_due(state, document_id, source_app: Option<&str>) -> ()`
  (gardes : `Some(slug)` && `slug != app_slug` && aucun job `notify` existant pour le doc → INSERT `jobs` type `'notify'` best-effort) ; Task 4 consomme le job.

- [ ] **Step 1: Test d'abord** — miroir `test_ai_classify` (monture IA + doc-ia mocké + PDF réel) : doc typé (source_app=`inv-si`) → extract → run meta → **1 job `notify` enfilé** ; doc sans méta (classification échouée, mock muet) → notify enfilé par extract ; compteur `notify == 1` (jamais 2) ; **réindex** (texte déjà présent, PUT re-planifié) → **0 notify** ; **auto-dépôt** (`X-App-Slug: ged-am-ws`) → 0 notify ; sans header → 0 notify.
- [ ] **Step 2: Run** → FAIL (job_type inconnu/absent).
- [ ] **Step 3: Implémenter** — `run_classify_and_meta` retourne `meta_enqueued` ; `process_extract` (branches succès/échec/skipped) : `if first_extraction && !meta_enqueued { enqueue_notify_if_due(...) }` ; `process_job` arm `meta` : après `extract_meta` → `enqueue_notify_if_due` (le job meta connaît source_app via lecture document — le helper la relit).
- [ ] **Step 4: Run** → PASS (`test_source_app`, `test_ai_classify`, `test_worker` en `--test-threads=1`).
- [ ] **Step 5: Commit** `feat(m2m): job notify enfilé en fin de chaîne IA (première extraction, app déposante uniquement)`

### Task 4: `process_notify` — callback outbox garanti

**Files:**
- Modify: `backend/src/worker.rs` (arm `notify` du dispatch + `process_notify`)
- Test: `backend/tests/test_source_app.rs`

**Interfaces:**
- Consumes: Task 3 (job `notify`), hub-client (`state.m2m.get_service_by_slug`, `state.outbox.enqueue`, trait `GuaranteeSink`).
- Produces: appel outbox `POST {base}/api/m2m/ged-results` (`target_slug` + `auth_context {"type":"m2m","slug":…}`, `max_retries=10`) + event `ai_notified`.

- [ ] **Step 1: Test d'abord** — (a) doc `source_app='inv-si'`, discovery Hub mockée avec un service `inv-si` (miroir `mount_hub_m2m_service`) → run notify → **1 ligne outbox** (`target_url` se termine par `/api/m2m/ged-results`, `target_slug='inv-si'`, payload porte `ged_document_id`/`status`/`type`), job done, event `ai_notified` ; (b) slug absent de la découverte → job re-queu (pending, attempts+1) ; (c) opt-out → payload `status='skipped'` ; (d) sans source_app → job done sans outbox.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implémenter** — arm `"notify"` du dispatch ; `process_notify` : garde source_app/self-slug → lecture document + dernier event IA (miroir ticker pour `status`) → résolution slug (fallback `discover_force`) → `enqueue` → `record_event("ai_notified", code)` → `complete_job` ; échec résolution → `fail_job(retryable)`.
- [ ] **Step 4: Run** → PASS ; `test_worker` PASS.
- [ ] **Step 5: Commit** `feat(m2m): process_notify — callback outbox garanti vers l'app déposante`

### Task 5: Front — ligne « Déposé par {sourceApp} » (panneau)

**Files:**
- Modify: `frontend/src/components/DocumentMetaPanel.jsx` (mention muted à côté de `optOutNotice`)
- Test: build + lint-classes

- [ ] **Step 1: Implémenter** — si `detail.data?.sourceApp` → `<p muted>Déposé par {sourceApp} (M2M)</p>` (même pattern que `optOutNotice`, phase 1).
- [ ] **Step 2: Vérifier** — `npm run build` + `npm run lint:classes` OK.
- [ ] **Step 3: Commit** `feat(m2m): provenance de dépôt visible dans le panneau`

### Task 6: Vérification complète ged-am

- [ ] **Step 1:** `cargo fmt --check` + `cargo clippy --all-targets` (0 erreur) + **suite complète** `cargo test` (HUB_TEST_DATABASE_URL) → 0 FAILED ; `test_ai_classify` en `--test-threads=1` si flake.
- [ ] **Step 2:** boot Docker du worktree (`.env` dédié `APP_SLUG=ged-am-ws2`, ports libres, sous-réseau libre) → health + migration 022 en base → `make down`.
- [ ] **Step 3:** Commit éventuel + ledger.

---

## PARTIE B — inv-si (worktree `feat/phase2-ged-results` à créer à la Task 7)

### Task 7: Isolation inv-si + migration 030 + modèle `GedAiResult`

**Files:**
- Create (repo inv-si): `backend/migrations/030_ged_ai_results.sql`
- Modify: `backend/models.py` (SQLModel `GedAiResult`)

**Interfaces:**
- Produces: table `ged_ai_results` (id, ged_document_id UNIQUE, status, payload JSONB, received_at) + modèle. Task 8 consomme.

- [ ] **Step 1:** `cd APPS/inv-si && bash ../../scripts/parc-isolate feat/phase2-ged-results "Phase 2: réception des résultats IA ged-am"` ; copier la spec ged-am (référence) dans `docs/` si le repo en a un, sinon la citer dans le commit.
- [ ] **Step 2: Migration** — miroir 029 (idempotente) :
  `CREATE TABLE IF NOT EXISTS ged_ai_results (id SERIAL PRIMARY KEY, ged_document_id VARCHAR(36) NOT NULL UNIQUE, status VARCHAR(20), payload JSONB NOT NULL, received_at TIMESTAMPTZ NOT NULL DEFAULT NOW());`
- [ ] **Step 3: Modèle SQLModel** dans `models.py` (miroir `OrderDocument`) + schéma pydantic `GedAiResultPayload` dans `schemas.py` (`ged_document_id: str` requis, reste optionnel).
- [ ] **Step 4: Commit** (repo inv-si) `feat(ged): table ged_ai_results + schéma payload (migration 030)`

### Task 8: Endpoint `POST /api/m2m/ged-results`

**Files:**
- Modify: `backend/routes/m2m.py` (endpoint + `get_session` pour l'upsert)
- Test: `backend/tests/test_m2m_ged_results.py` (nouveau, miroir du style existant + conftest)

**Interfaces:**
- Consumes: Task 7 (modèle + schéma), `require_service_account` (hub_auth).

- [ ] **Step 1: Test d'abord (fail)** — (a) sans token SA → 401 ; (b) token SA + payload valide → 200 `{"received": true}` + 1 ligne en base ; (c) même payload 2× → **1 ligne** (upsert) ; (d) `ged_document_id` absent → 422.
- [ ] **Step 2: Run** → FAIL (route absente).
- [ ] **Step 3: Implémenter** — endpoint `@router.post("/api/m2m/ged-results")` avec `Depends(require_service_account())` + `Session` : upsert (`SELECT` par `ged_document_id` → update payload/status/received_at, sinon INSERT), `{"received": true}`.
- [ ] **Step 4: Run** `pytest backend/tests/test_m2m_ged_results.py` → PASS ; suite inv-si existante PASS.
- [ ] **Step 5: Commit** `feat(ged): réception des résultats IA ged-am (M2M, idempotent)`

### Task 9: Header `X-App-Slug` dans ged_client + vérification inv-si

**Files:**
- Modify: `backend/services/ged_client.py` (upload : `headers={"X-App-Slug": "inv-si"}` via `call_api`)

- [ ] **Step 1: Implémenter** — `upload_ged_document` passe le header (kwarg `headers` déjà supporté par `call_api`).
- [ ] **Step 2: Test** — unitaire : l'appel d'upload construit bien le header (miroir du style de test ged_client existant, sinon test minimal par inspection du payload construit).
- [ ] **Step 3:** `pytest backend/tests` → PASS.
- [ ] **Step 4: Commit** `feat(ged): X-App-Slug sur les dépôts ged-am (contrat provenance)`

### Task 10: Merge + releases des deux dépôts

- [ ] **Step 1:** inv-si : merge sérialisé sous lock + `release-on-main` (bump patch/minor selon l'historique inv-si + CHANGELOG technique) + push + cleanup worktree.
- [ ] **Step 2:** ged-am : idem (bump **minor** — nouvelle fonctionnalité → 0.31.0 + CHANGELOG).
- [ ] **Step 3:** déploiement stack ged-am + inv-si (build/up), health des deux, migration 030 appliquée côté inv-si.

## Self-Review (fait à l'écriture)

- **Spec coverage** : provenance (T1-T2), enfilage notify (T3), callback outbox (T4), UI (T5), docs (T2), inv-si émission (T9) + réception (T7-T8), principe générique respecté (aucun code inv-si spécifique dans ged-am — slug seul). Backfill (T1). ✓
- **Step scan** : chaque step = une action ; signatures/interfaces épinglées (`enqueue_notify_if_due`, `meta_enqueued`, payload callback). ✓
- **Type consistency** : `source_app`/`sourceApp`, `ai_notified`, `/api/m2m/ged-results`, `ged_document_id` — identiques partout. ✓
- **Review Focus** : 5 lignes, chacune pinée (T2.5, T3, T4). ✓
- **Proportion** : plan ≈ taille de la spec. ✓
