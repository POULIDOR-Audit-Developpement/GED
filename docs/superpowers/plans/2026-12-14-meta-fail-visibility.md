# Meta-fail visibility Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rendre visible l'échec de la relance IA (doc-ia down / status=error / timeout) — aujourd'hui le job meta est best-effort, l'échec est totalement silencieux.

**Architecture:** 3 couches — (1) migration SQL : `ai_events` accepte `meta_failed` ; (2) worker : `extract_meta` insère l'event aux 3 points d'échec IA ; ticker `ai-progress` expose `meta_failed` (ids surveillés dont le DERNIER event IA est `meta_failed`) ; (3) front : `DocumentsView` dérive le Set (épuré des ids actifs) et le passe `PdfViewer → DocumentMetaPanel` qui affiche un bandeau d'alerte.

**Tech Stack:** SQL migrations, Rust (axum/sqlx), React + TanStack Query (ticker existant).

**Spec:** `docs/superpowers/specs/2026-12-14-meta-fail-visibility-design.md`

## Global Constraints

- Job meta reste **best-effort** : jamais d'échec du worker, pas de retry auto (design inchangé).
- Tokens `--hub-*` uniquement front ; conventions `ged-` ; classes HUBCSS existantes (hub-alert).
- Migration ADDITIVE (conventions socle, miroir 018) ; le CHECK conserve les 5 valeurs existantes + `meta_failed`.
- Ticker : la réponse reste un objet JSON ; nouveaux champs ADDITIFS (clients actuels ignorent l'inconnu).

## Review Focus

1. **Relance réussie** → le dernier event devient `suggested`/`corrected` (ou le doc est enrichi) → l'id sort de `meta_failed` → le bandeau disparaît au tick suivant.
2. **Échec pendant job en vol** → l'id est actif → PAS de bandeau (le badge live s'affiche) — l'alerte n'apparaît qu'une fois le job fini.
3. **Échec non-IA** (document disparu, sans fichier, sans type) → PAS d'event `meta_failed` (rien à signaler à l'utilisateur).
4. **Aucun event** (doc jamais relancé) → pas d'id dans `meta_failed` → pas de bandeau.
5. **Rétro-compat ticker** : anciens clients (autres onglets) qui ignorent `meta_failed` ne cassent pas.

---

### Task 1: Migration + worker `meta_failed`

**Files:**
- Create: `backend/migrations/019_ai_meta_failed_event.sql`
- Modify: `backend/src/ai.rs` (extract_meta — 3 points d'échec IA, l. ~353/357-359/362-364)

**Interfaces:**
- Produces: valeur d'event `meta_failed` ; helper async `record_meta_fail(pool, document_id)` (privé ai.rs).

- [ ] **Step 1: Migration** (style 018 : header comment + ADDITIVE)

```sql
ALTER TABLE ai_events DROP CONSTRAINT ai_events_event_check;
ALTER TABLE ai_events ADD CONSTRAINT ai_events_event_check CHECK (event = ANY(
  ARRAY['suggested'::text, 'accepted'::text, 'corrected'::text,
        'cleared'::text, 'identity_auto'::text, 'meta_failed'::text]));
```

- [ ] **Step 2: Worker** — helper + 3 appels (`post_analysis` None / `poll_analysis` None / `status != done`), avant chaque `return false`. Insert : `INSERT INTO ai_events (id, document_id, event) VALUES ($1,$2,'meta_failed')` best-effort (`let _ =`, log si err).

- [ ] **Step 3: cargo test vert** (régression, la suite n'a pas de DB de test — design repo).

- [ ] **Step 4: Commit** `feat(ai): events meta_failed aux échecs IA du job meta + migration CHECK`

### Task 2: Ticker `meta_failed`

**Files:**
- Modify: `backend/src/routes/documents.rs` (ai_progress, l. 1938-2011)

**Interfaces:**
- Consumes: `ai_events` (idx document_id existant).
- Produces: champ réponse `meta_failed: Vec<String>` (ids dont le DERNIER event = meta_failed).

- [ ] **Step 1: Requête** (si `ids` non vide, miroir du bloc `active`) :

```sql
SELECT document_id FROM (
  SELECT DISTINCT ON (document_id) document_id, event
  FROM ai_events WHERE document_id = ANY($1)
  ORDER BY document_id, created_at DESC
) latest WHERE event = 'meta_failed'
```

- [ ] **Step 2: Réponse** — ajouter `"meta_failed": meta_failed` au Json.

- [ ] **Step 3: cargo test vert + commit** `feat(ai): ticker ai-progress expose meta_failed`

### Task 3: Front — bandeau panneau viewer

**Files:**
- Modify: `frontend/src/components/DocumentsView.jsx` (dériver le Set épuré des actifs, passer `metaFailedIds` à PdfViewer)
- Modify: `frontend/src/components/PdfViewer.jsx` (prop, passer au panel)
- Modify: `frontend/src/components/DocumentMetaPanel.jsx` (bandeau)

**Interfaces:**
- Consumes: ticker `meta_failed` (useAiProgress retourne le ticker complet), `activeIds` déjà dérivé.
- Produces: prop `metaFailedIds: Set | undefined` ; bandeau conditionnel dans le panneau.

- [ ] **Step 1: DocumentsView** — `const metaFailedIds = ticker.data?.meta_failed ? new Set(ticker.data.meta_failed.filter((id) => !activeIds?.has(id))) : undefined` (undefined = tick pas encore reçu → pas d'alerte supposée). Passer en prop à PdfViewer.

- [ ] **Step 2: PdfViewer** — nouvelle prop `metaFailedIds = undefined`, re-transmise à DocumentMetaPanel.

- [ ] **Step 3: DocumentMetaPanel** — prop `metaFailedIds = undefined` ; si `metaFailedIds?.has(docId)` : bandeau `hub-alert hub-alert-warning` en tête du panneau : « Détection IA indisponible — relancez les métadonnées (bouton « Relancer » ou analyse) plus tard. »

- [ ] **Step 4: build + lint:classes verts + commit** `feat(front): bandeau « Détection IA indisponible » dans le panneau métadonnées`

### Task 4: verify-feature + finalisation

- [ ] **Step 1: make build && make up** (backend Rust recompilé, migration appliquée au boot) ; logs propres ; `\d ai_events` montre le nouveau CHECK.
- [ ] **Step 2: Test intégration ticker** : insérer un event `meta_failed` factice pour le doc de test en DB → `curl /api/documents/ai-progress?ids=…` renvoie l'id dans `meta_failed` ; purger l'event de test.
- [ ] **Step 3: Smoke** : user relance une détection en échec réel si possible, bandeau visible puis disparition après succès.
- [ ] **Step 4: Commit clôture si correctifs.**
