# doc-ia v0.4.0 — Vision qwen2.5vl:7b + GPU (Plan d'implémentation)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** doc-ia 0.4.0 — bake du modèle vision `qwen2.5vl:7b` (GGUF + mmproj, sha256 vérifiés, aucun pull au boot), vision **systématique** (texte + image 1ʳᵉ page jointe à chaque analyse PDF/image, parité ged-am v2.1), GPU activé via l'overlay existant — contrat API inchangé.

**Architecture:** `docker/Dockerfile.ollama` étendu à deux blobs (gguf + mmproj-projector) avec un seul modèle logique `docia-llm` (alias conservé partout : config, healthcheck compose, entrypoint offline). `TextV1` joint l'image au chat Ollama (champ `images` base64) ; la garde `DOCIA_MIN_TEXT_CHARS` ne court-circuite plus QUE quand ni texte ni image ne sont disponibles. L'overlay `docker-compose.gpu.yml` (déjà prêt) devient le mode de déploiement cible.

**Tech Stack:** Rust axum, Ollama 0.40.17 (base épinglée), Qwen2.5-VL-7B-Instruct Q4_K_M (Apache 2.0) + mmproj, wiremock, pdftoppm/tesseract.

**Spec:** `docs/superpowers/specs/2026-11-30-docia-branchement-ged-design.md` (§4 ; §4.2 = vision systématique). **NOTE DE RANGEMENT** : ce plan vit dans ged-am mais s'exécute dans le repo `doc-ia` — copier ce fichier ET la spec dans `doc-ia/docs/superpowers/{plans,specs}/` à la Task 1. L'exécution exige un worktree isolé doc-ia (`bash scripts/parc-isolate feat/docia-v04-vision "Vision qwen2.5vl + GPU"` depuis APPS/doc-ia).

## Global Constraints

