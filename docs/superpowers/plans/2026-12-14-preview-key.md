# Preview key Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** L'admin choisit dans la modale du type quel champ suggéré s'affiche comme mini-fiche dans la colonne MÉTADONNÉES de la liste (prévisualisation).

**Architecture:** colonne `document_types.preview_key TEXT NULL` ; backend : validation « la clé doit appartenir au meta_schema » (422 sinon), dual_option (absent inchangé / null efface), GET renvoie la clé, reset-meta nettoie si la base par défaut ne contient plus la clé ; front : select dans TypeForm + MetaChips affiche le champ choisi (valeur « — » si vide, retombée Auto si la clé est hors schéma).

**Tech Stack:** SQL migration, Rust (axum/sqlx), React.

**Spec:** `docs/superpowers/specs/2026-12-14-preview-key-design.md`

## Global Constraints

- Sémantique dual_option miroir `meta_schema` : absent = inchangé (PUT) / NULL (POST), null = effacer, valeur = setter (422 si hors schéma).
- Comportements par défaut préservés : `preview_key` NULL → premier champ utile du meta_schema (comportement actuel).
- Tokens HUBCSS front uniquement ; conventions `ged-` ; pas d'animation nouvelle.

## Review Focus

1. POST/PUT `preview_key` hors schéma → 422 propre.
2. PUT `null` → efface ; absent → inchangé.
3. `reset-meta` : preview_key hors base par défaut → NULL (et conservé s'il reste dans la base).
4. MetaChips : champ choisi sans valeur → fiche « clé : — » (pas de substitution silencieuse) ; champ choisi hors schéma du type → retombée Auto.
5. Types sans schema / documents sans type → comportement actuel inchangé.

---

### Task 1: Backend — colonne + validation + GET/POST/PUT/reset

**Files:**
- Create: `backend/migrations/020_preview_key.sql`
- Modify: `backend/src/routes/document_types.rs` (DocumentType, TYPE_COLUMNS, type_json, TypeInput, create, update, reset_meta_schema)
- Test: `backend/tests/test_document_types.rs`

**Interfaces:**
- Produces: GET/POST/PUT renvoient `preview_key: string | null` ; TypeInput `preview_key: Option<Option<String>>` (dual_option).

- [ ] **Step 1: Test RED** (test_document_types.rs, harness DB existant) — 4 sous-cas : POST valide 201+preview_key ; POST hors schéma 422 ; PUT null efface ; reset-meta nettoie (type facture, clé perso hors base).
- [ ] **Step 2: Vérifier RED** (postgres jetable + DATABASE_URL).
- [ ] **Step 3: Implémentation** (migration + code).
- [ ] **Step 4: GREEN** (cargo test complet, suite DB incluse).
- [ ] **Step 5: Commit.**

### Task 2: Front — TypeForm select + MetaChips champ choisi

**Files:**
- Modify: `frontend/src/components/AdminView.jsx` (TypeForm : état, select, submit, sync retrait de ligne)
- Modify: `frontend/src/components/MetaChips.jsx` (entry du champ choisi en tête, « — » si vide, retombée Auto)

- [ ] **Step 1: TypeForm** — état + select « Champ affiché en liste » (Auto + clés du schema) + re-sync retrait + body.
- [ ] **Step 2: MetaChips** — priorité preview_key, « — » si vide, fallback Auto.
- [ ] **Step 3: build + lint:classes verts + Commit.**

### Task 3: verify-feature + finalisation

- [ ] **Step 1: build Docker + migration au boot + logs propres.**
- [ ] **Step 2: smoke** : choisir `nom_prenom` sur bulletin_salaire → la liste montre la fiche Nom Prenom (avec « — » si vide).
- [ ] **Step 3: merge sous lock + release patch + cleanup.**
