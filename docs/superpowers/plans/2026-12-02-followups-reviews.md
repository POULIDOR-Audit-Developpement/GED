# Follow-ups reviews v0.23.0 + v0.24.0 — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Traiter les 25 follow-ups laissés par les reviews (v0.23.0 + v0.24.0) : réactivation des fiches, IA sur documents scannés, purge des suggestions, fixes TOCTOU/gating/UX/docs.

**Architecture:** Presque tout est pré-arbitré par les reviews (fixes suggérés + rulings). Deux petites évolutions : `lookup?actif=false` + toggle front pour la réactivation ; job `identity` tente le candidat doc-ia même sans `text_content` (documents scannés, OCR raté — doc-ia lit le fichier lui-même).

**Tech Stack:** Rust/Axum + sqlx, React + socle, harness `tests/common`.

**Spec:** `docs/superpowers/specs/2026-12-02-fiche-personne-design.md` (socle existant) + les findings des reviews (ledger précédent, reportés ici par item).

## Global Constraints

- Toutes les contraintes v0.23.0/v0.24.0 s'appliquent : `detail_response` français, 401/403 byte-exact, fail-closed domaine, tokens `--hub-*`, classes HUBCSS réelles, Lucide `hub-icon`, TDD backend, build front + `make lint-classes`.
- La réactivation reste une opération `persons_crud` (seuil, défaut manager) et **directe** (pas de ConfirmDialog — décision v0.24 : seule la désactivation est confirmée).
- Le candidat doc-ia sans `text_content` reste **best-effort total** : doc-ia KO → rien, jamais bloquant ; le scan local reste impossible sans texte (pas de NER).
- Purge/refresh des suggestions : au **DELETE** d'une fiche → purger les suggestions `identity` dont `matches` contient l'id ; au **renommage** → mettre à jour les copies nom/prénom dans les suggestions existantes (read-modify-write Rust, pas de SQL JSONB exotique).

## Review Focus

1. Une fiche désactivée ne peut plus recevoir de rattachement — `attach_refuses_deactivated_person` (Task 1).
2. Annulation/race pendant réactivation : le PUT `actif=true` ne part que sur la ligne ciblée — couvert par le test du toggle (Task 3, miroir garde désactivation).
3. Le candidat doc-ia sur document sans texte ne crée jamais de suggestion si doc-ia échoue — `scanned_doc_candidate_best_effort` (Task 1).
4. Purge au DELETE : aucune suggestion orpheline après suppression — `delete_person_purges_identity_suggestions` (Task 1).
5. Renommage : la suggestion affiche le nouveau nom — `rename_refreshes_identity_suggestion` (Task 1).

---

### Task 1: Backend — réactivation, scanned IA, suggestions, fixes

**Files:**
- Modify: `backend/src/routes/persons.rs` — lookup : param `actif: Option<bool>` (défaut true ; `false` = inactives uniquement) ; `resolve_identity_or_422`/attach : refuse fiche désactivée (422 « Fiche désactivée ») ; DELETE : purge suggestions `identity` contenant l'id (post-filtre Rust) ; renommage : refresh nom/prénom dans les suggestions existantes ; TOCTOU : `deactivate_delete` transactionnel (`DELETE … WHERE NOT EXISTS (SELECT 1 FROM documents …)` ou tx BEGIN/COMMIT)
- Modify: `backend/src/identity.rs` — `run_identity_job` : si `text_content` NULL → sauter le scan local mais **tenter le candidat doc-ia** (best-effort inchangé) ; doc comment à jour
- Modify: `backend/src/routes/documents.rs` — wording 409 `analyze_document` : si job identity enfilé, message reflète « rattachement local lancé » ; `write_manager` : `DefaultBodyLimit` explicite
- Modify: `backend/src/thresholds.rs` — `check_threshold` : bypass service account (miroir `allowed_domains`, avant la comparaison de rôle)
- Modify: `backend/migrations/017_persons_local.sql` — header : bullet « DEFAULT 'local' » retiré/corrigé (volontairement absent — miroir lignes 42-51)
- Modify: `backend/tests/test_identity_job.rs` — renommer `mockito_server` → `docia_server` ; + `reindex_does_not_enqueue_identity` ; + `scanned_doc_candidate_best_effort` ; + garde-fous candidat (vide, >80, status≠done, fields manquant → `Nothing`)
- Modify: `backend/tests/test_persons_local.rs` — + pin 401 byte-exact sur le sous-router ; + `delete_person_purges_identity_suggestions` ; + `rename_refreshes_identity_suggestion` ; + `attach_refuses_deactivated_person` ; supprimer l'assertion dupliquée d'`upload_partial_ext_fields_is_422`
- Modify: `docs/API.md` — lookup `actif`, fiche/comportement scannés, 409 analyze

