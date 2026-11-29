# GED IA v1 — Classification automatique des types — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Conteneur Ollama dédié + classification best-effort du type à la première extraction des nouveaux dépôts sans type : type posé automatiquement, flag `ai_suggested` jusqu'à modification humaine, RGPD identique au typage manuel, zéro impact quand désactivé.

**Architecture:** Service compose `ai` (Ollama, GPU opt-in par profil) sur le réseau interne ; nouveau module Rust `ai.rs` (client reqwest par point d'usage, miroir `meili.rs`) appelé par `process_extract` AVANT l'enqueue du `sync` (Meili indexe le type appliqué en une passe) ; garde première-extraction (`text_content IS NULL`) ; catalogue filtré `ext_kind`, réponse revalidée avant écriture.

**Tech Stack:** Rust (axum + sqlx + reqwest/rustls + PostgreSQL), Ollama (API `/v1/chat/completions`), React JSX (HUBCSS, Lucide), wiremock (tests).

**Spec:** `docs/superpowers/specs/2026-11-29-ged-ia-classification-design.md`

## Global Constraints

- **Best-effort absolu** : timeout/5xx/JSON invalide/code inconnu de l'IA → `warn!` + AUCUNE écriture + job terminé normalement. L'IA ne fait **jamais** échouer l'ingestion (miroir sémantique Meili `degraded`).
- **L'IA ne fait jamais autorité** : le code renvoyé est cherché dans le catalogue chargé ; l'UPDATE est gardé par `AND type_id IS NULL` (anti-course).
- **Garde première-extraction** : classification seulement si `text_content IS NULL` (lu AVANT l'extraction) ET `type_id IS NULL` — un type vidé par PUT n'est jamais re-posé ; une réindex admin ne re-classe pas.
- **Catalogue complet** (choix utilisateur) : types à domaine `rh`/`medicosocial` inclus ; filtre `ext_kind` miroir `check_coherence` (`None` → seuls `applies_to='both'`).
- **RGPD** : succès → `recompute_for_document(&state.pool, doc_id)` (documents.rs:109) AVANT l'enqueue du `sync`.
- Settings : défauts `GED_AI_ENABLED=0` (seul `"1"` active), `GED_AI_URL=http://ai:11434`, `GED_AI_MODEL=qwen2.5:3b-instruct`, `GED_AI_TIMEOUT_MS=10000`, `GED_AI_MAX_TEXT_BYTES=4000` — pattern `get_or`/`get_or_parse` exact de `settings.rs`.
- Compose : service `ai` sous `profiles: ["ai"]` (opt-in `COMPOSE_PROFILES=ai`), **aucun `ports`**, GPU par `deploy.resources.reservations.devices` (driver `nvidia`, count `all`, capabilities `[gpu]`), `OLLAMA_KEEP_ALIVE=30m`.
- Migrations **additives et idempotentes** (`ADD COLUMN IF NOT EXISTS`), en-tête `--` d'intent (conventions socle).
- Tests : IA mockée PAR test par wiremock (GED_AI_URL pointé sur le serveur du test) — jamais d'Ollama en test. PostgreSQL réel jetable, skip gracieux sans `HUB_TEST_DATABASE_URL` (miroir `test_worker.rs`).
- Erreurs API : shapes « pydantic-like » 422 existants ; réponses via `document_item_json` (shape unique).
- Frontend : tokens HUBCSS uniquement, Lucide + `hub-icon`, pas d'emoji, pas d'animation ; `npm run build` + `npm run lint:classes` verts à chaque tâche front.
- Le bump de version + CHANGELOG se fait à la merge via `release-on-main` (hors périmètre).

## Review Focus

1. **Type vidé par PUT puis réindex** (`enqueue_search_reindex` → job `extract`) : l'IA ne doit PAS re-typer (sinon elle contredit un choix humain). → Test `worker_hook_first_extraction_only` (Task 3, branche réindex).
2. **IA en panne au premier passage** : doc reste sans type, job `extract` complété, sync quand même enqueued. → Test `classify_ai_down_leaves_untyped` + `worker_hook_*` (Tasks 2-3).
3. **Réponse modèle malformée ou code hors catalogue** : aucune écriture, pas de 500, pas de type posé. → Test `classify_bad_json` / `classify_unknown_code` (Task 2).
4. **Doc général (`ext_kind` NULL)** : seuls les types `both` sont proposés au modèle (un type `salarie` ne doit jamais apparaître dans le prompt). → Test `classify_catalogue_filtered_by_ext_kind` (Task 2).
5. **Rétention RGPD au typage IA** : `retention_until` recalculé (sinon le doc IA-typé échappe à la purge pour toujours). → Assertion `retention_until` dans `classify_happy_path` (Task 2).
6. **GED_AI_ENABLED=0** : zéro appel HTTP IA, comportement exactement identique à aujourd'hui. → Test `worker_hook_disabled_no_call` (Task 3).

---

### Task 1: Settings GED_AI_* + migration 007 `ai_suggested`

**Files:**
- Modify: `backend/src/settings.rs` (struct `GedSettings` l. 36-73 ; `from_lookup` l. 95-126)
- Create: `backend/migrations/007_ai_suggested.sql`
- Create: `backend/tests/test_ai_classify.rs` (ce task n'y met que le test settings ; Task 2/3 l'étendent)

**Interfaces:**
- Produces (consommés par Tasks 2/3/4) : champs `GedSettings` → `ged_ai_enabled: bool`, `ged_ai_url: String`, `ged_ai_model: String`, `ged_ai_timeout_ms: u64`, `ged_ai_max_text_bytes: usize` ; colonne `documents.ai_suggested BOOLEAN NOT NULL DEFAULT FALSE`.

- [ ] **Step 1: Migration** `backend/migrations/007_ai_suggested.sql` :

```sql
-- ged-am : classification IA v1 (design 2026-11-29-ged-ia-classification) —
-- migration ADDITIVE, idempotente (conventions socle).
-- Flag de traçabilité : TRUE = type posé par le modèle IA, tombe à la
-- première modification humaine du type (PUT, cf. documents.rs).
ALTER TABLE documents ADD COLUMN IF NOT EXISTS ai_suggested BOOLEAN NOT NULL DEFAULT FALSE;
```

- [ ] **Step 2: Settings** — dans `settings.rs`, ajouter les 5 champs à `GedSettings` (doc-comments miroir du style existant) et dans `from_lookup` (avant l'accolade fermante l. 125) :

```rust
ged_ai_enabled: get_or(&lookup, "GED_AI_ENABLED", "0") != "0",
ged_ai_url: get_or(&lookup, "GED_AI_URL", "http://ai:11434"),
ged_ai_model: get_or(&lookup, "GED_AI_MODEL", "qwen2.5:3b-instruct"),
ged_ai_timeout_ms: get_or_parse(&lookup, "GED_AI_TIMEOUT_MS", 10_000),
ged_ai_max_text_bytes: get_or_parse(&lookup, "GED_AI_MAX_TEXT_BYTES", 4_000),
```

(`get_or(.., "0") != "0"` : miroir exact de `ged_worker_enabled` mais défaut **OFF**.)

- [ ] **Step 3: Test settings (failing → passing)** — `backend/tests/test_ai_classify.rs` (squelette : `mod common;` + imports `ged_am::settings::GedSettings`) :

```rust
#[test]
fn settings_defaults_ai_off() {
    let d = GedSettings::defaults();
    assert!(!d.ged_ai_enabled);
    assert_eq!(d.ged_ai_url, "http://ai:11434");
    assert_eq!(d.ged_ai_model, "qwen2.5:3b-instruct");
    assert_eq!(d.ged_ai_timeout_ms, 10_000);
    assert_eq!(d.ged_ai_max_text_bytes, 4_000);
    let on = GedSettings::from_map(&common::map(&[("GED_AI_ENABLED", "1")]));
    assert!(on.ged_ai_enabled);
}
```

- [ ] **Step 4: Run** — `cargo test --test test_ai_classify`
  Attendu : PASS (aucune DB requise pour ce test).

- [ ] **Step 5: Commit**

```bash
git add backend/src/settings.rs backend/migrations/007_ai_suggested.sql backend/tests/test_ai_classify.rs
git commit -m "feat(ged): settings GED_AI_* + migration 007 ai_suggested (fondations IA v1)"
```

---

### Task 2: Client IA `ai.rs` — `classify_document` (tests wiremock)

**Files:**
- Create: `backend/src/ai.rs`
- Modify: `backend/src/lib.rs` (l. 11 : ajouter `pub mod ai;` avant `pub mod extraction;`)
- Modify: `backend/tests/test_ai_classify.rs` (Ctx + tests wiremock)

**Interfaces:**
- Consumes: `GedSettings` (Task 1) ; `crate::routes::documents::recompute_for_document` (`pub`, documents.rs:109).
- Produces: `pub async fn classify_document(pool: &sqlx::PgPool, ged: &GedSettings, document_id: &str) -> bool` — `true` = type posé ; `pub struct AiClient` (privé interne suffit, mais `pub struct` + `from_settings` pour testabilité).

- [ ] **Step 1: Écrire les tests (failing)** — dans `test_ai_classify.rs`, `Ctx` miroir de `test_worker.rs::mount()` (l. 67+) avec un **second** wiremock pour l'IA : `ai_server: MockServer` distinct de `server` (Meili) ; settings test : `GED_AI_ENABLED=1`, `GED_AI_URL=ai_server.uri()` (insérés dans la map `ged`, miroir de `MEILI_URL` l. 80+). Helper `insert_doc(pool, ext_kind: Option<&str>, text: &str) -> String` : INSERT direct `documents` (id uuid, titre 'Doc IA', filename 'a.pdf', stored_path uuid, size_bytes 10, sha256 '0'*64, uploaded_by 'test', ext_kind, text_content=text, type_id NULL) — PAS besoin de fichier réel (classify_document lit la ligne en base, ne touche pas au disque). Helper `mock_chat(ai_server, content: &str)` : wiremock `POST /v1/chat/completions` → 200 `{"choices":[{"message":{"role":"assistant","content":content}}]}` avec capture du corps (`Matcher::body_string_contains` non requis — `Mock::expect(usize)` + `mock::matches` via `MockServer::received_requests()` pour les asserts prompt). Constantes seeds : `SEED_FACTURE = "85b08343-8246-4b7a-a371-a4559e5b5e82"` (both, retention 10 ans — migration 006), `SEED_BULLETIN = "20765de9-8f07-4dc3-b91e-90a311edf334"` (applies_to salarie). Tests :

```rust
#[tokio::test]
async fn classify_happy_path_applies_type_and_retention() {
    // doc ext_kind=None, text 'Facture 150 euros', date_debut 2026-01-15 ;
    // mock_chat(r#""{\"type_code\":\"facture\"}""#) ; classify_document → true ;
    // re-SELECT : type_id == SEED_FACTURE, ai_suggested == true,
    // retention_until == Some(2036-01-15) (facture = 10 ans, Review Focus 5).
}

#[tokio::test]
async fn classify_ai_down_leaves_untyped() {
    // AUCUN mock monté sur ai_server (GED_AI_URL pointe dessus, 404/connexion
    // refusée par wiremock sans route) ; classify_document → false ; ligne
    // inchangée (type_id NULL, ai_suggested false).
}

#[tokio::test]
async fn classify_bad_json_no_write() { /* content "voici mon avis: facture" → false, inchangé */ }

#[tokio::test]
async fn classify_unknown_code_no_write() { /* doc ext_kind=NULL (catalogue 'both' only) ;
    content {"type_code":"bulletin_salaire"} (applies_to salarie → filtré du catalogue,
    le modèle ne fait pas autorité) → false, inchangé */ }

#[tokio::test]
async fn classify_catalogue_filtered_by_ext_kind() {
    // doc ext_kind=NULL (général) ; mock + capture ;
    // corps de requête contient "facture — Facture" ET NE CONTIENT PAS
    // "bulletin_salaire" (Review Focus 4) ; + le body porte model ==
    // ged.ged_ai_model et "temperature": 0.
}

#[tokio::test]
async fn classify_already_typed_no_call() {
    // doc type_id = SEED_FACTURE → classify_document → false, ai_server
    // received_requests() vide.
}
```

- [ ] **Step 2: Run** — `cargo test --test test_ai_classify`
  Attendu : FAIL/compile-error (`ai::classify_document` absent).

- [ ] **Step 3: Implémenter** `backend/src/ai.rs` (miroir structurel de `meili.rs` : client construit PAR POINT D'USAGE, reqwest rustls, timeout porté par le client) :

  - `pub struct AiClient { http: reqwest::Client, url: String, model: String }` ;
    `from_settings(ged: &GedSettings)` : `Client::builder().timeout(Duration::from_millis(ged.ged_ai_timeout_ms))`, url trim du `/` final, model cloné.
  - Constantes : `SYSTEM_PROMPT: &str = "Tu classifies un document GED parmi une liste de types. Réponds UNIQUEMENT avec un JSON {\"type_code\": \"<code>\"}, sans aucun autre texte."` ; `#[derive(serde::Deserialize)] struct TypeSuggestion { type_code: String }`.
  - `truncate_bytes(s: &str, max: usize) -> &str` : coupe à `max` octets en reculant jusqu'à une frontière de char (`is_char_boundary`).
  - `classify_document` (l'ordre EST le comportement) :
    1. `SELECT type_id, ext_kind, text_content FROM documents WHERE id = $1` — absent/déjà typé/texte vide → `false`.
    2. Catalogue : `SELECT id, code, libelle, applies_to FROM document_types WHERE actif = TRUE` → filtre Rust miroir `check_coherence` : `ext_kind: Option<&str>` ; `None` → garde `applies_to == "both"` ; `Some(k)` → garde `applies_to == "both" || applies_to == k`. Vide → `false`.
    3. User prompt : `format!("Types possibles :\n{}\n\nTexte du document :\n{}", lignes "- {code} — {libelle}", truncate_bytes(text, ged.ged_ai_max_text_bytes))`.
    4. `POST {url}/v1/chat/completions` : `json!({"model": model, "temperature": 0, "max_tokens": 50, "messages": [{"role":"system","content":SYSTEM_PROMPT},{"role":"user","content":user_prompt}]})`. Toute erreur HTTP/timeout → `warn!` + `false`.
    5. Parse strict : `resp["choices"][0]["message"]["content"].as_str()` → trim → retirer un éventuel encadrement ` ```json `…` ``` ` → `serde_json::from_str::<TypeSuggestion>` → échec → `warn!` + `false`.
    6. Le `type_code` DOIT être une clé du catalogue (HashMap code→(id)) → absent → `warn!` + `false` (le modèle ne fait jamais autorité).
    7. `UPDATE documents SET type_id = $2, ai_suggested = TRUE, updated_at = NOW() WHERE id = $1 AND type_id IS NULL` — `rows_affected == 0` (typé entre-temps) → `false` ; sinon `recompute_for_document(pool, document_id).await` (échec → `error!` mais non bloquant) + `info!` → `true`.

- [ ] **Step 4: Run** — `cargo test --test test_ai_classify` → PASS ; `cargo test` → PASS (aucun impact sur les suites existantes).

- [ ] **Step 5: Commit**

```bash
git add backend/src/ai.rs backend/src/lib.rs backend/tests/test_ai_classify.rs
git commit -m "feat(ged): client IA classify_document - catalogue filtré, best-effort, revalidation (AI v1)"
```

---

### Task 3: Hook worker — classification à la première extraction

**Files:**
- Modify: `backend/src/worker.rs` (`process_extract` l. 546-654 : SELECT l. 553-554 ; branche `ExtractOutcome::Text` l. 583-623)
- Modify: `backend/tests/test_ai_classify.rs` (tests hook)

**Interfaces:**
- Consumes: `ai::classify_document` (Task 2) ; `ged.ged_ai_enabled` (Task 1).
- Produces: rien de nouveau (effet de bord dans le flux existant ; le `sync` enqueue à la fin de la branche Text reste la dernière étape).

- [ ] **Step 1: Écrire les tests (failing)** — ajouter à `test_ai_classify.rs` (miroir du flux `run_once` de `test_worker.rs` ; skip gracieux `has_bin("pdftotext")` — extraction réelle requise) :

```rust
#[tokio::test]
async fn worker_hook_first_extraction_only() {
    // (skip sans pdftotext) 1) doc untyped + minimal_pdf déposé (upload via
    // helpers test_worker ou INSERT + fichier écrit dans uploads dir, miroir
    // test_worker::extraction) + mock_chat happy → enqueue job extract +
    // run_once → doc type_id == SEED_FACTURE, ai_suggested true, job
    // 'sync' enqueued (Meili indexera le type).
    // 2) GARDE (Review Focus 1) : UPDATE documents SET type_id=NULL,
    // ai_suggested=FALSE ; ai_server.reset().await ; enqueue NOUVEAU job
    // extract (simule le PUT-vidage→réindex) + run_once → ai_server
    // received_requests() VIDE (text_content déjà présent → pas d'IA),
    // doc toujours untyped.
}

#[tokio::test]
async fn worker_hook_disabled_no_call() {
    // (skip sans pdftotext) settings GED_AI_ENABLED absent (=0) + mock monté
    // → run_once → received_requests() vide, doc untyped, ingestion nominale
    // (Review Focus 6).
}
```

- [ ] **Step 2: Run** — `cargo test --test test_ai_classify` → FAIL (hook absent : l'IA n'est jamais appelée, `received_requests` vide au 1)).

- [ ] **Step 3: Implémenter** dans `process_extract` :

  - SELECT initial (l. 553) étendu : `SELECT stored_path, mime_type, text_content, type_id, ext_kind FROM documents WHERE id = $1` → tuple `(String, Option<String>, Option<String>, Option<String>, Option<String>)` (le `text_content`/`type_id` lus AVANT l'extraction portent la décision).
  - Dans la branche `ExtractOutcome::Text`, après le `UPDATE text_content` réussi (l. 590-602) et AVANT le `complete_job`/enqueue `sync` (l. 603-618) :

    ```rust
    // Classification IA v1 (design 2026-11-29) : première extraction
    // (text_content NULL avant extraction — un réindex PUT n'est JAMAIS
    // re-classé) + document sans type. Best-effort : le résultat booléen
    // est ignoré, l'IA ne bloque jamais l'ingestion.
    if ged.ged_ai_enabled && text_content_was_none && type_id_was_none {
        ai::classify_document(&state.pool, ged, document_id).await;
    }
    ```

    (`text_content_was_none`/`type_id_was_none` capturés depuis le SELECT initial, avant écrasement.) Import `use crate::ai;` en tête. Branche `Skipped` (l. 624-651) : AUCUN changement (pas de texte = pas de signal).

- [ ] **Step 4: Run** — `cargo test --test test_ai_classify` → PASS ; `cargo test` → PASS.

- [ ] **Step 5: Commit**

```bash
git add backend/src/worker.rs backend/tests/test_ai_classify.rs
git commit -m "feat(ged): hook classification IA à la première extraction (garde text_content/type_id)"
```

---

### Task 4: API — `ai_suggested` exposé, PUT fait tomber le flag

**Files:**
- Modify: `backend/src/routes/documents.rs` (`DocumentRow` l. 187-222 ; `SELECT_DOCUMENT` l. 231-238 ; `document_item_json` l. 247+ ; construction réponse 201 upload (grep la construction par-fichier, fin de `upload_documents`) ; `update_document` UPDATE l. 2061-2077)
- Modify: `docs/API.md` (champ `aiSuggested`)
- Modify: `backend/tests/test_ai_classify.rs` (tests API)

**Interfaces:**
- Consumes: colonne `ai_suggested` (Task 1).
- Produces: `DocumentRow.ai_suggested: bool` ; réponse JSON `"aiSuggested": bool` (GET liste/détail, PUT, 201 upload → toujours `false` à la création).

- [ ] **Step 1: Écrire les tests (failing)** — `Ctx` API miroir des tests documents (`serve`/`state_with_jwks` de `common`) :

```rust
#[tokio::test]
async fn put_type_id_resets_ai_flag() {
    // INSERT doc type_id=SEED_FACTURE, ai_suggested=TRUE →
    // serve PUT {"type_id": null} → 200, body "aiSuggested" == false ;
    // re-INSERT flag true → PUT {"titre": "x"} (SANS type_id) →
    // body "aiSuggested" == true (inchangé) ;
    // PUT {"type_id": "<SEED_FACTURE>"} sur doc flag true → false.
}

#[tokio::test]
async fn upload_and_list_expose_ai_suggested_false() {
    // 201 upload (multipart helper common) → body[0]["aiSuggested"] == false ;
    // GET /api/documents → item "aiSuggested" présent et false.
}
```

- [ ] **Step 2: Run** — `cargo test --test test_ai_classify` → FAIL (`aiSuggested` absent des réponses).

- [ ] **Step 3: Implémenter** dans `documents.rs` :

  - `SELECT_DOCUMENT` (l. 231) : ajouter `d.ai_suggested` à la projection ; `DocumentRow` : `pub ai_suggested: bool,`.
  - `document_item_json` : `"aiSuggested": row.ai_suggested,` (clé camelCase, à côté de `searchStatus`/`retentionUntil`).
  - Réponse 201 upload : item construit à la main → ajouter `"aiSuggested": false`.
  - `update_document` : avant l'UPDATE (l. 2061), `let ai_suggested = if input.type_id.is_some() { false } else { row.ai_suggested };` ; UPDATE → `ai_suggested = $10` + `.bind(ai_suggested)` (changement OU vidage → flag tombé ; absent → inchangé, sémantique `dual_option` préservée). La réponse PUT re-lit via `SELECT_DOCUMENT` → champ automatique.
  - `docs/API.md` : documenter `aiSuggested` (bool, « type posé par la classification IA v1, false dès modification humaine du type »).

- [ ] **Step 4: Run** — `cargo test --test test_ai_classify` → PASS ; `cargo test` → PASS (suites v2/type_optional inchangées).

- [ ] **Step 5: Commit**

```bash
git add backend/src/routes/documents.rs docs/API.md backend/tests/test_ai_classify.rs
git commit -m "feat(ged): ai_suggested exposé API - PUT type fait tomber le flag (AI v1)"
```

---

### Task 5: Compose opt-in + .env.example + Makefile + README

**Files:**
- Modify: `docker-compose.yml` (nouveau service `ai` ; env `GED_AI_*` sur `api` l. 106-162 et `worker` l. 230-275 ; volume l. 383-391)
- Modify: `.env.example` (section GED, après les blocs worker l. 109-146)
- Modify: `Makefile` (cible `ai-pull`)
- Modify: `README.md` (section « Classification IA (v1) »)

**Interfaces:**
- Consumes: rien (déploiement).
- Produces: service `ai` joignable sur `http://ai:11434` du réseau interne ; `make ai-pull` (défaut `qwen2.5:3b-instruct`, surcharge `MODEL=` ou `GED_AI_MODEL` du `.env`).

- [ ] **Step 1: Service `ai`** — insérer entre `meilisearch` et `api` (miroir style/commentaires du service meilisearch) :

```yaml
  # === IA (v1 — classification des types, Ollama GPU, OPT-IN) ===
  # PROFIL "ai" : n'instancié QUE si COMPOSE_PROFILES contient "ai"
  # (.env) — un déploiement sans GPU/cette fonction démarre exactement
  # comme avant. Réseau INTERNE (aucun ports) ; modèles persistés dans
  # le volume ; OLLAMA_KEEP_ALIVE garde le modèle chargé (pas de
  # cold-start timeout après idle). Le worker ne dépend PAS de ce
  # service : GED_AI_ENABLED=0 ou conteneur down = documents sans type,
  # ingestion nominale (best-effort, miroir Meili).
  ai:
    image: ollama/ollama:<TAG FIGÉ AU MOMENT DE L'IMPLÉMENTATION — jamais latest>
    profiles: ["ai"]
    container_name: ${APP_SLUG:-ged-am}-ai
    environment:
      - OLLAMA_KEEP_ALIVE=30m
    volumes:
      - ollama_data:/root/.ollama
    healthcheck:
      test: ["CMD", "ollama", "list"]
      interval: 30s
      timeout: 10s
      retries: 5
    networks:
      - app-network
    restart: unless-stopped
    deploy:
      resources:
        limits:
          memory: 8G
        reservations:
          devices:
            - driver: nvidia
              count: all
              capabilities: [gpu]
    logging:
      driver: "json-file"
      options:
        max-size: "10m"
        max-file: "3"
    security_opt:
      - no-new-privileges:true
    cap_drop:
      - ALL
```

  Volume (bloc `volumes` l. 383+) : `ollama_data: { name: ${APP_SLUG:-ged-am}-ollama-data }`.
  NOTE (design « laissé au builder ») : si le premier boot GPU réel exige un cap de plus que `cap_drop: ALL`, l'ajouter ici en le commentant (audit #21 : justification obligatoire).

- [ ] **Step 2: Env `GED_AI_*`** — sur `api` ET `worker` (même bloc) :

```yaml
      # Classification IA v1 (design 2026-11-29) — best-effort, OFF par
      # défaut. Le conteneur ai n'existe QUE sous le profil compose "ai".
      - GED_AI_ENABLED=${GED_AI_ENABLED:-0}
      - GED_AI_URL=${GED_AI_URL:-http://ai:11434}
      - GED_AI_MODEL=${GED_AI_MODEL:-qwen2.5:3b-instruct}
      - GED_AI_TIMEOUT_MS=${GED_AI_TIMEOUT_MS:-10000}
      - GED_AI_MAX_TEXT_BYTES=${GED_AI_MAX_TEXT_BYTES:-4000}
```

- [ ] **Step 3: `.env.example`** — section (commentée, style existant) :

```bash
# === Classification IA v1 (OPTIONNEL — GPU requis côté hôte) ===
# Activation en 3 temps : 1) COMPOSE_PROFILES=ai  2) GED_AI_ENABLED=1
# 3) make ai-pull (télécharge le modèle, ~2 Go). Sans activation, le
# comportement est strictement identique à avant (aucun conteneur ai).
#COMPOSE_PROFILES=
#GED_AI_ENABLED=0
#GED_AI_URL=http://ai:11434
#GED_AI_MODEL=qwen2.5:3b-instruct
#GED_AI_TIMEOUT_MS=10000
#GED_AI_MAX_TEXT_BYTES=4000
```

- [ ] **Step 4: Makefile** — cible (après `test-docker` l. 189, style `##` help) :

```make
GED_AI_MODEL_TAG ?= $(shell grep -E '^GED_AI_MODEL=' .env 2>/dev/null | cut -d= -f2-)
ifeq ($(strip $(GED_AI_MODEL_TAG)),)
GED_AI_MODEL_TAG = qwen2.5:3b-instruct
endif
ai-pull: ## Télécharger le modèle IA dans le conteneur ai (profil "ai" actif requis)
	docker compose exec ai ollama pull $(GED_AI_MODEL_TAG)
```

- [ ] **Step 5: Vérifier le contrat compose**

```bash
docker compose config --services | grep -c '^ai$'          # Attendu : 0 (profil off)
COMPOSE_PROFILES=ai docker compose config --services | grep -c '^ai$'   # Attendu : 1
```

- [ ] **Step 6: README** — section « Classification IA (v1) » : activation 3 temps (ci-dessus), panne IA = documents sans type (jamais bloquant), badge « suggéré » (modifiable = validé), note confidentialité (100 % local, GPU de l'hôte), lien design doc.

- [ ] **Step 7: Commit**

```bash
git add docker-compose.yml .env.example Makefile README.md
git commit -m "feat(ged): service compose ai (Ollama GPU opt-in) + config GED_AI_* + make ai-pull"
```

---

### Task 6: Frontend — badge « suggéré »

**Files:**
- Modify: `frontend/src/components/DocumentsTable.jsx` (cellule badge type l. 113-115 ; imports lucide en tête)

**Interfaces:**
- Consumes: `doc.aiSuggested` (Task 4).

- [ ] **Step 1: Badge** — dans la cellule type, icône Lucide `Bot` (déjà dans les imports du fichier sinon l'ajouter) à côté du libellé, UNIQUEMENT quand `aiSuggested` ET type présent (un « Sans type » n'est jamais suggéré) :

```jsx
<span
  className="hub-badge hub-badge--pill"
  title={doc.aiSuggested && doc.type_libelle
    ? 'Type proposé par l\'IA — modifiez le type pour valider'
    : undefined}
>
  {doc.type_libelle || 'Sans type'}
  {doc.aiSuggested && doc.type_libelle && (
    <Bot size={14} className="hub-icon" aria-hidden="true" />
  )}
</span>
```

(span en `display: inline-flex; gap: var(--hub-space-1)` si l'empilement vertical apparaît — via classe CSS dédiée dans `src/styles/index.css`, jamais de style inline massif.)

- [ ] **Step 2: Vérifier** — `npm run build` → OK ; `npm run lint:classes` → OK.

- [ ] **Step 3: Commit**

```bash
git add frontend/src/components/DocumentsTable.jsx frontend/src/styles/index.css
git commit -m "feat(ged-ui): badge type suggéré par l'IA (icône Bot, titre explicatif)"
```

---

### Task 7: Vérification finale (cycle app + GPU réel)

**Files:** aucun (vérification ; fix éventuels = commits dédiés `fix(ged): ...`).

**Interfaces:**
- Consumes: Tasks 1-6 ; skill app `verify-feature`.

- [ ] **Step 1: Cycle Docker** — invoquer `verify-feature` : rebuild, migration 007 appliquée au boot (logs propres), health endpoints OK.

- [ ] **Step 2: Suite complète** — `cargo test` → PASS (récapitulatif dans la réponse).

- [ ] **Step 3: GPU réel (hôte RTX 3090)** — `COMPOSE_PROFILES=ai GED_AI_ENABLED=1 docker compose up -d` puis `make ai-pull` :
  1. Conteneur `ai` healthy (`ollama list` montre le modèle) ;
  2. **Vérifier `cap_drop: ALL`** : si le conteneur crash au boot GPU, ajouter le cap minimum requis avec commentaire d'justification (design le prévoit) ;
  3. Déposer un PDF de test SANS type → worker log `🤖 Type … proposé` → badge type + icône Bot dans la liste ;
  4. Modifier le type via l'édition → icône disparaît ;
  5. `docker compose stop ai` + dépôt sans type → doc reste sans type, ingestion et recherche nominales ;
  6. `docker compose config --services` sans profil → pas de service `ai` (état redeployable tel quel).

- [ ] **Step 4: Pas de commit** (hors fixes).