- **100 % local** : aucune URL externe dans le code, aucun pull au boot ; gguf + mmproj téléchargés UNIQUEMENT au `docker build`, sha256 vérifiés (`sha256sum -c`).
- Licence modèle : **Apache 2.0** (Qwen2.5-VL-7B-Instruct, GGUF unsloth).
- **Contrat API inchangé** : `m2m_share.yaml` garde ses 4 routes (structure) ; seuls la description et l'exemple de `GET /api/v1/models` sont mis à jour (modèle qwen2.5vl:7b).
- Alias modèle logique **`docia-llm` conservé** partout (défaut `DOCIA_MODEL`, healthcheck compose `ollama ls | grep -q docia-llm`, entrypoint offline).
- `DOCIA_PROCESSOR` reste `text-v1` (enrichi) ; pas de nouveau processeur — vision-v1 GLM-OCR est v1.1 (hors périmètre).
- Quotas : **hors périmètre** (arbitrage du 30/11 — reportés à v1.0).
- Tests : stub Ollama par wiremock (`Config::from_map` + `DOCIA_OLLAMA_URL` = point d'injection unique), DB jetable skip gracieux, `skip` sans pdftoppm.
- Bump de version + CHANGELOG à la merge via `release-on-main` (hors périmètre).

## Review Focus

1. **PDF natif riche en texte** → l'appel LLM doit PORTER l'image (vision systématique, pas fallback) : sinon régression invisible vs ged-am (le layout est décisif facture vs bulletin même sur du texte natif). → Test `chat_payload_carries_image_for_native_pdf` (Task 5).
2. **Scan sans texte** (OCR texte vide) → analyse vision-only réussie, propositions présentes (pas de propositions vides). → Test `chat_payload_vision_only_without_text` (Task 5).
3. **Ni texte ni image** (rasterisation échouée + texte < `DOCIA_MIN_TEXT_CHARS`) → propositions vides + warning `texte_insuffisant`, aucun appel LLM, jamais d'invention. → Test `insufficient_text_no_image_no_llm` (Task 5).
4. **Modèle importé sans projector** → répondrait en texte seul (vision muette) : vérifier que `ollama show docia-llm` liste bien le projector mmproj au build. → Verification Task 1.
5. **Cold start GPU** (chargement 7B au premier appel) → healthcheck `start_period` + `OLLAMA_KEEP_ALIVE` ; analyse réelle < `DOCIA_LLM_TIMEOUT_SECS`. → Task 7 (vérif GPU réel).

---

### Task 1: Dockerfile.ollama 2 blobs (gguf + mmproj) + Modelfile

**Files:**
- Modify: `docker/Dockerfile.ollama` (ARG l.20-21, téléchargement l.33-39, create l.45-54)
- Modify: `docker/Modelfile` (FROM unique → double FROM)
- Modify: `.env.example` (section LLM l.89-109 : nouvelles valeurs URL/SHA)

**Interfaces:**
- Produces: image ollama contenant `docia-llm` avec projector vision ; ARGs `DOCIA_MODEL_URL`, `DOCIA_MODEL_SHA256`, `DOCIA_MMPROJ_URL`, `DOCIA_MMPROJ_SHA256`.

- [ ] **Step 1: Télécharger les blobs et figer les sha256** (action locale, hors repo) :

```bash
cd /tmp/opencode && mkdir -p docia-model && cd docia-model
curl -fL --retry 3 -o qwen2.5-vl-7b-instruct-q4_k_m.gguf "https://huggingface.co/unsloth/Qwen2.5-VL-7B-Instruct-GGUF/resolve/main/Qwen2.5-VL-7B-Instruct-Q4_K_M.gguf"
curl -fL --retry 3 -o mmproj-f16.gguf "https://huggingface.co/unsloth/Qwen2.5-VL-7B-Instruct-GGUF/resolve/main/mmproj-F16.gguf"
sha256sum qwen2.5-vl-7b-instruct-q4_k_m.gguf mmproj-f16.gguf
```
Attendu : deux hash stables — à copier dans les ARG (Step 2). Vérifier la licence (Apache 2.0) sur la page du repo unsloth.

- [ ] **Step 2: Dockerfile.ollama** — remplacer les ARG par :

```dockerfile
ARG DOCIA_MODEL_URL=<URL GGUF du Step 1>
ARG DOCIA_MODEL_SHA256=<hash du Step 1>
ARG DOCIA_MMPROJ_URL=<URL mmproj du Step 1>
ARG DOCIA_MMPROJ_SHA256=<hash du Step 1>
```
Étendre le bloc téléchargement (miroir l.33-39) : second `curl -fL --retry 3 -o /models/mmproj-f16.gguf "${DOCIA_MMPROJ_URL}"` + second `sha256sum -c -`. `ENV DOCIA_MODEL_NAME=docia-llm` inchangé.

- [ ] **Step 3: Modelfile** — double FROM (Ollama supporte gguf + projector) :

```
FROM /models/qwen2.5-vl-7b-instruct-q4_k_m.gguf
FROM /models/mmproj-f16.gguf
PARAMETER temperature 0.1
PARAMETER stop "<|im_start|>"
PARAMETER stop "<|im_end|>"
```
(ChatML identique qwen2.5-VL — vérifier via `ollama show docia-llm` que le template est bien ChatML et qu'un **Projector** est listé.)

- [ ] **Step 4: Vérifier le build + la vision** — `docker build -f docker/Dockerfile.ollama -t docia-ollama:test .` puis dans le conteneur : `ollama list` (docia-llm présent) et `ollama show docia-llm` (**Projector listé**, template ChatML). Entrypoint offline (`ollama-entrypoint.sh`) inchangé : la recréation depuis `/models` fonctionne avec le Modelfile 2 blobs.

- [ ] **Step 5: .env.example** — mettre à jour `DOCIA_MODEL_URL`, `DOCIA_MODEL_SHA256`, ajouter `DOCIA_MMPROJ_URL`, `DOCIA_MMPROJ_SHA256` (même style, commentaires : qwen2.5vl:7b ≈ 6 Go + mmproj ≈ 800 Mo, Apache 2.0).

- [ ] **Step 6: Commit**

```bash
git add docker/Dockerfile.ollama docker/Modelfile .env.example
git commit -m "feat(docia): bake qwen2.5vl:7b + mmproj (vision, 2 blobs sha256 vérifiés)"
```

---

### Task 2: Compose GPU cible (mémoire, pass-through mmproj)

**Files:**
- Modify: `docker-compose.yml` (service ollama l.162-200 : args build, limite mémoire ; service api pass-through l.100-111 si applicable)

**Interfaces:**
- Consumes: Task 1 (ARG mmproj).
- Produces: compose prêt pour `docker compose -f docker-compose.yml -f docker-compose.gpu.yml up -d`.

- [ ] **Step 1: Args build** — ajouter au service ollama (miroir l.163-168) : `DOCIA_MMPROJ_URL=${DOCIA_MMPROJ_URL:-<URL Step 1 Task 1>}` et `DOCIA_MMPROJ_SHA256=${DOCIA_MMPROJ_SHA256:-<hash>}` ; mettre à jour les défauts MODEL_URL/SHA.

- [ ] **Step 2: Limite mémoire** — `deploy.resources.limits.memory: 6g` → **12g** (le 7B Q4_K_M + mmproj + contexte ne tiennent pas sous 6g) ; mettre à jour le commentaire l.189-190 (« v0.4 : qwen2.5vl:7b, GPU via overlay »). `start_period: 300s` conservé ; ajouter `OLLAMA_KEEP_ALIVE=30m` au `environment` (charge le modèle chaud entre analyses, miroir ged-am).

- [ ] **Step 3: Vérifier le contrat compose**

```bash
docker compose config --quiet && echo OK
docker compose -f docker-compose.yml -f docker-compose.gpu.yml config --quiet && echo OK
```

- [ ] **Step 4: Commit**

```bash
git add docker-compose.yml
git commit -m "feat(docia): compose vision (args mmproj, mémoire 12g, keep-alive GPU)"
```

---

### Task 3: extraction.rs — image 1ʳᵉ page

**Files:**
- Modify: `backend/src/extraction.rs` (ajouter fn après `truncate_text` l.164)

**Interfaces:**
- Produces: `pub async fn first_page_image(path: &str, mime: &str) -> Option<(String, Vec<u8>)>` — `Some(("image/png", bytes))` ; None si échec. (Miroir ged-am `extraction.rs:185-241` : PDF → `pdftoppm -png -f 1 -l 1 -r 100` (DPI 100), `image/*` → octets bruts, tmpdir `std::env::temp_dir()/docia-raster-<uuid>`, timeout 30 s `kill_on_drop(true)`.)

- [ ] **Step 1: Tests (failing)** — dans `backend/tests/test_extraction.rs`, miroir ged-am `first_page_image_reads_image_files_directly` / `first_page_image_rasterizes_pdf` : (1) fixture `photo.png` → `Some(("image/png", b))` avec `b` = octets du fichier ; (2) `sample_native.pdf` (skip sans pdftoppm) → `Some` avec header PNG `\x89PNG` ; (3) fichier absent → `None`.

- [ ] **Step 2: Run** — `cargo test --test test_extraction first_page` → FAIL (fn absente).

- [ ] **Step 3: Implémenter** — miroir ged-am ci-dessus ; subprocess bornés par `docia_text_page_timeout_secs`.

- [ ] **Step 4: Run** — `cargo test --test test_extraction` → PASS.

- [ ] **Step 5: Commit**

```bash
git add backend/src/extraction.rs backend/tests/test_extraction.rs
git commit -m "feat(docia): first_page_image (raster 1re page, DPI 100, vision)"
```

---

### Task 4: ollama.rs — chat avec images

**Files:**
- Modify: `backend/src/ollama.rs` (chat_json l.98, payload l.100-110)

**Interfaces:**
- Produces: `pub async fn chat_json_v(&self, system: &str, user: &str, images: &[String]) -> Result<Value, OllamaError>` (base64 déjà encodés) ; `chat_json(system, user)` devient wrapper `chat_json_v(…, &[])` (zéro breakage des appels existants).

- [ ] **Step 1: Test (failing)** — dans `backend/tests/test_ollama.rs` : stub `/api/chat` (pattern `monter_stub_llm`) ; appeler `chat_json_v("s","u", &["<b64 png>".into()])` ; via `server.received_requests()` assert que `messages[1]` porte `"images": ["<b64 png>"]` et que `format`/`stream` sont inchangés ; et que `chat_json("s","u")` porte `images` absent ou vide.

- [ ] **Step 2: Run** — FAIL (fn absente).

- [ ] **Step 3: Implémenter** — payload l.100-110 : ajouter `"images": images` sur le message user **seulement si non vide** (json conditionnel) ; reqwest/timeout inchangés.

- [ ] **Step 4: Run** — `cargo test --test test_ollama` → PASS.

- [ ] **Step 5: Commit**

```bash
git add backend/src/ollama.rs backend/tests/test_ollama.rs
git commit -m "feat(docia): chat multimodal (images base64 dans /api/chat)"
```

---

### Task 5: processor.rs — vision systématique

**Files:**
- Modify: `backend/src/processor.rs` (pipeline `process` l.61-119)

**Interfaces:**
- Consumes: `extraction::first_page_image` (Task 3), `ollama::chat_json_v` (Task 4).
- Produces: `ProcessorOutput` inchangé — le contrat, `parse_llm_json` et `sanitize_result` ne changent pas.

- [ ] **Step 1: Tests (failing)** — dans `backend/tests/test_processor.rs` (fixtures `sample_native.pdf`, `photo.png`, stub LLM Task 4-style) :
  1. `chat_payload_carries_image_for_native_pdf` : PDF natif riche en texte → requête reçue avec `messages[1].images` **non vide** (vision systématique — le layout est décisif même avec du texte) ;
  2. `chat_payload_vision_only_without_text` : image avec OCR vide (fixture photo.png avec tesseract muet ou texte < seuil) → appel LLM **quand même**, propositions présentes ;
  3. `insufficient_text_no_image_no_llm` : force l'échec de rasterisation (fixture PDF corrompu au magic bytes `%PDF-` mais pdftoppm en erreur) + texte < `DOCIA_MIN_TEXT_CHARS` → **aucune** requête `/api/chat`, output `warnings == ["texte_insuffisant"]`, classification/fields vides ;
  4. `skipped_format_unchanged` : `contrat.ps` → toujours `Skipped("format_non_supporte")`, aucune image générée.

- [ ] **Step 2: Run** — FAIL (l'image n'est jamais jointe aujourd'hui).

- [ ] **Step 3: Implémenter** — pipeline `process` : après l'extraction texte (existant), `let image = first_page_image(tmp_path, mime).await` (aucun format analysable n'est exclu : PDF **et** `image/*`) ; décision : `if texte.trim().chars().count() < min_chars && image.is_none()` → propositions vides + `texte_insuffisant` (filet final, l.97-105 déplacé) ; sinon `chat_json_v(systeme, utilisateur, images_b64)` où `images_b64` = base64 STANDARD de `(image.1)` (miroir ged-am l.110-118) — le prompt utilisateur reste `{json!({"texte": text})}` (l'image transite par le champ `images`). Refus `OllamaError::Statut(4xx)` **avec** image → retry une fois texte seul (`chat_json`) — miroir ged-am `vision_chat` l.152-170 ; 5xx/timeout → pas de retry. `parse_llm_json` + `sanitize_result` inchangés.

- [ ] **Step 4: Run** — `cargo test --test test_processor` → PASS ; `cargo test` → PASS (suites existantes : les anciens tests qui pinnaient « texte < 200 → pas d'appel » sont mis à jour vers la nouvelle sémantique filet).

- [ ] **Step 5: Commit**

```bash
git add backend/src/processor.rs backend/tests/test_processor.rs
git commit -m "feat(docia): vision systématique (texte+image, filet min-chars sans image)"
```

---

### Task 6: Docs du contrat (models, README) — suite complète

**Files:**
- Modify: `backend/m2m_share.yaml` (entrée `GET /api/v1/models` l.56-67 : description + exemple)
- Modify: `README.md` (section modèle)
- Test: `cargo test` complet

**Interfaces:**
- Consumes: Tasks 1-5.

- [ ] **Step 1: m2m_share.yaml** — description de `GET /api/v1/models` : « docia-llm = Qwen2.5-VL-7B-Instruct (vision), licence Apache 2.0 » ; exemple `"installed": ["docia-llm:latest"]` inchangé.

- [ ] **Step 2: README** — section modèle : qwen2.5vl:7b baked (gguf + mmproj), vision systématique (chaque PDF/image est analysé texte + layout 1ʳᵉ page), GPU via overlay, CPU possible (lent).

- [ ] **Step 3: Suite complète** — `cargo test` → PASS (récapitulatif).

- [ ] **Step 4: Commit**

```bash
git add backend/m2m_share.yaml README.md
git commit -m "docs(docia): contrat v0.4 (modèle vision, examples m2m_share à jour)"
```

---

### Task 7: Vérification finale — GPU réel

**Files:** aucun (vérification ; fixes éventuels = commits dédiés `fix(docia): …`).

- [ ] **Step 1: Build + up GPU** — `docker compose -f docker-compose.yml -f docker-compose.gpu.yml build && docker compose -f docker-compose.yml -f docker-compose.gpu.yml up -d` ; conteneur ollama healthy (`ollama ls` montre docia-llm) ; `GET /api/v1/models` (token M2M) → `{active: "docia-llm", ollama_ok: true}`.

- [ ] **Step 2: Analyse réelle** — via console admin ou curl M2M : (1) PDF natif riche → `done`, propositions non vides, log latence < 180 s ; (2) `scan_fallback.pdf` → `done` avec OCR + vision ; (3) `photo.png` → `done` ; (4) `contrat.ps` → `skipped format_non_supporte`.

- [ ] **Step 3: Vision vérifiée côté serveur** — dans le conteneur ollama : `ollama show docia-llm` → **Projector présent** ; une analyse a bien consommé l'image (logs Ollama : prompt avec images).

- [ ] **Step 4: Panne propre** — `docker compose stop ollama` + une analyse → job retry ×3 → `error` propre (pas de crash API) ; `docker compose start ollama`.

- [ ] **Step 5: Pas de commit** (hors fixes). Copier plan + spec dans `doc-ia/docs/superpowers/` (fait en Task 1).
