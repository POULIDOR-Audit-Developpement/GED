# Dépôt en masse — doublons ignorés, 1000 fichiers — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Un dépôt ne bloque plus sur les doublons de contenu (SHA-256 global → fichier ignoré et rapporté), et monte à 1000 fichiers par dépôt via découpage automatique en sous-lots côté front (≤ 100 fichiers / ≤ 500 Mo, séquentiel, progression).

**Architecture:** Marquage single-pass en tête d'`upload_documents` (conservés d'abord : intra-lot → `duplicate_in_batch`, base → `duplicate_existing`), AVANT les validations de type qui ne portent plus que sur les conservés ; réponse 201 en enveloppe `{items, skipped}` ; front découpe en sous-lots séquentiels avec progression et avertissement listant chaque doublon avec bouton « Visualiser » (ouvre l'existant dans le viewer).

**Tech Stack:** Rust (axum + sqlx), React JSX (HUBCSS), wiremock/DB réelle.

**Spec:** `docs/superpowers/specs/2026-11-29-ged-upload-bulk-design.md`

## Global Constraints

- Atomicité **par sous-lot** conservée : un sous-lot = tout créé ou rien (422/500 refusent le sous-lot, les précédents restent).
- Validations de type (404/422/403) et de taille/nombre s'appliquent aux fichiers **conservés uniquement** (ruling builder Q1 : un ignoré ne sera jamais déposé — inutile de bloquer pour lui) ; fail-closed inchangé pour les conservés.
- Périmètre du doublon : **GLOBAL**, vivants uniquement (`deleted_at IS NULL` — un contenu purgé RGPD se redépose).
- Réponse 201 : `{"items": [...], "skipped": [{filename, sha256, reason, existing_document_id, existing_titre}]}` — `reason` ∈ `duplicate_existing` (id+titre renseignés) / `duplicate_in_batch` (nulls). Ancien 409 dédoublonnage SUPPRIMÉ (aucun client externe — vérifié : seul `useDocumentUpload` consomme).
- Écritures best-effort interdites pour les ignorés : pas de rename, pas d'INSERT, temporaires supprimés.
- Front : HUBCSS intégral, Lucide + `hub-icon`, pas d'emoji, découpage **séquentiel strict** (un seul sous-lot en vol), `npm run build` + `npm run lint:classes` verts.
- Défaut `GED_MAX_FILES_PER_UPLOAD` : 10 → **1000** (settings.rs, .env.example, docker-compose api+worker) ; cap 50 Mo/fichier et nginx 1G inchangés.
- Bump + CHANGELOG à la merge via `release-on-main` (hors périmètre).

## Review Focus

1. **Lot 100 % doublon** → 201 `items: []` + `skipped` complet (pas d'erreur, pas de demi-création) → test `all_duplicates_skipped_201` (Task 1).
2. **Alignement `type_ids` après retrait** : le type du fichier conservé n'est pas décalé par les ignorés → test `type_ids_aligned_after_skip` (Task 1).
3. **Validations limitées aux conservés** : un doublon avec une entrée `type_ids` invalide est ignoré SANS 422 → test `skipped_file_invalid_type_no_422` (Task 1).
4. **Soft-deleted n'ignore pas** : contenu dont la copie est purgée RGPD → redéposé normalement → test `soft_deleted_does_not_skip` (Task 1).
5. **Échec d'un sous-lot en front** → stop propre + message + sous-lots précédents intacts → test composant/miroir dans `DocumentUpload` (Task 3, si runner front absent : logique de découpage extraite dans un module pur testé par node ? Non — front sans runner : vérification `npm run build` + revue manuelle Task 4 ; la logique de slicing est pure et relue).
6. **422 à la limite** : `GED_MAX_FILES_PER_UPLOAD=10` explicite → 422 au 11e fichier (comportement existant inchangé pour un env épinglé) → test existant conservé + assert défaut 1000 (Task 2).

---

### Task 1: Backend — marquage skip, enveloppe 201, type_ids reconstruit

**Files:**
- Modify: `backend/src/routes/documents.rs` (`upload_documents` : après le streaming/hash l.589, marquage single-pass ; retrait des ignorés avant étape 4 ; suppression des temporaires ignorés ; réponse 201 enveloppe ; suppression des 409 6ter/6quater)
- Modify: `backend/tests/test_documents.rs` (`sha256_409_mixed_typed_and_general` l.674-713 réécrit en sémantique skip)
- Modify: `backend/tests/test_documents_v2.rs` (tests 409 dédoublonnage éventuels — grep `Document identique` / `fichiers identiques`)
- Modify: `docs/API.md` (nouvelle shape 201 + section dépôt)

**Interfaces:**
- Produces (consommé par Task 3) : 201 `{"items": [DocumentItem…], "skipped": [{filename, sha256, reason, existing_document_id|null, existing_titre|null}]}` ; `reason` ∈ `duplicate_existing` / `duplicate_in_batch`.

- [ ] **Step 1: Réécrire les tests dédoublonnage (failing)** — `test_documents.rs` : remplacer `sha256_409_mixed_typed_and_general` par :

```rust
#[tokio::test]
async fn sha256_duplicate_skipped_not_blocking() {
    // 1 doc typé existant (contrat) ; dépôt général des MÊMES octets +
    // un fichier nouveau → 201 ; items.len()==1 (le nouveau) ;
    // skipped.len()==1 {filename, reason:"duplicate_existing",
    // existing_document_id==id du typé, existing_titre} ; l'existant intact.
}

#[tokio::test]
async fn intra_batch_duplicate_first_kept() {
    // deux fichiers identiques dans le lot + un troisième différent → 201 ;
    // items.len()==2 ; skipped.len()==1 reason:"duplicate_in_batch",
    // existing_document_id null.
}

#[tokio::test]
async fn all_duplicates_skipped_201() {
    // lot = uniquement un contenu déjà en base → 201, items:[] ,
    // skipped.len()==1 (Review Focus 1) ; aucun fichier orphelin sur disque
    // (le répertoire des temporaires est vide après le dépôt).
}

#[tokio::test]
async fn type_ids_aligned_after_skip() {
    // lot [nouveau A, doublon B, nouveau C] avec type_ids [facture, contrat, facture]
    // → A et C créés avec type facture, B ignoré ; A.type_code=="facture"
    // (pas de décalage — Review Focus 2).
}

#[tokio::test]
async fn skipped_file_invalid_type_no_422() {
    // lot [doublon, nouveau] avec type_ids ["uuid-inexistant", facture]
    // → 201 (le doublon est ignoré AVANT validation, le nouveau est créé
    // avec facture — Review Focus 3).
}

#[tokio::test]
async fn soft_deleted_does_not_skip() {
    // doc soft-deleté (deleted_at=NOW()) puis redépôt des mêmes octets
    // → 201, créé normalement, skipped vide (Review Focus 4).
}
```

- [ ] **Step 2: Run** → FAIL (les anciens 409 disparaissent mais la sémantique skip n'existe pas : les tests attendent 201 reçoivent 409).

- [ ] **Step 3: Implémenter** dans `upload_documents` :

  - Juste après la fin du streaming (sha256 connu, l.589-600) : passe de marquage —

    ```rust
    // Doublons ignorés (design 2026-11-29-ged-upload-bulk) : marquage
    // AVANT les validations de type — un ignoré ne sera jamais déposé.
    let mut conserved_hashes: HashSet<&str> = HashSet::new();
    let mut existing_by_hash: HashMap<&str, (String, String)> = /* requête sha256 ANY + JOIN titre, vivants */;
    let mut skipped: Vec<Value> = Vec::new();
    let mut conserved_idx: Vec<usize> = Vec::new();
    for (idx, file) in files.iter().enumerate() {
        if !conserved_hashes.insert(file.sha256.as_str()) {
            skipped.push(json!({"filename": file.filename, "sha256": file.sha256,
                "reason": "duplicate_in_batch", "existing_document_id": Value::Null,
                "existing_titre": Value::Null}));
            continue;
        }
        if let Some((id, titre)) = existing_by_hash.get(file.sha256.as_str()) {
            skipped.push(json!({"filename": file.filename, "sha256": file.sha256,
                "reason": "duplicate_existing", "existing_document_id": id,
                "existing_titre": titre}));
            continue;
        }
        conserved_idx.push(idx);
    }
    ```

    (`existing_by_hash` : `SELECT d.id, d.titre FROM documents d WHERE d.sha256 = ANY($1) AND d.deleted_at IS NULL` — en cas de doublons vivants multiples, le premier id fait foi.)
  - `files`/`type_ids` bruts remplacés par les conservés : reconstruire
    `conserved_files: Vec<_>` + `conserved_type_ids: Vec<Option<String>>`
    (indices `conserved_idx`) AVANT l'étape 4 ; toutes les étapes suivantes
    (validations type, cohérence, domaine, rename, INSERT, réponse) portent
    sur les conservés — le flux interne reste l'existant ;
  - Temporaires des ignorés : supprimés (le streaming écrit des
    temporaires — retirer du rename et `remove_file` en cas d'échec de
    suppression → `warn!` non bloquant) ;
  - Les 409 6ter/6quater disparaissent ;
  - Réponse 201 : `Json(json!({"items": items, "skipped": skipped}))` au
    lieu du tableau nu ;
  - `docs/API.md` : shape 201 + sémantique skip (globale, vivants,
    intra-lot premier-gardé).
  - NOTE clef : `build_per_file_types` consomme le `type_ids` brut aligné
    fichiers — lui passer les conservés (même indice de départ, retrait
    appliqué en amont).

- [ ] **Step 4: Run** — `cargo test --manifest-path backend/Cargo.toml --test test_documents` → PASS ; `cargo test` (suite complète, les tests v2 attestant l'ancien 409 ont été adaptés) → PASS.

- [ ] **Step 5: Commit** — `feat(ged): doublons ignorés au dépôt (SHA-256 global) + réponse 201 {items, skipped}`

---

### Task 2: Limite 1000 fichiers (défaut)

**Files:**
- Modify: `backend/src/settings.rs` (`ged_max_files_per_upload` défaut l.105-109 : `10` → `1000`)
- Modify: `.env.example` (l.94 : `GED_MAX_FILES_PER_UPLOAD=1000`)
- Modify: `docker-compose.yml` (api l.146 + worker l.259 : défaut `:-1000`)
- Modify: `backend/tests/test_documents.rs` ou `test_documents_v2.rs` (assert défaut)

**Interfaces:**
- Produces: `GedSettings.ged_max_files_per_upload` défaut **1000** ; env explicite toujours respectée (Review Focus 6).

- [ ] **Step 1: Test (failing)** — assert `GedSettings::defaults().ged_max_files_per_upload == 1000` (dans un test settings existant ou nouveau) + conserver un test 422 avec env épinglée à 10 (existant : `upload_too_many_files_422` — vérifier qu'il épingle la valeur via from_map, pas via le défaut).

- [ ] **Step 2: Run** → FAIL (défaut = 10).

- [ ] **Step 3: Implémenter** — les 3 défauts (settings.rs / .env.example / compose ×2).

- [ ] **Step 4: Run** → PASS ; suite complète → PASS.

- [ ] **Step 5: Commit** — `feat(ged): limite de dépôt 1000 fichiers par défaut (dépôt en masse)`

---

### Task 3: Frontend — découpage sous-lots, progression, avertissement doublons + Visualiser

**Files:**
- Modify: `frontend/src/components/DocumentUpload.jsx` (`MAX_FILES` l.43 → 1000 ; `submit` l.133+ : découpage + boucle séquentielle + progression + warning ; zone de dépôt l.253 : texte)
- Modify: `frontend/src/hooks/useDocumentUpload.js` (si le retour ne expose pas déjà le body JSON : l'exposer)
- Modify: `frontend/src/components/DocumentsView.jsx` (passer la callback `onViewDocument` au dialogue de dépôt)
- Modify: `frontend/src/components/DocumentsView.jsx` ou `DocumentUpload.jsx` (props)

**Interfaces:**
- Consumes: enveloppe 201 (Task 1) ; viewer embarqué existant (DocumentsView → PdfViewer).
- Produces: dépôt jusqu'à 1000 fichiers avec progression par lot ; avertissement `hub-alert-warning` listant les ignorés + bouton « Visualiser » (ouvre l'existant dans le viewer, ferme le dialogue).

- [ ] **Step 1: Slicing** — helper `buildBatches(files)` : groupes ≤ 100 fichiers ET ≤ 500 Mo cumulés (les deux bornes ; un fichier > 500 Mo seul part en lot solitary — le cap 50 Mo/fichier backend le refusera à part, 422 isolé).

- [ ] **Step 2: Submit séquentiel** — boucle `for (const batch of batches) { await upload({files: batch.files, fields: {...fields, type_ids: batch.type_ids}}) ; …}` — `upload()` appelé une fois par sous-lot ; progression globale = lots terminés + progression XHR du lot courant ; **un seul sous-lot en vol** (anti-saturation) ; échec → `setLocalError` + stop (les précédents restent).

- [ ] **Step 3: Avertissement doublons** — accumulation `skippedAll` ; à la fin, `hub-alert-warning` listant chaque ignoré : filename + reason (« déjà dans la GED : « existing_titre » » / « doublon d'un fichier de ce dépôt ») + bouton **« Visualiser »** (Lucide `Eye` + `hub-icon`) si `existing_document_id` : ferme le dialogue de dépôt et ouvre l'existant dans le viewer — la callback `onViewDocument(documentId)` est passée par `DocumentsView` (elle fetch `GET /api/documents/{id}` puis déclenche le viewer existant — miroir de l'action œil de `DocumentsTable`) ;_succès_ global affiché (« N documents déposés »).

- [ ] **Step 4: Vérifier** — `npm run build` → OK ; `npm run lint:classes` → OK.

- [ ] **Step 5: Commit** — `feat(ged-ui): dépôt en masse - sous-lots séquentiels, progression, doublons listés et visualisables`

---

### Task 4: Vérification finale

**Files:** aucun (vérification ; fixes dédiés `fix(ged): …`).

- [ ] **Step 1: Cycle Docker** — `verify-feature` : rebuild, boot propre (aucune migration), health.
- [ ] **Step 2: Suite complète** — `cargo test` → PASS (récapitulatif).
- [ ] **Step 3: Dépôt de masse réel** — sur la stack : dépôt ~50 fichiers via l'UI (session admin) → progression par lots, documents créés, file worker qui se vide ; doublon volontaire → ignoré + avertissement + Visualiser fonctionne.
- [ ] **Step 4: Pas de commit** (hors fix).
