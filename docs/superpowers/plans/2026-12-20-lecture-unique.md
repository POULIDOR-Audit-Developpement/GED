# Lecture unique — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Une seule lecture par document : le texte extrait par doc-ia (vision, déjà présent dans la réponse v0.4) alimente `text_content`/la recherche — tesseract disparaît du chemin nominal et devient le fallback (IA off, opt-out, doc-ia muet, texte doc-ia vide). Scannés ~2-3 min → ~30 s-1 min ; PDF corrompus cherchables.

**Architecture:** `extract_text` ne lance plus tesseract : pdftotext (PDF) → `Text` ou `Scan` (nouveau variant < 20 car.) ; `image/*` → `Scan` ; autres → `Skipped`. Le worker, sur `Scan` : sonde doc-ia 2 s → KO = OCR immédiat (chemin historique) / OK = chemin IA (pending, pas d'identity/sync tant que pas de texte). Dans `ai.rs`, chaque résultat doc-ia portant un texte exploitable écrit `text_content` (`AND text_content IS NULL`) + `search_status='indexed'` INDÉPENDAMMENT du succès type/méta, puis enfile `identity` + `sync` (1 fois — garde). Fallbacks : wait doc-ia épuisé ou résultat sans texte → OCR une fois via `extraction::ocr_fallback` → sinon terminal `'failed'` + sync. Pivot : inchangé (+ texte doc-ia bonus).

**Tech Stack:** Rust (tokio, sqlx), wiremock + PG jetable, pdftotext/tesseract réels sur l'hôte de test.

**Spec:** `docs/superpowers/specs/2026-12-20-lecture-unique-design.md` (approuvée 2026-12-20, arbitrages builder check intégrés : sonde rapide 2 s, écriture texte indépendante, terminal `failed`, pivot statu quo, images = scan).

## Global Constraints

- `extract` n'exécute JAMAIS tesseract (le fallback vit dans l'extract-worker sur sonde KO / IA off / opt-out, et dans les jobs IA après échec de texte) — helper partagé `ocr_fallback_and_finalize` (worker ou ai.rs, un seul propriétaire d'écriture : `AND text_content IS NULL`).
- `'pending'` n'est JAMAIS terminal : toute branche qui n'écrit pas de texte finit en `'indexed'` (texte obtenu), `'skipped'` (mime), ou `'failed'` + sync par titre.
- RGPD : `ai_suggestions` reste SANS le champ `text` (012 inchangé) ; `text_content` = contenu documentaire (purge inchangée).
- Contrat doc-ia inchangé ; garde `X-App-Slug`/notify/opt-out phases 1-2 inchangées.
- Rust : fmt + clippy sans nouvelle erreur par commit ; SKIP == 0 exigé sur tout run (ruling phase 2).
- Discipline : `test_ai_classify` validé en `--test-threads=1` (flaky parallèle documenté).

## Review Focus

1. **Scan + IA ON → ZÉRO tesseract dans le chemin nominal** : `ocr_pdf` jamais appelé tant que doc-ia répond. *(piné Task 3.)*
2. **Un seul writer de texte** : garde `AND text_content IS NULL` — classify/meta/OCR-fallback ne s'écrasent jamais. *(piné Task 3.)*
3. **Identity/sync APRÈS le texte** : jamais enfilés sur un doc `pending` sans texte ; exactement une fois après l'écriture. *(piné Task 3.)*
4. **`pending` jamais terminal** : scan + doc-ia muet → OCR fallback → sinon `'failed'` + sync. *(piné Task 4.)*
5. **PDF numérique inchangé** : texte local ≥ 20 car. → chaîne historique complète (aucun appel doc-ia pour le texte, identity+sync par extract). *(piné Task 3.)*

---

### Task 1: `extraction.rs` — split pdftotext / OCR-fallback + variant `Scan`

**Files:**
- Modify: `backend/src/extraction.rs`
- Modify: `backend/tests/common/mod.rs` (helper `scan_pdf()` — PDF valide sans couche texte, validé hôte : pdftotext exit 0, ~1 car.)
- Test: `backend/tests/test_extraction.rs` (nouveau, léger) — miroir style `test_worker` pour extraction pure

**Interfaces:**
- Produces: `pub enum ExtractOutcome { Text(String), Scan, Skipped }` (Text/Skipped inchangés) ; `extract_text` ne lance plus tesseract : PDF → pdftotext → ≥20 car. = `Text`, < 20 = `Scan`, erreur = `Err` ; `image/*` → `Scan` ; autres → `Skipped` ; `pub async fn ocr_fallback(path, mime, settings) -> Result<String, String>` (l'OCR historique : pdftoppm+tesseract pour pdf, tesseract pour image).

- [ ] **Step 1: Test d'abord** — `scan_pdf()` dans common (pdf dessin sans texte) ; test : `extract_text(scan_pdf, "application/pdf")` → `Scan` ; `extract_text(minimal_pdf("...20+ chars..."), "application/pdf")` → `Text`; `extract_text(bytes, "application/zip")` → `Skipped`.
- [ ] **Step 2: Run** → FAIL (variant Scan inexistante).
- [ ] **Step 3: Implémenter** — variant + branches (pdftotext seul ; image → Scan ; autres → Skipped) ; `ocr_fallback` = l'ex-OCR (pdftoppm+tesseract / tesseract) déplacée, signature inchangée à l'interne.
- [ ] **Step 4: Run** `cargo test --test test_extraction` → PASS ; `test_worker` PASS (le worker teste encore l'ancien flow via Text/Err — Task 2 adapté ensuite ; ce step piné après Task 2).
- [ ] **Step 5: Commit** `feat(search): extraction pdftotext-seule + variant Scan + ocr_fallback (lecture unique T1)`

### Task 2: worker — `Scan` traité (sonde 2 s → OCR immédiat ou chemin IA pending)

**Files:**
- Modify: `backend/src/worker.rs` (`process_extract` : branche `Scan` + helper `ocr_now_and_finalize`)
- Test: `backend/tests/test_ai_classify.rs` (monture existante)

**Interfaces:**
- Consumes: Task 1 (`Scan`, `ocr_fallback`), phases 1-2 (probe `get_models_with_timeout(2s)`, gardes notify/opt-out).
- Produces: branche Scan — probe KO → OCR → texte local → chaîne historique (identity+sync par extract) ; probe OK → search_status reste `pending`, enfile classify/meta (élégibilité phase 1 inchangée), **pas** d'identity/sync, job done.

- [ ] **Step 1: Tests d'abord** — (a) scan + probe KO (hub SANS doc-ia) → OCR local → `indexed` + identity+sync enfilés + notify si source_app (compteur 1) ; (b) scan + probe OK (doc-ia monté) → job done, `search_status='pending'`, **0 tesseract** (aucune trace OCR log/temps : assert sur l'absence du fallback — pdftoppm non exécuté = job rapide < 5 s), classify enfilé si éligible.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implémenter** — arm `Scan` dans `process_extract` : `let sollicitable = ged.ged_ai_enabled && !ai_opt_out ; let probe_ok = sollicitable && docia::get_models_with_timeout(state, Duration::from_secs(2)).await.is_some();` → probe OK : enqueue classify/meta (élégibilité run_classify_and_meta réutilisée sans notify spécial — notify par méta inchangé), `complete_job` ; probe KO ou non sollicitable : `ocr_now_and_finalize` (ocr_fallback → écrire texte (si ≥ seuil) + indexed + identity/sync ; OCR vide/erreur → `failed` + sync) → complete.
- [ ] **Step 4: Run** → PASS ; `test_worker` complet PASS.
- [ ] **Step 5: Commit** `feat(search): branch Scan — sonde doc-ia 2s, OCR immédiat sinon chemin IA pending (T2)`

### Task 3: ai.rs — le texte doc-ia écrit `text_content`, identity/sync suivent

**Files:**
- Modify: `backend/src/ai.rs` (`classify_document` + `extract_meta` : capture `result.text` → écriture gardée → identity/sync)
- Test: `backend/tests/test_ai_classify.rs`

**Interfaces:**
- Consumes: Task 1 (`Scan`), Task 2 (chemin IA pending), phase 2 (notify par méta).
- Produces: après CHAQUE résultat doc-ia à texte exploitable : `UPDATE documents SET text_content=$2, search_status='indexed' WHERE id=$1 AND text_content IS NULL` → si écrit : INSERT `identity` + INSERT `sync` (1 fois — garde « pas d'identity/sync existants en pending/running »).

- [ ] **Step 1: Test d'abord** — scan (pdf sans texte) + IA ON + doc-ia mock renvoyant `result.text` (≥ 20 car.) → après classify + méta : `text_content` = **le texte doc-ia** (≠ OCR), `indexed`, 1 job identity + 1 sync enfilés APRÈS écriture, notify méta inchangé ; résultat doc-ia SANS texte + fallback OCR vide (scan_probe) → `'failed'` + sync (Review Focus 4).
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implémenter** — dans les deux fonctions : après réception `result` (avant branches classification/méta), extraire `result.text` ; si ≥ 20 car. → UPDATE gardé → si rows_affected==1 → INSERT identity + INSERT sync (miroir des INSERT inline existants) ; **fallback OCR** : wait doc-ia épuisé OU texte doc-ia absent → `ocr_fallback` (une fois) → texte OK = même écriture+enfilement ; OCR échec/vide = `'failed'` + sync.
- [ ] **Step 4: Run** `test_ai_classify --test-threads=1` → PASS complet.
- [ ] **Step 5: Commit** `feat(search): le texte doc-ia alimente text_content — identity/sync suivent (T3)`

### Task 4: pivot + relance manuelle alignés

**Files:**
- Modify: `backend/src/worker.rs` (pivot : doc-ia texte écrit par ai.rs — vérifier identity/sync en cascade), `backend/src/ai.rs` (`process_classify` côté worker déjà en cascade — vérifier texte)

- [ ] **Step 1: Test** — pivot PDF corrompu + doc-ia mock renvoyant texte → après classify+meta : `text_content` = texte doc-ia + `indexed` + identity+sync+notify ; PDF corrompu + IA OFF → `'failed'` + sync (statu quo, Review Focus design Q4).
- [ ] **Step 2: Run** → ajuster si cascade manquante (écrire texte déjà couvert par Task 3 — vérifier l'ordre identity/sync après ÉCRITURE, pas avant).
- [ ] **Step 3: Run** suites complètes → PASS.
- [ ] **Step 4: Commit** `feat(search): pivot + relance — texte doc-ia et cascades alignés (T4)`

### Task 5: Vérification complète

- [ ] **Step 1:** fmt --check + clippy 0 erreur + **suite complète** (parallel) ; `test_ai_classify` en séquentiel si flake.
- [ ] **Step 2:** Boot Docker worktree (`.env` dédié) → health + migration éventuelle (aucune prévue) → `make down`.
- [ ] **Step 3:** Ledger + commit finaux.

## Self-Review (fait à l'écriture)

- **Spec coverage** : décisions 1-6 → T1 (split), T2 (sonde/OCR/IA-pending), T3 (texte doc-ia + cascades + fallback), T4 (pivot/relance), RGPD inchangé (aucune écriture texte dans ai_suggestions). ✓
- **Review Focus** : 5 lignes, pinées T2/T3. ✓
- **Type consistency** : `Scan`, `ocr_fallback`, gardes `text_content IS NULL` — nommés identiquement. ✓
- **Risque principal** (documenté) : fallback OCR « succès » non testable simplement en synthetic (rendu+tesseract réel couvre le cas via minimal_pdf ; scan_probe teste le terminal).