**Interfaces:**
- Produces: lookup accepte `actif=false` (inactives only) — consommé par Task 3 ; `check_threshold` bypass SA — transparent ; attach refuse désactivée — le front n'a rien à changer (403/422 banner).

- [ ] **Step 1: Tests qui échouent** (liste ci-dessus — TDD par groupe logique : réactivation/attach → suggestions → scanned IA → fixes)
- [ ] **Step 2: Vérifier l'échec** — `cargo test --test test_persons_local test_identity_job` → FAIL sur les nouveaux.
- [ ] **Step 3: Implémenter** (ordre : attach désactivée → purge/refresh suggestions → scanned candidate → TOCTOU tx → bypass SA → DefaultBodyLimit → wording → header/naming/dup cleanup).
- [ ] **Step 4: Vérifier le vert** — `cargo test` complet → PASS.
- [ ] **Step 5: Commit** — `git commit -m "feat: reactivation fiches (lookup actif) + IA scans + purge suggestions + fixes reviews"`

---

### Task 2: Front — UX mineurs + toggle inactives

**Files:**
- Modify: `frontend/src/components/PersonsAdmin.jsx` — toggle « Afficher les inactives » (checkbox → `actif=false` au lookup) ; ligne inactive : badge gris + bouton **Activer** (PUT actif:true direct, isPending ligne) ; `isPending` par ligne (id en state au lieu de global) pour éditer/désactiver/activer ; soumission Entrée dans PersonEditForm (`onSubmit` form)
- Modify: `frontend/src/components/PersonFiche.jsx` — chip Documents : état erreur (`statsQuery.error` → « Documents — indisponible ») ; sentinelle `setEditing(person)` / `null` ; ordre affichage `[nom, prenom]` dans les matches (aligné ailleurs)
- Modify: `frontend/src/components/DocumentsTable.jsx` — `hub-icon` sur Pencil/Trash2
- Modify: `frontend/src/hooks/useThresholds.js` — docstring : route VIEWER (depuis b6c66ca)
- Modify: `frontend/src/components/PersonSearchField.jsx` — invalidation `['persons-lookup']` à la création inline + reset du formulaire inline (`createForm` fermé si `q` change ou résultat sélectionné)

**Interfaces:**
- Consumes: lookup `actif=false`, PUT persons existant (`actif:true`), seuils via useThresholds.

- [ ] **Step 1: Implémenter** (pas d'infra test JS) — `npx vite build` + `make lint-classes` verts.
- [ ] **Step 2: Commit** — `git commit -m "feat(ui): inactives affichables/reactivables + UX mineurs reviews"`

---

### Task 3: Docs + atelier + release (controller inline)

- [ ] `docs/API.md` : résidu `:1433` (« alimente le cache ») ; commentaires front proxy-metier (`DocumentUpload.jsx:14-18`, `DocumentEditDialog.jsx:14`) ; documentation scannés (§ fiche/analyze)
- [ ] Atelier : `--maj --ref feat/followups-reviews` + exercice (réactivation, scanned candidat best-effort, purge suggestions)
- [ ] Review globale (light — diff de suivi) → merge `release-on-main` (bump minor 0.25.0) → déploiement prod (`make build && make up` — hubctl update reste git-basé) → re-test live candidat doc-ia en prod → todo projet nettoyé
