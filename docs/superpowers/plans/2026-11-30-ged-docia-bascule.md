# ged-am bascule doc-ia — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** ged-am 0.18.0 — remplacer le moteur IA interne (Ollama direct) par le service partagé **doc-ia** (M2M asynchrone : POST analyse + polling), avec dépendance déclarée (`depends.yaml`), stockage de la réponse sans le texte (`ai_suggestions`, CASCADE RGPD), et suppression complète du moteur local (conteneur `ai`, client vision Ollama, settings `GED_AI_URL/MODEL/MAX_TEXT_BYTES`).

**Architecture:** Les jobs worker `classify`/`meta` restent (conditions, gardes, events, RGPD inchangés) — seul le client change : nouveau module `docia.rs` (pattern `proxy_metier.rs` : résolution slug→URL+token, POST multipart reqwest direct car `call_discovered_service` est JSON-only, polling GET via `call_discovered_service`). Le comportement utilisateur (badges, chips, dashboard IA) est strictement identique. **Prérequis : doc-ia 0.4.0 déployé (plan `2026-11-30-docia-v04-vision.md`)**.

**Tech Stack:** Rust (axum 0.8, sqlx 0.8, reqwest 0.12 rustls, hub-client vendored M2M), wiremock, PostgreSQL 15.

**Spec:** `docs/superpowers/specs/2026-11-30-docia-branchement-ged-design.md` (§5, §7). Contrat doc-ia : spec `2026-11-23-doc-ia-design.md` §5 + implémentation doc-ia 0.3.3 (`routes/analyses.rs`).

**Worktree:** exécution dans `.worktrees/_agents/feat-docia-branchement-ged/` (branche `feat/docia-branchement-ged`).

## Global Constraints

