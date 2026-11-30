# Panneau métadonnées viewer (badges IA par champ) + indexation Meili metadata — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Sous la prévisualisation du viewer GED, un panneau lecture seule des métadonnées avec badge « ✦ IA » par champ d'origine IA (`documents.ai_meta_keys`), et la recherche plein texte Meili sur `metadata` (synched aussi pour les éditions humaines).

**Architecture:** Colonne JSONB `ai_meta_keys` additive (migration 010 + backfill) marquée par l'IA dans ses UPDATE gardés, évitée clé par clé par le PUT ; `metadata` poussé dans le doc Meili et ajouté aux `searchableAttributes` (cherchable, PAS renvoyé dans les hits) ; panneau front dans `PdfViewer` alimenté par `GET /api/documents/{id}`.

**Tech Stack:** Rust (axum, sqlx, serde_json), PostgreSQL JSONB, Meilisearch, React (TanStack Query via socle `@poulidor/hub-socle`), CSS tokens `--hub-*`.

**Spec:** `docs/superpowers/specs/2026-11-30-ged-meta-panel-indexation-design.md` (approuvée)

## Global Constraints

- Best-effort IA absolu : aucun échec d'ingestion/édition pour un motif de badge (miroir `ai.rs` — tout incident → `warn!`).
- Gardes anti-course existantes INTACTES : `AND titre = filename`, `AND {column} IS NULL`, `AND metadata IS NOT DISTINCT FROM $3`, `AND type_id IS NULL`.
- Sémantique du flag `ai_meta_suggested` et `ai_suggested` INCHANGÉE (le suivi par clé est additif).
- Le modèle IA ne fait jamais autorité ; jamais badge IA sur une valeur écrite/modifiée par un humain.
- CSS : tokens `--hub-*` uniquement, pas d'hex/rgba, pas d'override dark manuel, pas d'animation ; conventions classes existantes (`.data-empty`, motif badge local `.ged-badge-muted`).
- Meili : tout attribut searchable DOIT exister dans le doc poussé (contrat C1) ; PG reste la source de vérité.
- Hits de recherche : `metadata` cherchable mais ABSENT de `SEARCH_ATTRIBUTES_TO_RETRIEVE` (documents.rs:2653) — ne pas y toucher.
- Repli SQL dégradé inchangé (pas de metadata dans `build_documents_filters`) ; limitation à documenter en CHANGELOG au merge (release-on-main).
- Branche de travail : `feat/meta-panel-indexation` (worktree `.worktrees/_agents/feat-meta-panel-indexation/`) — ne JAMAIS travailler dans le checkout principal.

## Review Focus

