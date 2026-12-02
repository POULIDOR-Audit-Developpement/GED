# Fiche personne + seuils de rôles configurables — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Consulter la liste clients/salariés et ouvrir le dossier documentaire d'une personne en un clic (onglet Personnes + fiche), avec 4 seuils de rôles configurables par l'admin dans l'UI.

**Architecture:** Migration 018 (`role_thresholds` key-value seedée) + helper de seuil lu sans cache par requête gate (403 byte-exact répliqué in-handler au-dessus d'un `route_layer` VIEWER) + API admin GET/PUT + route `GET /api/persons/{id}` (notes omises sous le seuil CRUD) + onglet front « Personnes » → fiche (bandeau + documents `?ext_id=` + dépôt pré-rempli via prop identité) + onglet Admin « Paramètres ».

**Tech Stack:** Rust/Axum + sqlx, React + `@poulidor/hub-socle` (useApiQuery/useApiMutation), harness `tests/common`.

**Spec:** `docs/superpowers/specs/2026-12-02-fiche-personne-design.md` (rulings builder inclus)

## Global Constraints

- Ids `VARCHAR(36)` uuid4 ; erreurs métier `detail_response(status, msg)` français ; 401/403 byte-exact hub-client jamais réécrits — le 403 dynamique RÉPLIQUE le format (build des morceaux `pub` de hub-client : `RoleLevel::level()/gate_name()`, `TokenPayload::get_app_role_level/get_app_role`, format auth.rs:1119), épinglé par test.
- Habilitations domaine : `ensure_document_allowed` reste LE filtre du contenu ; fail-closed préservé (`Some([])` ne voit rien, ne dépose rien — garde 403 « Domaine non habilité » même sans type pour un déposant non-bypass aux habilitations vides).
- Seuils sans cache (lecture 1-ligne PK par requête gate) ; défauts = seed si ligne absente ; valeur inconnue en DB → défaut + warn.
- Défauts seedés : `persons_lookup=user`, `documents_upload=user`, `documents_edit=manager`, `persons_crud=manager`. PATCH status suit `documents_edit` ; DELETE document / analyze / reindex restent MANAGER fixes.
- `notes` dans `GET /api/persons/{id}` : omises du payload si rôle appelant < seuil `persons_crud`.
- Front : conventions réelles de l'app (`hub-table--compact`, `hub-badge--pill`, `hub-button-*`), tokens `--hub-*`, Lucide `hub-icon`, zéro emoji, zéro `alert()` ; build `npx vite build` + `make lint-classes` verts.
- Tests : `cd backend && cargo test` ; harness `tests/common` ; TDD strict par task.

## Review Focus

1. **User sans habilitation dépose un doc sans type** → doit 403 « Domaine non habilité » : `empty_habilitation_user_cannot_deposit_untyped` (Task 1).
2. **Un choix humain/manager n'est pas contournable via seuil** : à défaut de seuil, DELETE/analyze/reindex restent MANAGER — `delete_document_stays_manager_regardless` (Task 1, épingle le fixe).
3. **Fuite de notes** : user < seuil CRUD ne voit PAS `notes` dans la fiche (clé absente du payload) — `notes_hidden_below_crud_threshold` (Task 2).
4. **Keyset + ext_id** : traverser 2+ pages filtrées par ext_id sans doublon ni perte — `keyset_traverses_pages_with_ext_id_filter` (Task 2).
5. **Effet immédiat des seuils** : PUT admin puis re-appel sans redémarrage → nouveau comportement — `threshold_change_applies_immediately` (Task 1).

---

### Task 1: Seuils de rôles runtime — migration, helper, admin API, gates dynamiques

**Files:**
- Create: `backend/migrations/018_role_thresholds.sql` — `CREATE TABLE IF NOT EXISTS role_thresholds (key TEXT PRIMARY KEY, min_role TEXT NOT NULL)` + 4 seed `INSERT … ON CONFLICT (key) DO NOTHING` (`persons_lookup/user`, `documents_upload/user`, `documents_edit/manager`, `persons_crud/manager`)
- Create: `backend/src/thresholds.rs` — `pub const TH_LOOKUP/TH_UPLOAD/TH_EDIT/TH_CRUD: &str` ; `pub async fn min_role(pool, key) -> Result<RoleLevel, sqlx::Error>` (défauts si ligne absente/valeur inconnue + warn) ; `pub async fn check_threshold(pool, token: &TokenPayload, key: &str) -> Result<(), Response>` (403 byte-exact si `token.get_app_role_level() < min_role`, format auth.rs:1119) ; `pub async fn list_thresholds(pool) -> Result<Vec<(String, RoleLevel)>, sqlx::Error>` ; `pub async fn set_threshold(pool, key, role: RoleLevel) -> Result<(), sqlx::Error>` (INSERT ON CONFLICT UPDATE)
- Create: `backend/src/routes/thresholds_admin.rs` — `pub fn thresholds_admin_router(state) -> Router` : `GET /api/admin/thresholds` + `PUT /api/admin/thresholds/{key}` body `{"min_role": "user"}` (route_layer ADMIN) ; 404 clé inconnue, 422 rôle inconnu ; + `GET /api/thresholds` (route read authentifiée USER, lecture seule, pour le front — arbitrage option A PINNÉ)
- Modify: `backend/src/lib.rs` (+ `pub mod thresholds;`), `backend/src/routes/mod.rs` (+ router)
- Modify: `backend/src/routes/persons.rs` — lookup : `route_layer` VIEWER + `check_threshold(TH_LOOKUP)` in-handler ; CRUD persons : `check_threshold(TH_CRUD)` (défaut manager = comportement actuel)
- Modify: `backend/src/routes/documents.rs` — POST upload : `route_layer` VIEWER + `check_threshold(TH_UPLOAD)` in-handler + **garde vide-habilitation** (non-bypass + `user_domains` vide → 403 « Domaine non habilité » AVANT le streaming, même sans type) ; PUT + PATCH : `check_threshold(TH_EDIT)` ; DELETE/analyze/reindex : intouchés (MANAGER fixes)
- Modify: `backend/tests/test_documents.rs:297-311`, `backend/tests/test_domain_scope.rs:404-412`, `backend/tests/test_persons_local.rs` (pin lookup ~232-251), `backend/tests/test_documents.rs:1646` (PATCH — vérifier inchangé au défaut)
- Create: `backend/tests/test_role_thresholds.rs`
- Modify: `docs/API.md` (seuils + nouvelles routes)

**Interfaces:**
- Produces (consommé par Tasks 2/3/4) :
  - `thresholds::check_threshold(pool, token, key) -> Result<(), Response>` — LE point d'entrée des gates dynamiques
  - `thresholds::min_role(pool, key) -> RoleLevel` — comparaison front-free
  - `GET /api/thresholds` (authentifié) → `{"persons_lookup": "user", "documents_upload": "user", "documents_edit": "manager", "persons_crud": "manager"}` (valeurs effectives)
  - `GET /api/admin/thresholds` (ADMIN) → `[{"key", "min_role", "default", "description"}]` ; `PUT /api/admin/thresholds/{key}` → 200 valeur appliquée
- Consomme : `RoleLevel`/`TokenPayload` (hub-client, tous `pub`), pattern `detail_response`.

- [ ] **Step 1: Tests qui échouent** — `test_role_thresholds.rs` :
  - `defaults_seeded` : GET /api/thresholds (token user) → les 4 valeurs défauts ; GET admin (token admin) → 4 entrées avec `default`.
  - `threshold_change_applies_immediately` : lookup user→403 byte-exact (« Rôle insuffisant. Requis: user, Actuel: viewer » — format auth.rs) ; PUT admin `persons_lookup=viewer` ; re-appel viewer → 200. SANS redémarrage.
  - `empty_habilitation_user_cannot_deposit_untyped` : user `Some([])` (aucune habilitation) → POST /api/documents multipart sans type → 403 « Domaine non habilité » ; manager bypass → 201 (contrôle).
  - `edit_threshold_gates_put_and_patch` : défaut manager → PUT document par user 403, PATCH status par user 403 (miroir pin existant 1646) ; admin abaisse `documents_edit=user` → PUT user 200, PATCH user 200.
  - `crud_threshold_gates_persons` : défaut manager → POST /api/persons par user 403 ; admin `persons_crud=user` → 201.
  - `delete_stays_manager_regardless` : abaisser `documents_edit=user` → DELETE document par user → 403 (fixe).
  - `admin_api_validation` : PUT clé inconnue → 404 ; rôle inconnu → 422 ; non-admin → 403 byte-exact.
- [ ] **Step 2: Vérifier l'échec** — `cargo test --test test_role_thresholds` → FAIL (routes/tables inexistantes).
- [ ] **Step 3: Implémenter** — migration, `thresholds.rs`, router admin, gates dynamiques (in-handler au-dessus de `route_layer(VIEWER)`), garde vide-habilitation dans `upload_documents` (section 6, avant streaming : `if !bypass && domains == Some([]) → 403`), adaptations des 4 pines.
- [ ] **Step 4: Vérifier le vert** — `cargo test` complet → PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat: seuils de roles runtime (lookup/depot/edit/crud) + api admin + gates dynamiques"`

---

### Task 2: Fiche API — `GET /api/persons/{id}` + keyset×ext_id

**Files:**
- Modify: `backend/src/routes/persons.rs` — `GET /api/persons/{id}` (route read, gate `check_threshold(TH_LOOKUP)`) : payload fiche complet **moins `notes` si rôle appelant < seuil `persons_crud`** (clé ABSENTE, pas null) ; 404 « Personne introuvable »
- Create: `backend/tests/test_person_detail.rs`
- Modify: `backend/tests/test_keyset.rs` (+ test keyset×ext_id) ou nouveau `backend/tests/test_keyset_ext.rs`
- Modify: `docs/API.md` (route fiche + notes conditionnelles)

**Interfaces:**
- Produces: `GET /api/persons/{id}` → `200 {"id","kind","nom","prenom","dossierRef","notes"?,"actif","createdAt","updatedAt"}` (notes absentes si sous-seuil) ; 404. Consommé par Task 3.
- Consomme: `persons::get_person`, `thresholds::check_threshold`, `TokenPayload.get_app_role_level()` vs `min_role(TH_CRUD)` pour le filtre notes.

- [ ] **Step 1: Tests qui échouent** — `test_person_detail.rs` :
  - `detail_visible_to_authorized_user` : user habilité (≥ seuil lookup) → 200 payload complet hors notes (clé `notes` ABSENTE — `assert!(!body.as_object().unwrap().contains_key("notes"))`) ; manager → 200 AVEC notes.
  - `detail_404_unknown` ; `detail_gate_follows_lookup_threshold` (viewer → 403 byte-exact ; admin abaisse lookup=viewer → viewer 200).
  - `keyset_traverses_pages_with_ext_id_filter` (dans test_keyset ou dédié) : ≥ 6 documents de la même personne, page size 2 → traverser toutes les pages : aucune perte, aucun doublon, total = 6.
- [ ] **Step 2: Vérifier l'échec** — FAIL.
- [ ] **Step 3: Implémenter** (route read dans persons_router ; payload via `json!` — omettre `notes` conditionnellement).
- [ ] **Step 4: Vérifier le vert** — `cargo test` → PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat: GET /api/persons/{id} (notes sous seuil) + keyset ext_id épingle"`

---

### Task 3: Front — onglet Personnes + fiche + chip fiche dans PersonSearchField

**Files:**
- Create: `frontend/src/components/PersonsView.jsx` (recherche + résultats → fiche)
- Create: `frontend/src/components/PersonFiche.jsx` (bandeau + chips + documents + dépôt)
- Create: `frontend/src/hooks/useThresholds.js` (`useApiQuery ['thresholds']` sur GET /api/thresholds)
- Modify: `frontend/src/App.jsx` (onglet `personnes` premier niveau, authentifié)
- Modify: `frontend/src/components/PersonSearchField.jsx` (chip « Fiche » par résultat → callback `onOpenFiche(person)`)
- Modify: `frontend/src/components/DocumentUpload.jsx` (prop `identity = {kind, extId, nom, prenom}` → même pré-remplissage que `parentDocument`)

**Interfaces:**
- Consumes: `GET /api/persons/lookup`, `GET /api/persons/{id}`, `GET /api/documents?ext_id=&ext_kind=` (keyset), `GET /api/documents/stats?ext_id=` (chips total), `GET /api/thresholds`, `POST /api/documents` via DocumentUpload.
- Produces: `PersonSearchField` prop `onOpenFiche` (optionnelle, rétro-compatible).

- [ ] **Step 1: Vue consultation** — PersonsView : recherche debouncée (miroir PersonsAdmin), liste résultats (nom prénom, pill kind, dossier) → clic = fiche ; état vide/hint < 2 caractères.
- [ ] **Step 2: Fiche (variante 1)** — bandeau (initiales, nom+pill, dossier, statut ; boutons Modifier/Désactiver visibles si rôle ≥ seuil `persons_crud` via useThresholds + hasMinRole, dialog miroir PersonsAdmin) ; chips (dossier, nb documents via stats ext_id, dernier dépôt = created_at du 1er item, notes si présente dans le payload) ; filtre local documents ; « Déposer pour cette personne » (visible si rôle ≥ `documents_upload`) → DocumentUpload avec prop `identity` ; tableau documents keyset (pagination réutilisée, colonnes miroir DocumentsView) ; bouton retour (état de recherche conservé).
- [ ] **Step 3: Chip fiche** — PersonSearchField : ligne résultat + chip « Fiche » (icône Lucide `hub-icon`) → `onOpenFiche(person)` ; App.jsx route le state (fiche ouverte depuis l'upload → même vue fiche).
- [ ] **Step 4: Vérifier** — `npx vite build` + `make lint-classes` verts ; parcours manuel controller (Task 5).
- [ ] **Step 5: Commit** — `git commit -m "feat(ui): onglet Personnes (consultation) + fiche personne + chip fiche depuis la recherche"`

---

### Task 4: Front — onglet Admin « Paramètres » (4 seuils)

**Files:**
- Create: `frontend/src/components/ThresholdsAdmin.jsx`
- Modify: `frontend/src/components/AdminView.jsx` (6e onglet « Paramètres »)

**Interfaces:**
- Consumes: `GET/PUT /api/admin/thresholds` (Task 1), conventions dialog/table AdminView.

- [ ] **Step 1: Onglet Paramètres** — carte « Seuils de rôles » : 4 lignes (opération + description + select rôle viewer/user/manager/admin) + Enregistrer (PUT par clé, invalidation `['thresholds']`), 403 admin-only géré par AdminView ; hint « appliqué immédiatement, sans redémarrage ».
- [ ] **Step 2: Vérifier** — `npx vite build` + `make lint-classes` verts.
- [ ] **Step 3: Commit** — `git commit -m "feat(ui): parametres admin des seuils de roles"`

---

### Task 5: Docs + vérification atelier (controller inline)

- [ ] `docs/API.md` relecture finale (seuils, fiche, onglet) ; grep résidus.
- [ ] `cargo test` complet + atelier ged-am-ws : boot + migration 018 + exercice API (seuils par défaut, changement immédiat, fiche user/manager, dépôt user habilité/vide) + parcours UI.
- [ ] Review finale de branche → merge release-on-main.

---

## Self-review (fait à l'écriture)

- **Spec coverage** : §5.1 → Task 1 ; §5.2 → Task 3 ; §5.3 → Tasks 2+3 ; §5.4 → Task 3 (chip) ; §5.5 → tests des tasks 1-2 + adaptations listées ; Paramètres (§5.1 API admin) → Task 4. Rien d'orphelin.
- **Step scan** : chaque step = une action ; signatures pinnées (check_threshold/min_role/list/set) ; algorithmes laissés : filtre combining déjà en place, garde vide-habilitation décrite en une ligne.
- **Type consistency** : `TH_*` et `check_threshold(pool, token, key)` définis Task 1, réutilisés Task 2 ; prop `identity` DocumentUpload alignée sur la shape `parentDocument` existante.
- **Review Focus** : 5 lignes, chacune avec son test (Tasks 1/2).
- **Proportion** : plan ≈ spec + signatures.