- **Best-effort absolu** : toute panne doc-ia (connexion, 5xx, timeout de polling, `error`) → `warn!` + AUCUNE écriture + ingestion nominale. Le booléen de retour reste le contrat (`true` = écritures posées).
- **Le résultat doc-ia ne fait jamais autorité** : le `code` renvoyé est cherché dans le catalogue chargé (filtré `ext_kind`) ; l'UPDATE reste gardé par `AND type_id IS NULL` (anti-course) ; les métadonnées restent gardées (titre=filename, dates IS NULL, clés absentes + `validate_metadata`).
- **Human-in-the-loop inchangé** : flags `ai_suggested`/`ai_meta_suggested`/`ai_meta_keys`, `record_event` (`suggested`), PUT humain fait tomber les flags — aucun changement `documents.rs`/`ai_admin.rs::ai_stats`.
- **RGPD** : `recompute_for_document` après toute écriture IA ; `ai_suggestions` FK **CASCADE** sur `documents` ; résultat stocké **sans le champ `text`**.
- Settings : `GED_AI_ENABLED=1` seul active (défaut OFF) ; `GED_AI_TIMEOUT_MS` = patience **totale de polling** (défaut **60 000** — valeur prod actuelle) ; `GED_AI_URL`/`GED_AI_MODEL`/`GED_AI_MAX_TEXT_BYTES` supprimés.
- Migrations **additives et idempotentes**, en-tête `--` d'intent (conventions socle ; prochaine = **012**).
- rustls partout ; token M2M jamais loggé, jamais persisté (Registry existant).
- **Aucun changement frontend** (l'UX est identique : `aiSuggested`, `aiMetaSuggested`, `aiMetaKeys`, dashboard).
- Polling : intervalle **2 s** ; patience = `GED_AI_TIMEOUT_MS`.
- Le bump de version + CHANGELOG se fait à la merge via `release-on-main` (hors périmètre).
- Discipline `git-test-hygiene` ; `verify-feature` en fin de cycle uniquement (Task 8).

## Review Focus

1. **doc-ia down au dépôt d'un document** → document sans type ni méta, ingestion et recherche 100 % nominales, job `extract` complété. → Test `classify_service_down_leaves_untyped` (Task 3).
2. **Patience de polling dépassée** (analyse encore `running` après `GED_AI_TIMEOUT_MS`) → aucune écriture, jobs complétés normalement, `sync` enqueued. → Test `classify_poll_timeout_leaves_untyped` (Task 3).
3. **`status: skipped`** (format non analysable, Office) → aucun enrichissement, **pas de job `meta`** (miroir : `classified == false`). → Test `classify_skipped_no_meta_job` (Tasks 3+5).
4. **Code hors catalogue dans `result`** (défense en profondeur — doc-ia rejette déjà) → aucune écriture. → Test `classify_unknown_code_no_write` réécrit (Task 3).
5. **Hard-delete RGPD du document** (sweep) → la ligne `ai_suggestions` disparaît (CASCADE). → Test `ai_suggestions_cascade_on_document_delete` (Task 1).

---

### Task 1: Migration 012 `ai_suggestions` + helper `store_suggestion`

**Files:**
- Create: `backend/migrations/012_ai_suggestions.sql`
- Modify: `backend/src/ai.rs` (ajouter helper en tête de fichier, après les constantes)
- Test: `backend/tests/test_ai_classify.rs`

**Interfaces:**
- Produces: table `ai_suggestions` ; `pub async fn store_suggestion(pool: &sqlx::PgPool, document_id: &str, kind: &str, result: &serde_json::Value) -> Result<(), sqlx::Error>` (DELETE des lignes même `kind` du document puis INSERT — une ré-analyse écrase, spec §10).

- [ ] **Step 1: Migration** `012_ai_suggestions.sql` :

```sql
-- ged-am : bascule moteur doc-ia (design 2026-11-30-docia-branchement-ged) —
-- migration ADDITIVE, idempotente (conventions socle).
-- Réponse doc-ia par analyse (kind classify|meta), SANS le texte extrait
-- (arbitrage 30/11 : jamais de contenu dérivé du document hors durée de
-- vie RGPD). Suiv la durée de vie du document (CASCADE au hard-delete,
-- miroir ai_events 008).
CREATE TABLE IF NOT EXISTS ai_suggestions (
    id VARCHAR(36) PRIMARY KEY,
    document_id VARCHAR(36) NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('classify', 'meta')),
    result JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_ai_suggestions_document ON ai_suggestions(document_id);
CREATE INDEX IF NOT EXISTS idx_ai_suggestions_created ON ai_suggestions(created_at DESC);
```

- [ ] **Step 2: Test (failing)** — dans `test_ai_classify.rs` (Ctx existant) : `ai_suggestions_stored_and_overwritten` — INSERT doc, `store_suggestion(.., "classify", &json!({"a":1}))` ×2 → 1 seule ligne (écrasée) ; `store_suggestion(.., "meta", ..)` → 2 lignes (kinds distincts) ; `ai_suggestions_cascade_on_document_delete` — DELETE du document → 0 ligne `ai_suggestions`.

- [ ] **Step 3: Run** — `cargo test --test test_ai_classify ai_suggestions` → FAIL (fn absente).

- [ ] **Step 4: Implémenter** — `store_suggestion` : `DELETE FROM ai_suggestions WHERE document_id = $1 AND kind = $2` puis `INSERT INTO ai_suggestions (id, document_id, kind, result) VALUES ($3, $1, $2, $4)` (uuid v4).

- [ ] **Step 5: Run** — PASS.

- [ ] **Step 6: Commit**

```bash
git add backend/migrations/012_ai_suggestions.sql backend/src/ai.rs backend/tests/test_ai_classify.rs
git commit -m "feat(ged): migration 012 ai_suggestions (sans texte, CASCADE) + store_suggestion"
```

---

### Task 2: Module `docia.rs` — client M2M (résolution, POST multipart, polling)

**Files:**
- Create: `backend/src/docia.rs`
- Modify: `backend/src/lib.rs` (ajouter `pub mod docia;`)
- Modify: `backend/tests/common/mod.rs` (généraliser `mount_hub_m2m`)
- Test: `backend/tests/test_docia_client.rs`

**Interfaces:**
- Consumes: `state.m2m` (`Arc<hub_client m2m::M2M>` : `get_service_by_slug`, `discover_force`, `get_token`, `call_discovered_service(service_slug, endpoint, method, timeout, ResponseFormat, body)`).
- Produces:
  - `pub const DOCIA_SLUG: &str = "doc-ia";`
  - `pub struct DociaTarget { pub base_url: String, pub token: String }`
  - `pub async fn resolve_docia(state: &AppState) -> Result<DociaTarget, ()>` — miroir `proxy_metier::resolve_pm` : `get_service_by_slug(DOCIA_SLUG)` → fallback `discover_force()` → `get_token()`.
  - `pub async fn post_analysis(state: &AppState, file_bytes: Vec<u8>, filename: &str, mime: &str, profile: serde_json::Value) -> Option<String>` — reqwest multipart (part `file` bytes+mime, part `profile` JSON string), headers `Authorization: Bearer` + `X-Slug: doc-ia`, timeout `POST_TIMEOUT = 30s` → 202 : `resp["id"].as_str()` ; tout autre statut/erreur → `None`.
  - `pub async fn poll_analysis(state: &AppState, analysis_id: &str, patience_ms: u64) -> Option<serde_json::Value>` — boucle : `call_discovered_service(DOCIA_SLUG, "/api/v1/analyses/{id}", "GET", 30s, Json, None)` ; `status ∈ {done, error, skipped}` → `Some(json complet)` ; `pending/running` → sleep 2 s ; erreur réseau/404 → une re-résolution puis continuation jusqu'à échéance ; patience dépassée → `None`.
  - `pub async fn get_models(state: &AppState) -> Option<serde_json::Value>` — GET `/api/v1/models` (miroir post_analysis sans multipart), shape doc-ia `{active, installed, ollama_ok}`.
  - helper tests : `mount_hub_m2m_service(hub, slug, service_uri)` — généralisation du service découvert ; `mount_hub_m2m` existant devient wrapper `mount_hub_m2m_service(hub, "proxy-metier", uri)` (zéro breakage).

- [ ] **Step 1: Étendre le helper tests** — `common/mod.rs` : extraire la logique de `mount_hub_m2m` (l.315-357) vers `mount_hub_m2m_service(hub: &MockServer, slug: &str, service_uri: &str)` (route `/api/apps/discover` renvoie `{"services":[{"slug": <slug>, "api_url": <service_uri>, "is_shared": true, "is_healthy": true}]}`) ; `mount_hub_m2m(&hub, a, b)` = wrapper. `cargo test --test test_proxy_metier` → PASS (régression nulle).

- [ ] **Step 2: Tests (failing)** — `backend/tests/test_docia_client.rs` (Ctx : DB jetable + `mount_hub_m2m_service(&hub, "doc-ia", &ai_server.uri())` + `state_with_jwks_isolated` + wiremock `ai_server`) :
  1. `post_analysis_202_returns_id` — mock `POST /api/v1/analyses` → 202 `{"id":"a1","status":"pending"}` ; assert requête : header `Authorization: Bearer`, `X-Slug: doc-ia`, champ `profile` contient `"categories"`, champ `file` présent ;
  2. `post_analysis_500_returns_none` ;
  3. `poll_analysis_done_returns_result` — GET → 200 shape doc-ia `{"id","status":"done","processor":"text-v1","result":{...},"error":null,`+dates`} → Some` ;
  4. `poll_analysis_timeout_returns_none` — GET → toujours `{"status":"running"}`, patience 5 000 ms → `None` (~3 tours × 2 s).

- [ ] **Step 3: Run** — `cargo test --test test_docia_client` → FAIL/compile-error.

- [ ] **Step 4: Implémenter** `backend/src/docia.rs` — signatures ci-dessus ; multipart via `reqwest::multipart::{Form, Part}` (rustls) ; profile sérialisé `serde_json::to_string` ; aucun log du token.

- [ ] **Step 5: Run** — PASS.

- [ ] **Step 6: Commit**

```bash
git add backend/src/docia.rs backend/src/lib.rs backend/tests/common/mod.rs backend/tests/test_docia_client.rs
git commit -m "feat(ged): client doc-ia M2M (resolve, POST multipart, polling, models)"
```

---

### Task 3: `classify_document` sur doc-ia

**Files:**
- Modify: `backend/src/ai.rs` (réécriture `classify_document` l.235-396 ; suppression `send_chat`/`vision_chat`/`chat_payload`/`build_classify_prompt` si plus aucun usager — `send_chat`/`vision_chat` disparaissent en Task 4 quand `extract_meta` est basculée)
- Modify: `backend/src/worker.rs` (l.617-625 : appel sans image)
- Test: `backend/tests/test_ai_classify.rs`

**Interfaces:**
- Consumes: `docia::{post_analysis, poll_analysis}` (Task 2), `store_suggestion` (Task 1), `recompute_for_document` (documents.rs:109), `record_event` (ai.rs:675).
- Produces: `pub async fn classify_document(pool: &sqlx::PgPool, ged: &GedSettings, m2m: &Arc<M2M>, uploads_dir: &str, document_id: &str) -> bool` — le paramètre `image` disparaît (doc-ia rasterise lui-même).

- [ ] **Step 1: Réécrire les tests (failing)** — le Ctx de `test_ai_classify.rs` change : plus de `GED_AI_URL` dans la map settings ; à la place `mount_hub_m2m_service(&hub, "doc-ia", &ai_server.uri())` + stubs `ai_server` : `POST /api/v1/analyses` → 202 `{"id":"a1","status":"pending"}` et `GET /api/v1/analyses/a1` → 200 `done` avec `result` = `{"classification":[{"code":"facture","confidence":0.9,"alternates":[]}],"fields":{},"warnings":[],"text":"<2 Mo fictifs ignorés>"}` (helper `mount_docia_done(server, code: &str)` + variantes `skipped`/`error`). Tests à conserver/adapters (mêmes gardes) :
  1. `classify_happy_path_applies_type_and_retention` — type posé = SEED_FACTURE, `ai_suggested` true, `retention_until` recalculé, **`store_suggestion` a écrit 1 ligne `kind='classify'` dont `result` n'a PAS de clé `text`**, `ai_events` a 1 `suggested` ;
  2. `classify_service_down_leaves_untyped` — aucun stub POST (connexion refusée) → false, ligne inchangée ;
  3. `classify_poll_timeout_leaves_untyped` — GET → toujours `running`, `GED_AI_TIMEOUT_MS=5000` → false, inchangé ;
  4. `classify_skipped_no_meta_job` — GET → `skipped` → false ;
  5. `classify_error_status_no_write` — GET → `error` → false ;
  6. `classify_unknown_code_no_write` — `result.classification[0].code = "bulletin_salaire"` hors catalogue du doc `ext_kind NULL` → false, inchangé ;
  7. `classify_already_typed_no_call` — doc typé → `ai_server.received_requests()` vide ;
  8. `classify_catalogue_filtered_by_ext_kind` — corps du POST : `profile.categories` contient `facture` et **pas** `bulletin_salaire` (catégories déjà filtrées à l'envoi, miroir garde actuelle l.282-292) ;
  9. worker : `worker_hook_first_extraction_only` adapté au stub (1ʳᵉ extraction → type posé + job `meta` enqueued + `sync` enqueued ; réindex après PUT-type-NULL → **aucun** appel doc-ia) ; `worker_hook_disabled_no_call` inchangé.
  Supprimer les tests devenus sans objet côté ged-am : `classify_payload_carries_image_when_provided`, `classify_image_4xx_retries_text_only`, `classify_5xx_stops_without_retry`, `classify_timeout_stops_without_retry`, `classify_vision_only_without_text`, `classify_no_text_no_image_returns_false` (la vision est l'affaire doc-ia — couverte par son plan).

- [ ] **Step 2: Run** — FAIL (signature/corps actuels Ollama).

- [ ] **Step 3: Implémenter** — nouveau corps `classify_document` : (1) SELECT `type_id, ext_kind, stored_path, mime_type, filename FROM documents WHERE id = $1` — absent/`type_id.is_some()` → false ; (2) lire le fichier : `tokio::fs::read(uploads_dir.join(stored_path))` (miroir `extract_meta` l.489) — échec → `warn!` + false ; (3) catalogue actif filtré `ext_kind` (mêmes requêtes l.282-292) → vide → false ; (4) profile `json!({"categories": [...codes/labels...], "fields": [], "locale": "fra"})` ; (5) `post_analysis` → None → `warn!` + false ; (6) `poll_analysis(patience = ged.ged_ai_timeout_ms)` → None → `warn!` + false ; (7) `status != "done"` → `warn!` + false ; (8) `result["classification"][0]["code"]` → cherche dans le catalogue HashMap code→id — absent → `warn!` + false ; (9) UPDATE anti-course `SET type_id = $2, ai_suggested = TRUE, updated_at = NOW() WHERE id = $1 AND type_id IS NULL` (rows_affected 0 → false) ; (10) `recompute_for_document` (échec → `error!` non bloquant) + `record_event(.., "suggested", Some(code))` + `store_suggestion(pool, document_id, "classify", &result_sans_text)` → `info!` + true. Worker l.617-625 : retirer `first_page_image` et l'argument `image` (conditions d'appel inchangées : `ged.ged_ai_enabled && text_content.is_none() && type_id.is_none()`) ; l.632-647 (enqueue `meta`, condition `classified || type_id.is_some()`) inchangé.

- [ ] **Step 4: Run** — `cargo test --test test_ai_classify` → PASS ; `cargo test --test test_docia_client` → PASS.

- [ ] **Step 5: Commit**

```bash
git add backend/src/ai.rs backend/src/worker.rs backend/tests/test_ai_classify.rs
git commit -m "feat(ged): classify_document via doc-ia M2M (best-effort, gardes inchangées)"
```

---

### Task 4: `extract_meta` sur doc-ia + retrait de la vision locale

**Files:**
- Modify: `backend/src/ai.rs` (réécriture `extract_meta` l.389-668 ; suppression `send_chat`, `vision_chat`, `chat_payload`, `AiClient`, `ChatReply`, prompts système)
- Modify: `backend/src/extraction.rs` (supprimer `first_page_image` l.185-241 — plus aucun usager)
- Test: `backend/tests/test_ai_classify.rs`

**Interfaces:**
- Consumes: `docia::{post_analysis, poll_analysis}` (Task 2), `MetaSuggestion` remplie depuis `result.fields`.
- Produces: `pub async fn extract_meta(pool: &sqlx::PgPool, ged: &GedSettings, m2m: &Arc<M2M>, uploads_dir: &str, document_id: &str) -> bool` (uploads_dir toujours requis : lecture du fichier).

- [ ] **Step 1: Réécrire les tests (failing)** — stub `GET /api/v1/analyses/m1` → `done` avec `result.fields = {"titre":{"value":"Facture EDITEUR — janvier","confidence":0.8},"date_debut":{"value":"2026-01-15","confidence":0.9},"date_fin":{"value":null,"confidence":0.2},"<clé_meta>":{"value":"…","confidence":0.7}}` ; le POST est mocké avec `{"id":"m1",...}`. Tests :
  1. `meta_happy_path_writes_gardes_and_stores` — titre remplacé (doc titre=filename), dates posées, metadata clés du schema posées, `ai_meta_keys` = clés écrites, `aiMetaSuggested` true, recompute + job `sync` enqueued, `store_suggestion` `kind='meta'` **sans `text`** ;
  2. `meta_service_down_no_write` — POST sans stub → false, rien écrit ;
  3. `meta_skipped_no_write` — GET skipped → false ;
  4. `meta_titre_custom_not_overwritten` — titre ≠ filename → pas d'écriture titre (garde `titre = filename` l.534) ;
  5. `meta_dates_null_only` — date déjà posée → pas d'écrasement (garde `{column} IS NULL` l.568) ;
  6. `meta_metadata_absent_keys_only` — clé déjà présente → pas d'écriture + pas dans `ai_meta_keys` (garde l.625) ; valeur date invalide → rejetée par `validate_metadata` (miroir l.625) ;
  7. `first_page_image` — les 2 tests de rasterisation sont **supprimés** (fn retirée de extraction.rs).
  Meta_schema → profil : mapping figé — `kind text|number → ftype "text"`, `kind date → ftype "date"`, `description = label` ; fields standard `{titre:text, date_debut:date, date_fin:date}` en tête + clés du `meta_schema` du type retenu ; categories = 1 seule (le type retenu, `code = document_types.code`, `label = libelle`).

- [ ] **Step 2: Run** — FAIL.

- [ ] **Step 3: Implémenter** — `extract_meta` : SELECT doc (`type_id, ext_kind, stored_path, mime_type, filename, titre, date_debut, date_fin, metadata, ai_meta_suggested`) → déjà méta-typer ? (garde actuelle : rien à ré-écrire → false ; conserver la condition exacte actuelle) → lire fichier → SELECT `meta_schema` du type (table `document_types`, migration 009) → construire profil → POST/poll → `done` → remplir la structure `MetaSuggestion` existante depuis `result.fields` (`titre_suggere ← fields.titre.value`, dates idem, `meta` ← sous-objet des clés du schema présentes dans la réponse) → **les gardes d'écriture existantes restent mot pour mot** (l.522-650 : UPDATE titre `WHERE titre = filename`, dates `WHERE {column} IS NULL`, metadata clés absentes + `validate_metadata` + `IS NOT DISTINCT FROM`) + `ai_meta_keys` + `recompute_for_document` + enqueue job `sync` + `store_suggestion(.., "meta", &result_sans_text)`. Worker `process_job` l.535-541 : `ai::extract_meta(&state.pool, ged, &state.m2m, &state.cfg.uploads_dir, document_id)`. Supprimer `AiClient`/`send_chat`/`vision_chat`/`chat_payload`/`SYSTEM_PROMPT`/`META_SYSTEM_PROMPT`/`first_page_image` (plus aucun usager — `cargo build` le prouve).

- [ ] **Step 4: Run** — `cargo test --test test_ai_classify` → PASS ; `cargo test` → PASS.

- [ ] **Step 5: Commit**

```bash
git add backend/src/ai.rs backend/src/extraction.rs backend/tests/test_ai_classify.rs
git commit -m "feat(ged): extract_meta via doc-ia + suppression du client vision local"
```

---

### Task 5: `ai_status` sonde doc-ia

**Files:**
- Modify: `backend/src/routes/ai_admin.rs` (réécriture `ai_status` l.47-146)
- Test: localiser le test qui pinne `ai_status` (`grep -rn "admin/ai/status" backend/tests/`) et l'adapter

**Interfaces:**
- Consumes: `docia::{resolve_docia, get_models}` (Task 2). Shape doc-ia `GET /api/v1/models` : `{"active": "docia-llm", "installed": ["docia-llm:latest"], "ollama_ok": true}`.

- [ ] **Step 1: Réécrire le test (failing)** — stub `GET /api/v1/models` sur le wiremock doc-ia (discovery `mount_hub_m2m_service`) → `enabled=true` : réponse contient `url` = **api_url du service découvert** (et non plus `ged_ai_url`), `models`/santé dérivés de `{active, installed, ollama_ok}` ; service non découvrable → `down_status` (jamais 500, convention conservée) ; `enabled=false` → réponse immédiate sans appel (miroir l.53-62).

- [ ] **Step 2: Run** — FAIL.

- [ ] **Step 3: Implémenter** — `ai_status` : `resolve_docia` → `get_models` (timeout sonde `PROBE_TIMEOUT_MS = 2000` conservé) → réponse adaptée aux champs existants du JSON (conserver le shape exposé au frontend ; `url` devient l'URL doc-ia découverte). `ai_stats` inchangé (tables locales).

- [ ] **Step 4: Run** — PASS ; `cargo test` → PASS.

- [ ] **Step 5: Commit**

```bash
git add backend/src/routes/ai_admin.rs backend/tests/
git commit -m "feat(ged): ai_status sonde doc-ia GET /api/v1/models (M2M)"
```

---

### Task 6: Dépendance doc-ia (`depends.yaml` + `push_depends`)

**Files:**
- Create: `backend/depends.yaml`
- Modify: `backend/src/main.rs` (ou le point de boot où la Registry termine son enregistrement — `grep -rn "register" backend/src/main.rs` : invoquer `push_depends` juste après le succès d'enregistrement)
- Test: `backend/tests/test_docia_client.rs`

**Interfaces:**
- Consumes: `Registry::push_depends(&self, path: &Path) -> Result<()>` (registry.rs:1024 → `POST /api/apps/dependencies`) ; format de référence : `APPS/inv-si/depends.yaml`.

- [ ] **Step 1: depends.yaml** (format inv-si) :

```yaml
# ged-am — dépendances inter-apps (convention parc, skill app-dependencies)
depends_on:
  - slug: doc-ia
    note: >
      Intelligence documentaire : classification du type + extraction de
      métadonnées (titre, dates, champs du meta_schema) via POST/GET
      /api/v1/analyses (2 analyses par document). Best-effort : ged-am
      fonctionne sans doc-ia (documents sans suggestions).
```

- [ ] **Step 2: Test (failing)** — étendre le stub Hub (`mount_hub_m2m_service`) avec la route `POST /api/apps/dependencies` → 200, compteur de réceptions ; test `push_depends_reported_at_boot` : démarrer le state (miroir boot des tests M2M) → la route a reçu 1 appel avec `doc-ia` dans le body. Best-effort : si l'appel échoue, le boot ne doit PAS échouer (test `push_depends_failure_is_tolerated` : route → 500, boot OK).

- [ ] **Step 3: Run** — FAIL (push_depends jamais invoqué).

- [ ] **Step 4: Implémenter** — après l'enregistrement M2M réussi au boot : `if let Err(e) = registry.push_depends(Path::new("depends.yaml")).await { warn!(…) }` (jamais bloquant, jamais de panic au boot).

- [ ] **Step 5: Run** — PASS.

- [ ] **Step 6: Commit**

```bash
git add backend/depends.yaml backend/src/main.rs backend/tests/test_docia_client.rs
git commit -m "feat(ged): dépendance doc-ia déclarée (depends.yaml + push_depends au boot)"
```

---

### Task 7: Nettoyage du moteur local (settings, compose, env, Makefile, README)

**Files:**
- Modify: `backend/src/settings.rs` (champs `ged_ai_url`/`ged_ai_model`/`ged_ai_max_text_bytes` + lignes `from_lookup` l.142-149 + test `ai_defaults_are_v2` l.184-189)
- Modify: `docker-compose.yml` (service `ai` l.98-139, volume `ollama_data` l.449-452, env `GED_AI_*` api l.206-212 / worker l.326-332)
- Modify: `.env.example` (section IA l.151-161)
- Modify: `Makefile` (`ai-pull` l.284-292 + `GED_AI_MODEL_TAG`, `.PHONY` l.27)
- Modify: `README.md` (section « Classification IA » l.168+)
- Test: `backend/tests/test_ai_classify.rs`

**Interfaces:**
- Consumes: Tasks 3-5 (plus aucun usager des champs supprimés — `cargo build` doit le prouver avant de les retirer).

- [ ] **Step 1: Vérifier les usages morts** — `grep -rn "ged_ai_url\|ged_ai_model\|ged_ai_max_text_bytes" backend/src/` → doit être vide (hors settings.rs). Si non vide : arrêter, corriger d'abord.

- [ ] **Step 2: Settings** — retirer les 3 champs + 3 lignes `from_lookup` ; `ged_ai_timeout_ms` défaut `get_or_parse(&lookup, "GED_AI_TIMEOUT_MS", 60_000)` ; commentaires doc mis à jour (`GED_AI_TIMEOUT_MS` = patience totale polling ; moteur = service doc-ia via M2M). Test `ai_defaults_are_v2` → `ai_defaults_docia` : `!ged.ged_ai_enabled`, `ged.ged_ai_timeout_ms == 60_000` (les assertions sur url/model/max_text supprimées).

- [ ] **Step 3: Compose** — retirer le service `ai` (l.98-139), le volume `ollama_data` (l.449-452), les env `GED_AI_URL/MODEL/MAX_TEXT_BYTES` sur `api` et `worker` (garder `GED_AI_ENABLED` + `GED_AI_TIMEOUT_MS` avec défauts `${GED_AI_ENABLED:-0}` / `${GED_AI_TIMEOUT_MS:-60000}`) ; commentaire du profil supprimé. Vérifier : `docker compose config --quiet` ; `docker compose config --services` ne liste plus `ai` (aucun profil restant).

- [ ] **Step 4: .env.example** — section réécrite :

```bash
# === Intelligence documentaire (doc-ia, service partagé du parc) ===
# Prérequis : doc-ia 0.4.0+ déployé et enregistré au Hub (IS_SHARED).
# GED_AI_ENABLED=1 → le worker envoie chaque nouveau document à doc-ia
# (classification du type + métadonnées, polling, best-effort).
#GED_AI_ENABLED=0
#GED_AI_TIMEOUT_MS=60000
```

- [ ] **Step 5: Makefile** — retirer `ai-pull` + `GED_AI_MODEL_TAG` (l.284-292) et de `.PHONY`.

- [ ] **Step 6: README** — section « Classification IA » réécrite : branchement doc-ia (service partagé du parc, 100 % local, GPU chez doc-ia), prérequis (doc-ia 0.4.0+ enregistré Hub, `GED_AI_ENABLED=1`), comportement identique (première extraction, badge « suggéré », jamais de re-classement, rétention recalculée), panne (best-effort), confidentialité (le fichier transite vers doc-ia, purgé après analyse, rétention résultat 90 j, réseau interne).

- [ ] **Step 7: Run** — `cargo test` → PASS ; `docker compose config --quiet` → OK.

- [ ] **Step 8: Commit**

```bash
git add backend/src/settings.rs docker-compose.yml .env.example Makefile README.md backend/tests/test_ai_classify.rs
git commit -m "refactor(ged): retrait du moteur IA local — bascule nette vers doc-ia"
```

---

### Task 8: Vérification finale (cycle app + doc-ia réel)

**Files:** aucun (vérification ; fixes = commits dédiés `fix(ged): …`).

**Interfaces:**
- Consumes: Tasks 1-7 ; skill app `verify-feature` ; **doc-ia 0.4.0 déployé** (Plan A).

- [ ] **Step 1: Cycle Docker** — `verify-feature` : rebuild, migration 012 appliquée au boot (logs propres), health OK.

- [ ] **Step 2: Suite complète** — `cargo test` → PASS (récapitulatif).

- [ ] **Step 3: Bascule réelle** — `.env` réel : `COMPOSE_PROFILES` retiré (ou vidé), `GED_AI_ENABLED=1`, `GED_AI_TIMEOUT_MS=60000` conservé ; `ged-am-ai` arrêté et retiré (`docker compose up -d --remove-orphans`) ; dépôt d'un PDF natif sans type → type posé + badge + job `meta` + `ai_suggestions` sans `text` ; dépôt d'un scan → idem via vision ; modifier le type → flag tombe.

- [ ] **Step 4: Fail-safe** — `docker compose stop` du conteneur api doc-ia → dépôt d'un doc → ingestion nominale, document sans suggestions, logs `warn` (pas d'erreur) ; redémarrage doc-ia.

- [ ] **Step 5: Dashboard IA** — `/api/admin/ai/status` → URL doc-ia + modèle actif ; `/api/admin/ai/stats` → compteurs `suggested` qui progressent.

- [ ] **Step 6: Pas de commit** (hors fixes). Merge vers `main` : étape 4 de `agent-isolation-git` (lock + `release-on-main` bump minor 0.18.0 + CHANGELOG + push).
