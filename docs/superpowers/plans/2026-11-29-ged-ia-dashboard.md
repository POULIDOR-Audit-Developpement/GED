# Tableau de bord IA admin — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Visibilité ops de la classification IA : endpoint statut Ollama (sonde best-effort), stats avec vrai taux d'acceptation (table `ai_events`), onglet « IA » dans AdminView — garde ADMIN, 100 % HUBCSS.

**Architecture:** Nouveau module `ai_admin.rs` (routeur admin mergé dans `ged_router`, sonde reqwest timeout 2 s miroir `health.rs`), instrumentation best-effort des events dans `ai.rs::classify_document` (worker → `suggested`) et `update_document` (PUT → `accepted`/`corrected`/`cleared`), migration 008 additive, onglet 4e position dans `AdminView` avec `useApiQuery`.

**Tech Stack:** Rust (axum + sqlx + reqwest/rustls), React JSX (HUBCSS, Lucide), wiremock, PostgreSQL.

**Spec:** `docs/superpowers/specs/2026-11-29-ged-ia-dashboard-design.md`

## Global Constraints

- Garde `RoleLevel::ADMIN` miroir `documents_admin_router` (documents.rs, `route_layer(Extension(require_role(RoleLevel::ADMIN)))`) sur les DEUX endpoints.
- Sonde Ollama **jamais 500** : injoignable/timeout → 200 + `container.up=false`, listes vides (miroir `health/deps`, timeout 2 s).
- Events **best-effort** : échec INSERT → `warn!`, jamais bloquant (worker ni PUT).
- Tous les agrégats comptent les documents **vivants uniquement** (`deleted_at IS NULL`, JOIN documents) — ruling builder-check inscrit au design.
- Migration 008 **additive, idempotente** (`IF NOT EXISTS`), en-tête `--` d'intent.
- Sémantique events PUT : tracé UNIQUEMENT si `input.type_id.is_some() && row.ai_suggested` ; `accepted` si `new_type_id == row.type_id`, `corrected` sinon (type_code = NOUVEAU code), `cleared` si `new_type_id` null (type_code = ANCIEN code).
- Front : tokens/classes HUBCSS uniquement (`hub-panel`, `hub-badge`, `hub-table`, `hub-stat-card`…), Lucide + `hub-icon`, pas d'emoji, pas de polling automatique (chargement à l'ouverture + bouton Actualiser), `npm run build` + `npm run lint:classes` verts.
- Tests : IA mockée PAR test (wiremock ; jamais d'Ollama réel) ; PostgreSQL réel jetable, skip gracieux sans `HUB_TEST_DATABASE_URL` (miroir `test_ai_classify.rs`).
- Bump + CHANGELOG à la merge via `release-on-main` (hors périmètre).

## Review Focus

1. **Ollama injoignable** : `/api/admin/ai/status` répond 200 + `container.up=false` (jamais 500) → test `status_ollama_down_still_200` (Task 3).
2. **GED_AI_ENABLED=0** : réponse immédiate `enabled:false` sans sonde → test `status_disabled_no_probe` (Task 3).
3. **Event best-effort** : un INSERT d'event qui échoue (FK inexistante) ne casse ni classification ni PUT → test `record_event_missing_doc_is_quiet` (Task 1) + lecture du code worker/PUT (Task 2-3).
4. **Docs soft-deletés exclus des KPI** : un doc suggestion-posée-puis-soft-deleté ne compte ni dans `pending` ni dans les agrégats d'events → test `stats_excludes_soft_deleted` (Task 3).
5. **Sémantique fine des events PUT** : `accepted`/`cleared` portent l'ANCIEN code, `corrected` porte le NOUVEAU → tests `put_ai_events_accepted_corrected_cleared` (Task 3).
6. **Garde** : token `user` (non-admin) → 403 sur `/api/admin/ai/status` ET `/api/admin/ai/stats` → test `admin_guard_403` (Task 3).

---

### Task 1: Migration 008 `ai_events` + helper `record_event`

**Files:**
- Create: `backend/migrations/008_ai_events.sql`
- Modify: `backend/src/ai.rs` (fin de fichier : helper pub)
- Create: `backend/tests/test_ai_admin.rs`

**Interfaces:**
- Produces (consommés par Tasks 2/3/4) : table `ai_events(id VARCHAR(36) PK, document_id VARCHAR(36) NOT NULL REFERENCES documents(id) ON DELETE CASCADE, event TEXT NOT NULL CHECK IN ('suggested','accepted','corrected','cleared'), type_code TEXT, created_at TIMESTAMPTZ NOT NULL DEFAULT NOW())` + index `(document_id)`, `(created_at DESC)` ; `pub async fn record_event(pool: &sqlx::PgPool, document_id: &str, event: &str, type_code: Option<&str>)` — best-effort (uuid4 interne, échec → `warn!`, jamais d'erreur retournée).

- [ ] **Step 1: Migration** `backend/migrations/008_ai_events.sql` (exact du design « Le decided-how » : CREATE TABLE IF NOT EXISTS + 2 CREATE INDEX IF NOT EXISTS, en-tête `--` d'intent IA dashboard).

- [ ] **Step 2: Helper** dans `ai.rs` :

```rust
/// Trace un événement IA (best-effort : échec → warn!, jamais bloquant —
/// même sémantique que le reste de l'IA). Consumé par classify_document
/// (worker) et update_document (PUT).
pub async fn record_event(pool: &sqlx::PgPool, document_id: &str, event: &str, type_code: Option<&str>)
```

 Corps : INSERT `ai_events (id, document_id, event, type_code) VALUES (uuid::new_v4(), $1, $2, $3)` ; `Err(err) => warn!("🤖 event {event} {document_id} : {err}")`.

- [ ] **Step 3: Tests (failing)** — `backend/tests/test_ai_admin.rs`, Ctx miroir de `test_ai_classify.rs::mount()` (copie locale : setup_test_db + mount_meili + state_with_jwks + grant_domains chef/alice + tokens manager/admin/user — le token ADMIN : `common::token_for(&key, "chef", "admin")`) :

```rust
#[tokio::test]
async fn migration_008_and_record_event() {
    // mount() → table ai_events existe (information_schema) ;
    // record_event(pool, doc_id, "suggested", Some("facture")) → 1 ligne
    // (event, type_code, document_id) relue par SELECT.
}

#[tokio::test]
async fn record_event_missing_doc_is_quiet() {
    // document_id inexistant (FK) → record_event ne panique PAS, ne
    // remonte pas (0 lignes en base) — Review Focus 3.
}
```

- [ ] **Step 4: Run** — `cargo test --manifest-path backend/Cargo.toml --test test_ai_admin` → FAIL (helper/table absents) puis implémenté → PASS.

- [ ] **Step 5: Commit** — `feat(ged): migration 008 ai_events + helper record_event (dashboard IA)`

---

### Task 2: Event `suggested` côté worker

**Files:**
- Modify: `backend/src/ai.rs` (`classify_document`, branche `Ok(res) if res.rows_affected() == 1` — à côté de `recompute_for_document`)
- Modify: `backend/tests/test_ai_admin.rs`

**Interfaces:**
- Consumes: `record_event` (Task 1).
- Produces: chaque classification réussie trace `('suggested', <type_code>)`.

- [ ] **Step 1: Test (failing)** — `classify_traces_suggested_event` : miroir `classify_happy_path` de test_ai_classify (mock wiremock chat → `{"type_code":"facture"}`, doc sans type) → après `classify_document` : SELECT `ai_events` WHERE document_id → exactement 1 ligne `event='suggested'`, `type_code='facture'`.

- [ ] **Step 2: Run** → FAIL (0 lignes).

- [ ] **Step 3: Implémenter** — dans le succès (après `recompute_for_document`, avant `info!`) : `record_event(pool, document_id, "suggested", Some(&suggestion.type_code)).await;`

- [ ] **Step 4: Run** → PASS ; suite complète `cargo test` → PASS (le test `classify_happy_path` existant de test_ai_classify ne doit PAS casser : il n'inspecte pas ai_events).

- [ ] **Step 5: Commit** — `feat(ged): trace suggested dans ai_events à la classification (dashboard IA)`

---

### Task 3: Events PUT + endpoints `/api/admin/ai/status` et `/api/admin/ai/stats`

**Files:**
- Create: `backend/src/routes/ai_admin.rs`
- Modify: `backend/src/routes/mod.rs` (`mod ai_admin;` + `.merge(ai_admin::ai_admin_router(state))` dans `ged_router`)
- Modify: `backend/src/routes/documents.rs` (`update_document`, après l'UPDATE réussi — miroir du bloc hook rétention)
- Modify: `backend/tests/test_ai_admin.rs`

**Interfaces:**
- Consumes: `record_event` (Task 1) ; `GedSettings` (ged_ai_enabled/url/model) ; `RoleGuard` + `require_role(RoleLevel::ADMIN)` (hub-client::auth).
- Produces: `pub fn ai_admin_router(state: Arc<AppState>) -> Router` — `GET /api/admin/ai/status` + `GET /api/admin/ai/stats`, shapes EXACTES du design (« Le decided-how »).

- [ ] **Step 1: Tests (failing)** — dans `test_ai_admin.rs` :

```rust
#[tokio::test]
async fn status_ollama_up() {
    // wiremock : GET /api/ps → {"models":[{"name":"qwen2.5:3b-instruct",
    //   "size_vram":2946822144,"expires_at":"2026-11-29T12:00:00Z"}]}
    // GET /api/tags → {"models":[{"name":"qwen2.5:3b-instruct","size":1929912432},
    //   {"name":"qwen2.5vl:7b","size":6442450944}]}
    // GET /api/admin/ai/status (token ADMIN) → 200 ; enabled==true ;
    // container.up==true ; loaded.len()==1 avec name + size_vram_bytes==2946822144 ;
    // available.len()==2. (Review Focus : statut 200 quoi qu'il arrive.)
}

#[tokio::test]
async fn status_ollama_down_still_200() {
    // AUCUN mock sur le serveur IA → 200, container.up==false, loaded vide,
    // available vide (Review Focus 1).
}

#[tokio::test]
async fn status_disabled_no_probe() {
    // mount(enabled=false) → enabled==false, loaded vide, received_requests()
    // du serveur IA VIDE (Review Focus 2).
}

#[tokio::test]
async fn stats_aggregates_and_by_type() {
    // 3 docs vivants : 1 ai_suggested=true (facture), 1 typé manuel
    // (contrat, flag false), 1 sans type ; events : suggested×3 (facture×2,
    // contrat×1), accepted×1 (facture), corrected×1 (attestation) ;
    // GET stats (ADMIN) → documents.pending==1, untyped==1, total==3 ;
    // events.suggested==3, accepted==1, corrected==1, cleared==0 ;
    // acceptance_rate==0.5 ; by_type contient facture{suggested:2,accepted:1}
    // et attestation{corrected:1}.
}

#[tokio::test]
async fn stats_excludes_soft_deleted() {
    // doc ai_suggested=true SOFT-DELETÉ (deleted_at=NOW()) + son event
    // suggested → pending ne le compte PAS, events.suggested ne le compte
    // PAS (Review Focus 4 — JOIN documents + deleted_at IS NULL).
}

#[tokio::test]
async fn put_ai_events_accepted_corrected_cleared() {
    // doc ai_suggested=true, type contrat (suggéré) :
    // PUT {"type_id": contrat} → event 'accepted' (type_code='contrat') ;
    // PUT {"type_id": facture} sur un AUTRE doc suggéré contrat → 'corrected'
    //   (type_code='facture' — le NOUVEAU code) ;
    // PUT {"type_id": null} sur un TROISIÈME doc suggéré contrat → 'cleared'
    //   (type_code='contrat' — l'ANCIEN code) ;
    // PUT sans type_id sur un 4e doc suggéré → AUCUN event (Review Focus 5).
}

#[tokio::test]
async fn admin_guard_403() {
    // token alice/user → 403 sur /api/admin/ai/status ET /stats
    // (Review Focus 6) ; pas de token → 401.
}
```

- [ ] **Step 2: Run** → FAIL (endpoints absents : 404 ; events PUT absents).

- [ ] **Step 3: Implémenter** :

  - `ai_admin.rs` : `ai_admin_router(state)` — 2 routes GET sous
    `.route_layer(Extension(require_role(RoleLevel::ADMIN)))` +
    `.with_state(state)` (miroir `documents_admin_router`) ; handlers
    `State<AppState> + Extension<Arc<GedSettings>> + _guard: RoleGuard` ;
    sonde : `reqwest::Client` timeout 2 s (const locale `PROBE_TIMEOUT_MS`),
    GET `{url}/api/ps` puis `{url}/api/tags` — miroir `probe()` de
    health.rs pour la latence ; parsing json des shapes Ollama
    (`models[].name/size_vram/expires_at` → `expires_in_seconds` = durée
    jusqu'à expires_at, null si passé/absent) ; `enabled=false` → retour
    immédiat sans sonde ; injoignable → `up:false` + listes vides.
    Stats : 2 requêtes SQL (docs vivants : `pending`/`untyped`/`total` sur
    documents ; events : JOIN documents `deleted_at IS NULL`, GROUP BY
    event ; by_type : GROUP BY type_code filtré suggested/accepted/
    corrected) ; `acceptance_rate` = accepted/(accepted+corrected) en f64,
    `Value::Null` si aucun.
  - `mod.rs` : `pub mod ai_admin;` + merge (miroir des autres).
  - `documents.rs::update_document` : après l'UPDATE réussi, bloc miroir
    du hook rétention :

    ```rust
    // Events IA (design dashboard) : tracé UNIQUEMENT si le doc portait
    // une suggestion active ET que le PUT touche le type (dual_option
    // respecté : absent = inchangé = aucun event).
    if input.type_id.is_some() && row.ai_suggested {
        let (event, code) = match (&new_type_id, row.type_code.as_deref()) {
            (Some(new), Some(old)) if new == row.type_id.as_ref().unwrap_or(new) => ("accepted", old),
            ...
        };
    }
    ```

    Sémantique exacte (Review Focus 5) : `new_type_id == row.type_id` →
    `("accepted", row.type_code)` ; `Some(new)` différent → `("corrected",
    code du NOUVEAU type)` (le handler a déjà fetché `(code, …)` dans la
    branche de validation `Some(Some)` — réutiliser) ; `None` →
    `("cleared", row.type_code)` ; puis `ai::record_event(&state.pool,
    &doc_id, event, Some(code)).await;` — best-effort (le helper logge).

- [ ] **Step 4: Run** — `cargo test --manifest-path backend/Cargo.toml --test test_ai_admin` → PASS ; `cargo test` (suite complète) → PASS.

- [ ] **Step 5: Commit** — `feat(ged): endpoints admin ai/status + ai/stats, events PUT, garde ADMIN (dashboard IA)`

---

### Task 4: Frontend — onglet « IA » dans AdminView

**Files:**
- Modify: `frontend/src/components/AdminView.jsx` (`ADMIN_TABS` l. 24-28 + rendu l. 588-590 + nouveau `AiPanel` en fin de fichier)

**Interfaces:**
- Consumes: shapes EXACTES des 2 endpoints (Task 3) ; `useApiQuery` (socle, `auth: true`).
- Produces: onglet `ai` (« IA », icône Lucide `Bot`), panneau Statut + panneau Classification.

- [ ] **Step 1: Onglet + panneau** — `ADMIN_TABS` : ajouter `{ id: 'ai', label: 'IA' }` en 4e position ; rendu `{tab === 'ai' && <AiPanel />}` ; importer `Bot` de lucide-react (badge onglet miroir des autres si les tabs portent des icônes) ; `AiPanel` :

  - Deux `useApiQuery` : `['admin','ai','status']` → `/api/admin/ai/status` et `['admin','ai','stats']` → `/api/admin/ai/stats`, `auth: true` ; bouton « Actualiser » → `refetch()` des deux (PAS de polling automatique — perf/stabilité).
  - Panneau Statut (miroir structure `SearchPurgePanel`) : badge up/down (`hub-badge-success` / `hub-badge-danger`) + latence ; table modèles chargés (`hub-table` : Modèle / VRAM / Keep-alive) ; table modèles disponibles (Modèle / Taille / état — badge warning « v2 » pour `qwen2.5vl:7b`) ; `enabled=false` → `hub-alert` info « Classification désactivée (GED_AI_ENABLED=0) ».
  - Panneau Classification : 4 `hub-stat-card` (En attente / Taux d'acceptation en % / Suggestions / Corrigées) ; table qualité par type (Type / Suggérés / Acceptés / Corrigés / Taux en `hub-badge`) ; mention « documents vivants uniquement » en `hub-font-size-sm` muted ; `data-loading`/`data-empty` des conventions pour les états.
  - Icônes : Lucide (`Bot`, `Check`, `Pencil`…) + `hub-icon` — aucun emoji.

- [ ] **Step 2: Vérifier** — `npm run build` → OK ; `npm run lint:classes` → OK.

- [ ] **Step 3: Commit** — `feat(ged-ui): onglet IA admin - statut Ollama + stats classification (dashboard IA)`

---

### Task 5: docs/API.md + Vérification finale

**Files:**
- Modify: `docs/API.md` (2 endpoints admin, shapes exactes, garde ADMIN)

**Interfaces:**
- Consumes: Tasks 1-4 ; skill app `verify-feature`.

- [ ] **Step 1: docs/API.md** — section « Administration IA » : shapes des 2 endpoints (celles du design), garde (ADMIN), sémantique des events (suggested/accepted/corrected/cleared + vivants uniquement), exemples JSON.

- [ ] **Step 2: Cycle Docker** — `verify-feature` : rebuild, migration 008 appliquée au boot (logs), health.

- [ ] **Step 3: Suite complète** — `cargo test` → PASS (récapitulatif).

- [ ] **Step 4: GPU réel** — sur la stack prod-like : `GET /api/admin/ai/status` (token admin) doit montrer `up:true`, les 2 modèles disponibles, et le 3B chargé après warm-up ; `GET /api/admin/ai/stats` sur un dépôt de test → pending/taux cohérents.

- [ ] **Step 5: Pas de commit** (hors fix dédié `fix(ged): …`).
