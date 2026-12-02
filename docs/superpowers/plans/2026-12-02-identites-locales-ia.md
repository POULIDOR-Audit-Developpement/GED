# Identités locales + rattachement IA hybride — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** La GED ne dépend plus de Philia/proxy-metier : clients/salariés = entités locales CRUD, rattachement IA hybride (auto si match exact connu, suggestion sinon, création confirmée 1 clic).

**Architecture:** Réintroduction de la table `persons` (schéma v0.3) + socle `ext_*` conservé avec `ext_source='local'`. Nouveau job worker `identity` (scan local exact normalisé du `text_content`, puis candidat doc-ia best-effort) stockant ses non-décisions dans `ai_suggestions` kind `identity`. Front : recherche locale + création inline, carte suggestion, admin « Personnes ».

**Tech Stack:** Rust/Axum + sqlx (PostgreSQL), React + Vite + `@poulidor/hub-socle` (useApiQuery/useApiMutation), Meilisearch (sync jobs), harness tests `common/`.

**Spec:** `docs/superpowers/specs/2026-12-02-ged-identites-locales-design.md`

## Global Constraints

- Ids `VARCHAR(36)` uuid4, `TIMESTAMPTZ NOT NULL DEFAULT NOW()`, TZ=UTC (conventions socle).
- Messages 401/403 **byte-exact** hub-client (« Token d'authentification requis » / « Rôle insuffisstant. Requis: manager, Actuel: user ») — jamais réécrits ; erreurs métier = `detail_response(status, "message")`, corps `{"detail": …}` en français.
- RGPD : `ai_suggestions.result` ne contient jamais de contenu dérivé du document (uniquement nom/prénom détectés) ; le texte extrait n'est pas dupliqué ailleurs.
- Lookup response : forme actuelle **exacte** `{degraded, results}` camelCase (`kind`,`extId`,`nom`,`prenom`,`ville`,`dateNaissance`,`telephone`,`agencyId`,`cachedAt`) + champ ajouté `dossierRef` — clés Philia à `null`.
- Front : tokens `--hub-*` exclusivement, classes conventionnées (`data-table*`, `card`, `btn*`), Lucide `hub-icon`, zéro emoji, zéro `alert()` (→ banners existants).
- Cache nginx 3 tiers intouché ; un seul `QueryClient` ; queryKeys hiérarchiques avec filtres.
- Knob : `GED_IDENTITY_MATCH` défaut **"1"** (`!= "0"` = actif), indépendant de `GED_AI_ENABLED`.
- Tests backend : `cd backend && cargo test` (cible `make test-docker`) ; harness `tests/common` (`fresh_pool`, `apply_app_migrations`, `token_for`, `serve`, `request`, `MockServer`).
- CHANGELOG/version : PAS dans ce plan — géré au merge par `release-on-main`.

## Review Focus

1. **Renommage sans sync Meili** → recherche obsolète : `propagate_rename` doit insérer un job `sync` par document touché — test `renaming_person_propagates_and_schedules_sync` (Task 1).
2. **Écrasement d'un choix humain par l'IA** : job `identity` sauté si `ext_id` déjà posé — test `identity_job_skips_document_already_attached` (Task 2).
3. **Homonymes auto-rattachés** : ≥ 2 personnes distinctes matchées → suggestion `matches`, jamais d'UPDATE — test `homonyms_never_auto_attach` (Task 2).
4. **Suggestion fantôme après rattachement manuel** : PUT documents doit supprimer la suggestion `identity` — test `attach_clears_identity_suggestion` (Task 4).
5. **Feature morte dans un env sans doc-ia** : `GED_AI_ENABLED=0` + `GED_IDENTITY_MATCH=1` → job `identity` quand même enfilé à l'ingestion — test `identity_enqueued_while_ai_disabled` (Task 2).

---

### Task 1: Migration 017 + module `persons` local — sortie de proxy-metier

**Files:**
- Create: `backend/migrations/017_persons_local.sql`
- Create: `backend/src/persons.rs` (data layer, top-level)
- Create: `backend/tests/test_persons_local.rs`
- Modify: `backend/src/lib.rs:16-17` (retirer `person_cache`, `proxy_metier` ; ajouter `persons`, `identity` — `identity` réservé vide? non : ajouté au Task 2, ici seulement retirer/ajouter `persons`)
- Modify: `backend/src/routes/persons.rs` (réécriture complète : lookup local + CRUD + router)
- Modify: `backend/src/routes/documents.rs` (`ResolvedIdentity::EXT_SOURCE` → `"local"` ~ligne 622 ; `resolve_identity_or_422` → lecture `persons::get_person`, erreurs : id inconnu → 422 « Identité inconnue » ; retirer imports `person_cache`/`proxy_metier`)
- Modify: `backend/depends.yaml` (supprimer l'entrée `proxy-metier`)
- Delete: `backend/src/person_cache.rs`, `backend/src/proxy_metier.rs`, `backend/tests/test_person_cache.rs`, `backend/tests/test_proxy_metier.rs`
- Modify: `backend/tests/test_documents.rs` / `test_documents_v2.rs` / `test_migration_identities.rs` (tests qui mockent proxy-metier ou assertions person_cache → semer `persons` localement ; `migration_003_adds_ext_columns_and_person_cache` → asserter seulement les colonnes ext, la table person_cache n'existe plus après 017)
- Modify: `docs/API.md` (section lookup ~765-824 : recherche locale + CRUD ; contrat upload : `ext_source` toujours `local`, plus de 503)

**Interfaces:**
- Produces (consommé par Tasks 2/3/5/6/7) :
  - `pub struct Person { pub id: String, pub kind: String, pub nom: String, pub prenom: String, pub dossier_ref: Option<String>, pub notes: Option<String>, pub actif: bool, pub created_at: DateTime<Utc>, pub updated_at: DateTime<Utc> }`
  - `pub struct NewPerson { pub kind: String, pub nom: String, pub prenom: String, pub dossier_ref: Option<String>, pub notes: Option<String> }` (kind validé `client|salarie` avant appel)
  - `pub async fn lookup_persons(pool: &PgPool, q: &str, kind: Option<&str>, limit: i64) -> Result<Vec<Person>, sqlx::Error>` (ILIKE nom/prenom/dossier_ref, `actif` seulement)
  - `pub async fn get_person(pool: &PgPool, id: &str) -> Result<Option<Person>, sqlx::Error>`
  - `pub async fn insert_person(pool: &PgPool, p: &NewPerson) -> Result<Person, sqlx::Error>`
  - `pub async fn update_person(pool: &PgPool, id: &str, p: &NewPerson, actif: bool) -> Result<Option<Person>, sqlx::Error>`
  - `pub async fn deactivate_delete(pool: &PgPool, id: &str) -> Result<DeleteOutcome, sqlx::Error>` où `pub enum DeleteOutcome { Deleted, Blocked(i64) }` (hard delete si 0 document rattaché, sinon `Blocked(count)`)
  - `pub async fn active_persons(pool: &PgPool, kind: Option<&str>) -> Result<Vec<Person>, sqlx::Error>` (consommé par le job identity, Task 2)
  - `pub async fn propagate_rename(pool: &PgPool, id: &str, kind: &str, nom: &str, prenom: &str) -> Result<u64, sqlx::Error>` — `UPDATE documents SET ext_nom=$, ext_prenom=$ WHERE ext_id=$1 AND ext_kind=$2 AND deleted_at IS NULL` + INSERT job `sync` par id touché (miroir `person_cache.rs:92-115` avant suppression) ; renvoie le nombre de documents touchés.
- Routes produites (router `persons_router` inchangé d'emplace, gate MANAGER) :
  - `GET  /api/persons/lookup?q&kind&limit` → `{degraded: false, results: [item]}`, item = clés épinglées + `dossierRef` (voir Global Constraints)
  - `POST /api/persons` body `{kind, nom, prenom, dossierRef?, notes?}` → 201 `item` complet (snake_case DB → camelCase json, miroir lookup) ; 422 kind/nom/prénom invalides
  - `PUT  /api/persons/{id}` même body + `{actif}` → 200 item ; 404 inconnu ; renommage → `propagate_rename`
  - `DELETE /api/persons/{id}` → 204 ; **409** `{"detail": "Impossible : N document(s) rattaché(s) à cette personne"}` si `Blocked`
- Consomme : `detail_response` (`routes/mod.rs`), `require_role(RoleLevel::MANAGER)`.

- [ ] **Step 1: Écrire les tests qui échouent** — `backend/tests/test_persons_local.rs` :
  - `lookup_searches_local_persons` : POST person → GET lookup q=nom → `degraded==false`, `results[0].extId==id`, `dossierRef` présent, clés Philia à null ; kind filter ; q 1 char → 422 « Recherche trop courte (2 caractères minimum) » ; user role → 403.
  - `delete_person_with_documents_is_409` : person + document rattaché (upload via `common::multipart_request` avec ext_kind/ext_id) → DELETE → 409 ; sans document → 204.
  - `renaming_person_propagates_and_schedules_sync` : PUT nom modifié → document rattaché voit ext_nom/ext_prenom mis à jour + ≥1 ligne `jobs` job_type `sync` pour ce document.
  - `migration_017_drops_person_cache_and_adds_persons` (dans le fichier, harness `apply_app_migrations`) : `persons` existe, `person_cache` absente (`to_regclass` NULL), CHECK `ai_suggestions_kind_check` accepte 'identity', CHECK `ai_events_event_check` accepte 'identity_auto'.
- [ ] **Step 2: Lancer, vérifier l'échec** — `cd backend && cargo test --test test_persons_local` → FAIL (compile : module/route inexistantes).
- [ ] **Step 3: Implémenter** — migration 017 (SQL exact dans la spec §5.1, contraintes renommées au nom d'origine `documents_ext_complete` etc. conservés), module `persons.rs` (requêtes sqlx, ids uuid4 `Uuid::new_v4().to_string()`), réécriture `routes/persons.rs` (lookup : validations actuelles 422/limit conservées byte-exact ; CRUD ; sérialisation explicite `json!`), `documents.rs` (EXT_SOURCE `"local"`, résolution locale), suppression fichiers + imports + `depends.yaml`, adaptation des tests existants listés.
- [ ] **Step 4: Lancer, vérifier le vert** — `cd backend && cargo test` (toute la suite : les tests documents adaptés doivent passer) → PASS.
- [ ] **Step 5: Commit** — `git add -A backend docs/API.md && git commit -m "feat: identites clients/salaries locales (migration 017, CRUD persons, sortie proxy-metier)"`

---

### Task 2: Job `identity` — scan local exact, auto-rattachement, homonymes

**Files:**
- Create: `backend/src/identity.rs`, `backend/tests/test_identity_job.rs`
- Modify: `backend/src/lib.rs` (+ `pub mod identity;`)
- Modify: `backend/src/settings.rs` (`pub ged_identity_match: bool`, `get_or(&lookup, "GED_IDENTITY_MATCH", "1") != "0"` + tests unitaires miroir lignes 175-180)
- Modify: `backend/.env.example` + `/.env.example` racine si existant (`GED_IDENTITY_MATCH=1` documenté)
- Modify: `backend/src/worker.rs` — bras `"identity" => process_identity(...)` (~ligne 533) ; enqueue dans `process_extract` branche `ExtractOutcome::Text` uniquement (après le bloc meta ~ligne 639, avant `complete_job`, gate `ged.ged_identity_match`, best-effort INSERT loggé) ; `analyze_document` (`routes/documents.rs` ~3216) : enqueue `identity` AVANT le gate `ged_ai_enabled` 409, quand `ged.ged_identity_match && row.ext_id.is_none()` (le job se re-protège lui-même)
- Modify: `docs/API.md` (job identity + knob)

**Interfaces:**
- Consumes: `persons::active_persons` (Task 1), `ai::record_event(pool, document_id, event, type_code)` (ai.rs:554), `ai::store_suggestion(pool, document_id, kind, result)` (ai.rs:578), pattern enqueue jobs (`INSERT INTO jobs (id, document_id, job_type) VALUES ($1,$2,$3)`).
- Produces:
  - `pub enum IdentityOutcome { AutoAttached { person_id: String }, Suggested, Nothing, Skipped }`
  - `pub async fn run_identity_job(pool: &PgPool, state: &AppState, document_id: &str) -> IdentityOutcome` (lit `documents.text_content`, `type_id`, `ext_id` + `document_types.applies_to` ; `text_content` NULL ou `ext_id` Some → `Skipped`).
  - `pub(crate) fn normalize(s: &str) -> String` (lowercase + accents décomposés/strip, miroir `deunicode` ou `char::filter` déjà utilisé dans le crate — builder choisit l'util déjà en deps).
  - matching : pour chaque personne active filtrée par `applies_to`, chercher les séquences word-boundary « prenom nom » et « nom prenom » normalisées dans le texte normalisé ; **distinct sur `person.id`** ; 1 → auto ; ≥2 → `store_suggestion(..., "identity", json!({"matches": [{id, kind, nom, prenom, dossierRef}]}))` ; 0 → `Nothing` (le candidat doc-ia arrive au Task 3 — laisser le point d'appel vide commenté).
  - auto : `UPDATE documents SET ext_source='local', ext_kind=$, ext_id=$, ext_nom=$, ext_prenom=$ WHERE id=$ AND ext_id IS NULL` (garde anti-course) + `ai::record_event(pool, doc, "identity_auto", None)` + INSERT job `sync` (le worker traite un job par document à la fois → pas de collision d'UPDATE avec meta).

- [ ] **Step 1: Tests qui échouent** — `test_identity_job.rs` :
  - `exact_match_auto_attaches_despite_case_and_accents` : persons « Dupont Marie », document texte « ...remis à dupont MARIE le... » → `AutoAttached`, `documents.ext_id/ext_source='local'` posés, ligne `ai_events` event `identity_auto`, ≥1 job `sync`.
  - `homonyms_never_auto_attach` : 2 persons même nom/prénom → `Suggested`, `ai_suggestions` kind `identity` avec 2 `matches`, `documents.ext_id` NULL.
  - `identity_job_skips_document_already_attached` : document avec ext_id posé → `Skipped`, rien modifié.
  - `applies_to_filters_candidates` : type `applies_to='salarie'` + seule personne cliente matchée → `Nothing` (pas d'auto cross-kind).
  - `identity_enqueued_while_ai_disabled` : settings `GED_AI_ENABLED=0`, `GED_IDENTITY_MATCH=1` → upload d'un document textuel → ligne `jobs` job_type `identity` créée (mirroir assertions jobs des tests worker existants).
  - `knob_off_disables_job` : `GED_IDENTITY_MATCH=0` → pas de job identity à l'upload ; `run_identity_job` appelé directement → no-op safe (retour `Skipped`, rien modifié).
- [ ] **Step 2: Vérifier l'échec** — `cargo test --test test_identity_job` → FAIL.
- [ ] **Step 3: Implémenter** — `identity.rs` (signature ci-dessus ; le scan est un simple `contains` normalisé par personne — volume visé : quelques milliers de fiches), settings knob, enqueues worker + analyze.
- [ ] **Step 4: Vérifier le vert** — `cargo test` complet → PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat: job identity — auto-rattachement exact + suggestions homonymes (knob GED_IDENTITY_MATCH)"`

---

### Task 3: Candidat doc-ia — suggestion de création

**Files:**
- Modify: `backend/src/identity.rs` (branche `Nothing` du scan → appel doc-ia)
- Modify: `backend/tests/test_identity_job.rs` (+ tests avec `MockServer` doc-ia, miroir `test_docia_client.rs` / tests meta)
- Modify: `docs/API.md` (suggestion `{candidate}`)

**Interfaces:**
- Consumes: `docia::post_analysis(state, file_bytes, filename, mime, profile) -> Option<String>` (docia.rs:97) + `docia::poll_analysis(state, analysis_id, patience_ms) -> Option<Value>` (docia.rs:146), pattern profil/extraction de `ai::extract_meta` (ai.rs:237-380 : lecture `stored_path`/`mime_type`, profil JSON, parsing champs renvoyés), `ai::store_suggestion`.
- Produces: suggestion `{"candidate": {"nom": String, "prenom": String}}` quand doc-ia renvoie un nom/prénom plausibles (non vides, longueur ≤ 80, **re-scan local avant stockage** : si le candidat matche en fait une personne → traitement comme cas 2 du Task 2, jamais de candidate pour un connu) ; doc-ia KO/absent/vide → `Nothing` sans erreur.

- [ ] **Step 1: Tests qui échouent** : `candidate_doc_ia_creates_suggestion` (MockServer doc-ia renvoie nom/prénom → suggestion `{candidate}`, aucun UPDATE documents) ; `candidate_who_actually_matches_local_person_attaches_instead` (doc-ia renvoie « dupont marie », personne locale homonyme exacte existe → auto-rattachement, pas de suggestion) ; `doc_ia_unreachable_means_nothing` (pas de MockServer → `Nothing`, pas de suggestion, pas d'erreur) ; `ai_disabled_means_no_doc_ia_call` (`GED_AI_ENABLED=0` → pas d'appel HTTP doc-ia — le scan local du Task 2 reste actif).
- [ ] **Step 2: Vérifier l'échec** — FAIL.
- [ ] **Step 3: Implémenter** (profil : catégories = une catégorie neutre, champs `nom`/`prenom` type `text`, description « Nom de famille figurant dans le document » / « Prénom figurant dans le document » — pattern exact de `extract_meta`).
- [ ] **Step 4: Vérifier le vert** — `cargo test` → PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat: suggestion de creation d'identite via candidat doc-ia"`

---

### Task 4: API suggestions (GET/DELETE) + purge au rattachement

**Files:**
- Modify: `backend/src/routes/documents.rs` (routes + logique PUT)
- Create: `backend/tests/test_persons_suggestions_api.rs`
- Modify: `docs/API.md` (nouvelles routes)

**Interfaces:**
- Produces:
  - `GET /api/documents/{id}/suggestions` (bloc `read`, USER) → `200 [{"kind": "identity", "result": {...}, "createdAt": RFC3339}]` (tous kinds confondus, created_at DESC) ; 404 document inconnu/hors domaine (miroir `document_detail` + `ensure_document_allowed`).
  - `DELETE /api/documents/{id}/suggestions/{kind}` (bloc `write`, MANAGER ; kind ∈ `classify|meta|identity` sinon 422) → 204 ; 404 si aucune suggestion de ce kind.
  - `PUT /api/documents/{id}` : tout rattachement qui **pose** une identité (`ext_id` NULL→Some ou changement) supprime la ligne `ai_suggestions` (document_id, 'identity') — best-effort (échec loggé, le rattachement réussit quand même).

- [ ] **Step 1: Tests qui échouent** — `test_persons_suggestions_api.rs` : `suggestions_read_user_ok` (USER lit une suggestion posée par le job — semer INSERT direct) ; `suggestions_delete_manager_only` (USER → 403 byte-exact ; MANAGER → 204 + ligne absente) ; `delete_unknown_kind_422` ; `attach_clears_identity_suggestion` (PUT avec ext_kind/ext_id → suggestion identity purgée) ; `suggestions_404_unknown_document`.
- [ ] **Step 2: Vérifier l'échec** — FAIL.
- [ ] **Step 3: Implémenter** (routes dans les blocs `read`/`write` existants ~lignes 148-177 ; SQL `DELETE FROM ai_suggestions WHERE document_id=$1 AND kind=$2`).
- [ ] **Step 4: Vérifier le vert** — `cargo test` → PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat: API suggestions IA (GET/DELETE) + purge identity au rattachement"`

---

### Task 5: Frontend — PersonSearchField local + création inline

**Files:**
- Modify: `frontend/src/components/PersonSearchField.jsx` (178 lignes)
- Modify: `frontend/src/components/DocumentUpload.jsx` (uniquement si le mapping de sélection doit porter `dossierRef` — vérifier l'objet `onSelected({kind, extId, nom, prenom})`, y ajouter `dossierRef`)

**Interfaces:**
- Consumes: `GET /api/persons/lookup` (forme inchangée + `dossierRef`), `POST /api/persons` (Task 1), `useApiMutation` (socle), invalidation `['persons']`.
- Produces: `onSelected({kind, extId, nom, prenom, dossierRef})` — même contrat enrichi (les consommateurs actuels ne lisent que kind/extId/nom/prenom → rétro-compatible).

- [ ] **Step 1: Modifier le composant** : retirer le badge « Cache local · date » et le message proxy (`degraded` ignoré, la route ne le met plus à true) ; afficher `dossierRef` dans les résultats (sous nom/prénom, classe muted) ; quand `q` valide et 0 résultat → ligne terminale « Créer « {q} » » ouvrant le mini-formulaire inline (select kind client/salarié, nom, prénom préremplis depuis q, dossier_ref) → `useApiMutation POST /api/persons` → `onSelected(fiche créée)` + invalidation `['persons']`.
- [ ] **Step 2: Vérifier** — `cd frontend && npx vite build` OK ; `make lint-classes` OK (aucune classe fantôme) ; parcours manuel dev : recherche + création + sélection.
- [ ] **Step 3: Commit** — `git commit -m "feat(ui): recherche personnes locale + creation inline depuis le champ identite"`

---

### Task 6: Frontend — carte suggestion d'identité

**Files:**
- Create: `frontend/src/hooks/useDocumentSuggestions.js`
- Modify: `frontend/src/components/DocumentMetaPanel.jsx` (carte suggestion ; repérer l'endroit exact où le panneau affiche les blocs IA — miroir MetaChips/badge IA live)
- Modify: `frontend/src/hooks/useDocumentDetail.js` si l'invalidation croisée doit rafraîchir le détail

**Interfaces:**
- Consumes: `GET/DELETE /api/documents/{id}/suggestions` (Task 4), `PUT /api/documents/{id}` (mutation existante des actions document — réutiliser le hook d'actions en place), `POST /api/persons` (Task 1).
- Produces: `useDocumentSuggestions(documentId)` → `{data, isLoading, ignore(kind), attach(person), createAndAttach({kind, nom, prenom, dossierRef})}` ; queryKey `['documents', documentId, 'suggestions']` ; chaque action invalide `['documents', documentId]` + `['documents']` (liste).

- [ ] **Step 1: Hook + carte** : trois rendus — `{matches}` → « Plusieurs personnes correspondent » + un bouton par match (→ `attach`) ; `{candidate}` → « Identité détectée : {prenom} {nom} » + **Créer et rattacher** (formulaire prérempli éditable → `createAndAttach`) ; footer **Ignorer** (→ `ignore('identity')`). Classes `card`/`btn btn-small btn-secondary`, icône Lucide `hub-icon`, aucun emoji.
- [ ] **Step 2: Vérifier** — `npx vite build` + `make lint-classes` ; parcours manuel : homonymes → choix ; candidate → création ; ignorer → carte disparaît ; rattachement → identité visible sur le document.
- [ ] **Step 3: Commit** — `git commit -m "feat(ui): carte suggestion d'identite IA (choix homonymes, creation candidate, ignorer)"`

---

### Task 7: Frontend — Admin « Personnes »

**Files:**
- Create: `frontend/src/components/PersonsAdmin.jsx`
- Modify: `frontend/src/components/AdminView.jsx` (nouvel onglet « Personnes », à côté de « Habilitations »)
- Modify: `frontend/src/App.jsx` si l'onglet Admin route par sous-vues (suivre la structure existante lignes 24-35)

**Interfaces:**
- Consumes: `GET /api/persons/lookup` (liste/recherche), `PUT/DELETE /api/persons/{id}` (Task 1), `useApiQuery`/`useApiMutation` socle.
- Produces: rien d'exporté (vue admin autonome) ; queryKey `['persons', q]`.

- [ ] **Step 1: Composant** : recherche (debounce, miroir PersonSearchField), table `data-table` (nom/prénom, badge kind style `role-badge role-*` existant, dossier_ref, actif toggle, actions éditer/supprimer), édition inline ou dialog miroir DocumentEditDialog, suppression → `ConfirmDialog` existant, 409 → banner d'erreur avec le `detail` renvoyé.
- [ ] **Step 2: Vérifier** — `npx vite build`, `make lint-classes`, parcours manuel admin (créer via le champ de dépôt, renommer ici → snapshot du document mis à jour, désactiver → disparaît du lookup).
- [ ] **Step 3: Commit** — `git commit -m "feat(ui): gestionnaire Personnes dans l'admin (edition, activation, suppression gardee)"`

---

### Task 8: Vérification complète (verify-feature) + docs finales

**Files:**
- Modify: `docs/API.md` (relecture cohérence : lookup, CRUD persons, suggestions, job identity, knob — les sections ont été écrites au fil des tasks, celle-ci les relit)
- Modify: `docs/` selon besoin (suppression des mentions proxy-metier : `grep -ri "proxy.metier\|philia" docs/ README.md`)

- [ ] **Step 1: Suite backend complète** — `make test-docker` → 0 failure.
- [ ] **Step 2: Boot + santé** — `make build && make up` (ou `make up-dev`), `make health` OK, `docker compose logs ged-am-api | grep -iE "error|panic"` → rien de nouveau ; migration 017 appliquée (logs boot).
- [ ] **Step 3: Exercice API bout-en-bout** (curl avec token manager) : POST person → lookup → upload document avec ext_kind/ext_id (résolution locale OK, plus aucun 503) → GET suggestions après ré-analyse → PUT attach purge la suggestion → renommage → snapshot document mis à jour + Meili sync loggé.
- [ ] **Step 4: UI smoke** — parcours complet dans le front (dépôt + création inline + carte suggestion + admin Personnes), `make lint-classes`.
- [ ] **Step 5: Commit** — `git commit -m "docs: relecture API.md et purge des references proxy-metier"`

---

## Self-review (fait à l'écriture)

- **Spec coverage** : §5.1 → Task 1 ; §5.2 → Tasks 1/4 ; §5.3 → Tasks 2/3 (+ knob + analyze) ; §5.4 → Tasks 5/6/7 ; §5.5 → Tasks 1/8 ; §5.6 → tests de chaque task ; propagation renommage → Task 1 ; corpus 46 docs → analyze (Task 2). Rien d'orphelin.
- **Step scan** : chaque step = une action vérifiable ; corps de code absents sauf algorithmes (normalisation/matching Task 2, profil doc-ia Task 3) laissés en une ligne d'intention + pattern référencé.
- **Type consistency** : `Person`/`NewPerson`/`DeleteOutcome`/`IdentityOutcome` définis Task 1/2, consommés tels quels Tasks 2-7 ; `dossierRef` camelCase côté json, `dossier_ref` côté Rust — explicité.
- **Review Focus** : 5 lignes, chacune avec son test (Tasks 1/2/4).
- **Proportion** : plan ≈ spec + signatures — pas de transcription de corps.