1. Corpus legacy avec `ai_meta_suggested=true` et `titre = filename` : le badge IA ne doit PAS apparaître sur ce titre (l'IA n'a pas pu l'écrire — garde `AND titre = filename`). → Test `backfill_marks_titre_only_when_renamed` (Task 1).
2. Édition humaine d'UNE clé metadata : la clé modifiée perd son badge, les autres le gardent, et UN job `sync` est enfilé. → Tests Task 3.
3. Sauvegarde sans changement réel (notes seules, ou metadata identique renvoyée) : ni éviction ni sync (dirty-tracking dual_option). → Test Task 3.
4. Recherche sur une valeur de metadata : le doc est trouvé mais `metadata` n'est PAS dans les hits (le panneau passe par le GET détail). → Pins Task 4.
5. Panneau sur document sans type / sans metadata / sans `ai_meta_keys` utile : état vide explicite, aucun crash (JSONB null-safe). → Vérif Task 5 + sérialisation Task 1.

---

### Task 1: Migration 010 `ai_meta_keys` + exposition API

**Files:**
- Create: `backend/migrations/010_ai_meta_keys.sql`
- Modify: `backend/src/routes/documents.rs` — `SELECT_DOCUMENT` (~ligne 249), struct `DocumentRow` (~195-229), `document_item_json` (~265-290)
- Test: Create `backend/tests/test_meta_keys.rs` (harnais : `common::apply_app_migrations` — common/mod.rs:557 — et INSERT fixtures mirant `test_ai_classify.rs`)

**Interfaces:**
- Produces: colonne `documents.ai_meta_keys` JSONB NOT NULL DEFAULT '[]' ; champ `DocumentRow.ai_meta_keys: serde_json::Value` ; clé API `"aiMetaKeys"` (tableau de strings) dans `document_item_json`. Tasks 2/3/5 consomment ces noms exacts.

- [ ] **Step 1: Écrire la migration** `010_ai_meta_keys.sql`

```sql
ALTER TABLE documents ADD COLUMN ai_meta_keys JSONB NOT NULL DEFAULT '[]';

-- Backfill : sous ai_meta_suggested=true, seule l'IA a écrit (toute modif
-- humaine fait tomber le flag). "titre" UNIQUEMENT si titre <> filename :
-- la garde IA (AND titre = filename) prouve qu'elle n'a jamais écrit un
-- titre égal au filename (revue builder Q3).
UPDATE documents SET ai_meta_keys =
    (CASE WHEN titre <> filename THEN '["titre"]'::jsonb ELSE '[]'::jsonb END)
  || (CASE WHEN date_debut IS NOT NULL THEN '["date_debut"]'::jsonb ELSE '[]'::jsonb END)
  || (CASE WHEN date_fin IS NOT NULL THEN '["date_fin"]'::jsonb ELSE '[]'::jsonb END)
  || COALESCE(
       (SELECT jsonb_agg(to_jsonb(k))
        FROM jsonb_object_keys(COALESCE(metadata, '{}'::jsonb)) AS t(k)),
       '[]'::jsonb)
WHERE ai_meta_suggested;
```

- [ ] **Step 2: Écrire le test (failing)** `test_meta_keys.rs` — deux tests :
  - `backfill_marks_ai_fields_with_renamed_titre` : doc avec `ai_meta_suggested=true`, `titre <> filename`, `date_fin` posée, `metadata = {"fournisseur": "ACME"}` → `ai_meta_keys = ["titre","date_fin","fournisseur"]` (ordre libre — comparer en SET) ;
  - `backfill_skips_default_titre_and_flagged_off` : doc `ai_meta_suggested=true`, `titre = filename` → pas de `"titre"` dans `ai_meta_keys` ; doc `ai_meta_suggested=false` → `'[]'`.
- [ ] **Step 3: Run** `cargo test --test test_meta_keys` — Expected: FAIL (colonne inconnue).
- [ ] **Step 4: Implémenter** — migration (Step 1 déjà écrite), puis `SELECT_DOCUMENT` ajoute `d.ai_meta_keys`, `DocumentRow` ajoute `pub ai_meta_keys: serde_json::Value`, `document_item_json` ajoute `"aiMetaKeys": row.ai_meta_keys`.
- [ ] **Step 5: Run** `cargo test --test test_meta_keys` — Expected: PASS (les migrations s'appliquent via `common::apply_app_migrations` — les dossiers fusionnés prennent `migrations/` app 001+ automatiquement).
- [ ] **Step 6: Run** `cargo test` (suite complète) — Expected: PASS (aucune régression de shape).
- [ ] **Step 7: Commit**

```bash
git add backend/migrations/010_ai_meta_keys.sql backend/src/routes/documents.rs backend/tests/test_meta_keys.rs
git commit -m "feat(ged): ai_meta_keys — migration 010 + exposition API (design 2026-11-30)"
```

### Task 2: `extract_meta` marque les clés écrites

**Files:**
- Modify: `backend/src/ai.rs` — les 3 UPDATE gardés de `extract_meta` (~534 titre, ~562-579 dates, ~583-636 metadata)
- Test: Modify `backend/tests/test_ai_classify.rs` (tests `meta_*` existants ~792+)

**Interfaces:**
- Consumes: colonne `ai_meta_keys` (Task 1). Pattern : concaténation jsonb DANS le même UPDATE gardé (atomicité gratuite).

- [ ] **Step 1: Étendre le test existant** `meta_vision_only_applies_without_text` (test_ai_classify.rs:786) : après les assertions actuelles, lire `ai_meta_keys` et vérifier `["titre","date_fin"]` (le mock renvoie titre + date_fin, meta null). + Nouveau test `meta_marks_only_written_metadata_keys` : mock renvoyant `"meta": {"fournisseur": "ACME", "hors_schema": "x"}` sur un type à schema `fournisseur` → `ai_meta_keys` contient `"fournisseur"`, pas `"hors_schema"`.
- [ ] **Step 2: Run** `cargo test --test test_ai_classify` — Expected: FAIL (clés absentes).
- [ ] **Step 3: Implémenter dans ai.rs** — chaque UPDATE qui réussit marque dans la MÊME requête :
  - titre : `... SET titre = $2, ai_meta_suggested = TRUE, ai_meta_keys = ai_meta_keys || '["titre"]'::jsonb, updated_at = NOW() WHERE id = $1 AND titre = filename` ;
  - dates (boucle existante, colonne interpolée) : `ai_meta_keys = ai_meta_keys || to_jsonb(ARRAY['{column}']::text[])` — miroir exact de la colonne ;
  - metadata : collecter `written_keys: Vec<String>` dans la boucle existante (clés réellement insérées dans `merged`) et `ai_meta_keys = ai_meta_keys || $4::jsonb` avec le tableau sérialisé.
  Aucun marqueur quand `rows_affected() == 0` (garde) — le code d'échec existant reste tel quel.
- [ ] **Step 4: Run** `cargo test --test test_ai_classify` — Expected: PASS.
- [ ] **Step 5: Commit**

```bash
git add backend/src/ai.rs backend/tests/test_ai_classify.rs
git commit -m "feat(ged): extract_meta marque les clés écrites dans ai_meta_keys"
```

### Task 3: PUT — éviction ciblée + sync Meili sur édition humaine

**Files:**
- Modify: `backend/src/routes/documents.rs` — `update_document` : bloc dirty-checks flags (~2250-2275), UPDATE cible (~2280+), hook reindex (~2368)
- Test: Modify `backend/tests/test_documents_v2.rs`

**Interfaces:**
- Consumes: variables existantes du PUT — `input.titre` (dual_option), `new_date_debut`/`new_date_fin`, `metadata_changed` (~2257), `metadata` (~2262), `row.metadata`/`row.titre`. Produces: job `sync` enfilé (INSERT miroir ai.rs:643-650).

- [ ] **Step 1: Écrire les tests (failing)** `test_documents_v2.rs` — fixture : doc typé avec `ai_meta_keys = ["titre","date_debut","fournisseur","montant"]`, `metadata = {"fournisseur":"ACME","montant":"100"}` :
  - `put_metadata_edit_evicts_only_changed_keys` : PUT `metadata = {"fournisseur":"ACME SAS","montant":"100"}` → `ai_meta_keys = ["montant"]` (fournisseur évité, autres intacts) + UN job `sync` existe pour ce doc ;
  - `put_title_edit_evicts_titre_only` : PUT titre → `"titre"` retiré, clés metadata intactes ;
  - `put_notes_only_touches_nothing` : PUT notes seules → `ai_meta_keys` identique + AUCUN job sync (dirty-tracking).
- [ ] **Step 2: Run** `cargo test --test test_documents_v2` — Expected: FAIL.
- [ ] **Step 3: Implémenter dans update_document** —
  1. Calculer `new_ai_keys` : partir de `row.ai_meta_keys` (Value::Array) ; si `input.titre` présent et ≠ `row.titre` → retirer `"titre"` ; si `new_date_debut` présent et ≠ `row.date_debut` → retirer `"date_debut"` (idem date_fin) ; si `metadata_changed` → retirer toute clé k où `row.metadata.get(k) != metadata.get(k)` (couvre valeur changée ET clé supprimée ; clé ajoutée par l'humain → rien).
  2. L'UPDATE principal écrit `ai_meta_keys = $n`.
  3. Hook sync (revue builder Q1) : après le reindex hook existant (`new_type_id != row.type_id || new_ext.is_some()`, ~2368), ajouter : si `input.titre.is_some()` avec changement OU `new_date_debut.is_some()` avec changement OU idem date_fin OU `metadata_changed` → `INSERT INTO jobs (id, document_id, job_type) VALUES ($1, $2, 'sync')` (miroir ai.rs:643-650, `error!` non bloquant).
- [ ] **Step 4: Run** `cargo test --test test_documents_v2` — Expected: PASS. Puis `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit**

```bash
git add backend/src/routes/documents.rs backend/tests/test_documents_v2.rs
git commit -m "feat(ged): PUT — éviction ciblée ai_meta_keys + sync Meili sur édition titre/dates/metadata"
```

### Task 4: Meili — metadata cherchable (payload + settings + pins)

**Files:**
- Modify: `backend/src/meili.rs` — `ensure_settings` (~135-137)
- Modify: `backend/src/routes/documents.rs` — `meili_doc_json` (~305-332)
- Test: Modify `backend/tests/test_search.rs` (pins `pushed_doc_exposes_all_filterable_attributes` ~981 et pin settings ~750)

**Interfaces:**
- Consumes: `row.metadata` déjà présent dans `DocumentRow`/`SELECT_DOCUMENT`. Produces: doc Meili avec attribut `metadata` ; settings searchable incluant `"metadata"`. `SEARCH_ATTRIBUTES_TO_RETRIEVE` (documents.rs:2653) NE CHANGE PAS.

- [ ] **Step 1: Étendre les pins (failing)** `test_search.rs` —
  - pin settings : `searchableAttributes` contient exactement `["titre","filename","person_name","text_content","metadata"]` ;
  - pin doc poussé : un doc avec `metadata = {"fournisseur":"ACME"}` est poussé avec `"metadata": {"fournisseur":"ACME"}` ; un doc sans metadata est poussé avec `"metadata": null` ;
  - pin hits (déjà existant sur les attributs récupérés) : vérifier qu'il asserte l'ABSENCE de `metadata` (garder la liste à 14 éléments).
- [ ] **Step 2: Run** `cargo test --test test_search` — Expected: FAIL.
- [ ] **Step 3: Implémenter** — `meili_doc_json` : ajouter `"metadata": row.metadata,` après `"status"` ; `ensure_settings` : `searchableAttributes` devient `["titre", "filename", "person_name", "text_content", "metadata"]`.
- [ ] **Step 4: Run** `cargo test --test test_search` puis `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit**

```bash
git add backend/src/meili.rs backend/src/routes/documents.rs backend/tests/test_search.rs
git commit -m "feat(ged): metadata cherchable dans Meili (payload + searchableAttributes + pins)"
```

### Task 5: Frontend — panneau métadonnées sous la prévisualisation

**Files:**
- Create: `frontend/src/hooks/useDocumentDetail.js`
- Modify: `frontend/src/components/PdfViewer.jsx` (props ligne 122, panneau après `.ged-viewer-page` ~751)
- Modify: `frontend/src/components/DocumentsView.jsx` (viewerDoc ~289-298 : passer `types`, `onEditMetadata`, `canWrite`)
- Modify: `frontend/src/styles/index.css` (après `.ged-viewer-page` ~109)

**Interfaces:**
- Consumes: `GET /api/documents/{id}` (existe, cloisonnement 403 géré) → shape `document_item_json` : `metadata`, `aiMetaKeys`, `typeId`/`typeCode`, `titre`, `dateDebut`, `dateFin` ; `types` déjà chargés dans DocumentsView (items `{id, code, libelle, meta_schema}` — snake_case `meta_schema` cf. AdminView.jsx:72) ; `actions.openEdit({…doc, _initialSection: 'metadata'})` existant ; invalidations existantes `['document']` (DocumentEditDialog.jsx:228) qui cascadent sur la clé ci-dessous.
- Produces: hook `useDocumentDetail(docId)` → query `useApiQuery` (socle) clé **`['document', docId]`** (singulier → cascade d'invalidation gratuite), `enabled: Boolean(docId)`.

- [ ] **Step 1: Créer `useDocumentDetail.js`** — hook `useDocumentDetail(docId)` : `useApiQuery({ queryKey: ['document', docId], endpoint: `/api/documents/${docId}`, enabled: Boolean(docId) })` (miroir signature `useApiQuery` du socle utilisée dans useDocumentActions.js).
- [ ] **Step 2: CSS** `index.css` — `.ged-meta-panel` : bloc sous la zone page (marges `--hub-space-3`, border-top `--hub-color-border`, max-height ~`24vh` + `overflow:auto` interne, jamais d'animation) ; `.ged-ai-badge` : motif `.ged-badge-muted` (~ligne 65) en tokens — fond `var(--hub-color-primary-soft)`, couleur `var(--hub-color-primary)` ; dark automatique. Commentaire header de bloc miroir des sections existantes.
- [ ] **Step 3: Panneau dans PdfViewer.jsx** — sous `.ged-viewer-page`, `<aside className="ged-meta-panel">` :
  - header : « Métadonnées » + bouton `Modifier` (`hub-button hub-button-secondary hub-button--sm`) rendu SEULEMENT si prop `onEditMetadata` fournie (DocumentsView ne la passe que si `canWrite`) ;
  - corps : section *Fiche* (titre, date début, date fin) puis *Champs du type* : clés de `metadata` dans l'ordre du `meta_schema` du type (lookup par `typeId` dans la prop `types`), libellé du schéma, fallback clé brute hors schéma ;
  - badge : chip `✦ IA` (`.ged-ai-badge`, icône Lucide `Sparkles` size 12 + texte « IA ») collé à la valeur quand la clé ∈ `detail.aiMetaKeys` ;
  - états : query loading → `.data-loading` « Chargement des métadonnées… » ; erreur → `.data-error` ; vide (pas de titre différent du filename? non : pas de dates, pas de metadata, pas de schema) → `.data-empty` « Aucune métadonnée extraite » (+ « Ce type ne définit pas de champs » quand typé sans schema) ;
  - `types`/`onEditMetadata`/`canWrite` en props optionnelles (défaut `[]`/`null`) — appel existant sans ces props reste valide.
- [ ] **Step 4: Câblage DocumentsView.jsx** — `<PdfViewer doc={viewerDoc} … types={types} canWrite={canWrite} onEditMetadata={canWrite ? () => actions.openEdit({ …viewerDoc, _initialSection: 'metadata' }) : null} />` (mirer la construction déjà utilisée par le menu contextuel ligne ~265).
- [ ] **Step 5: Vérification app (verify-feature)** — `make build && make up` (ou `make restart-api && make restart-frontend` si images à jour), puis `make logs-api` : migrations 010 appliquée au boot (« Base de données initialisée ») ; parcours manuel : ouvrir un doc typé avec metadata → panneau sous la preview, badges sur les clés IA, chip absent sur une valeur éditée (Task 3 a déjà évité la clé) ; bouton Modifier ouvre le dialogue ancré « métadonnées » et le panneau se rafraîchit après sauvegarde (invalidation cascade) ; doc sans type → état vide ; dark mode → tokens auto.
- [ ] **Step 6: Commit**

```bash
git add frontend/src/hooks/useDocumentDetail.js frontend/src/components/PdfViewer.jsx frontend/src/components/DocumentsView.jsx frontend/src/styles/index.css
git commit -m "feat(ged): panneau métadonnées sous prévisualisation avec badges IA par champ"
```

### Task 6: Vérification finale de branche

**Files:** aucun (vérification + préparation merge)

- [ ] **Step 1:** `make test` — Expected: PASS (suite complète backend).
- [ ] **Step 2:** parcours Review Focus (5 points) sur l'app lancée — chaque comportement attendu vérifié à la main.
- [ ] **Step 3:** préparer le merge (étape 4 `agent-isolation-git`, SOUS LOCK) : merge `feat/meta-panel-indexation` → `main`, **`release-on-main` obligatoire** (bump minor → 0.16.0 : feature nouvelle + note CHANGELOG incluant la limitation repli SQL dégradé), push, puis `bash scripts/parc-isolate --cleanup feat/meta-panel-indexation`.
