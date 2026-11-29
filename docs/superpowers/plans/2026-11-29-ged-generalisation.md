# Généralisation GED — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rendre la GED générale : type de document optionnel, type par fichier en multi-dépôt, catalogue élargi (+10 types), aperçu images, retrait des mentions sectorielles de l'intitulé.

**Architecture:** Migration SQL additive (FK nullable + seed), upload multipart étendu d'un champ JSON `type_ids` aligné sur l'ordre des fichiers (rétro-compatible `type_id` unique), jointures passées en LEFT JOIN avec types Rust `Option<String>`, filtre « sans type » liste + recherche Meili, viewer PDF étendu d'une branche image.

**Tech Stack:** Rust (axum + sqlx + PostgreSQL + Meilisearch), React JSX (socle `@poulidor/hub-socle`, HUBCSS), migrations SQL auto-appliquées au boot.

**Spec:** `docs/superpowers/specs/2026-11-29-ged-generalisation-design.md`

## Global Constraints

- Migrations ** additives et idempotentes** (`IF NOT EXISTS` / `ON CONFLICT (code) DO NOTHING`), conventions socle (en-tête `--` décrivant l'intent).
- Erreurs API : shapes « pydantic-like » 422 existants (`detail: [{type, loc, msg, input, ctx}]`) ; 404 via `detail_response`.
- Aucune valeur hex/rgba en dur frontend : tokens `--hub-*` uniquement ; pas d'`alert()` ni d'emoji icône (Lucide + `hub-icon`) ; classes des conventions existantes (`.hub-*`, `.ged-*`).
- Multi-dépôt : **un seul appel** HTTP conservé (atomicité + dédoublonnage SHA-256 intra-lot) ; max 10 fichiers / 50 Mo inchangés.
- `documents.type_id` NULL = document sans type, **visible par tous** (équivalent « both », aucun cloisonnement domaine).
- Rétro-compat : champ `type_id` unique accepté tel quel (tests existants `test_documents_v2.rs` doivent rester verts) ; quand `type_ids` est présent, il a priorité sur `type_id`.
- Frontend sans runner de tests : vérification = `npm run build` + `npm run lint:classes` par tâche frontend, cycle manuel complet en Task 8.
- Les 10 UUID de seed sont figés (Task 1) — ne pas en régénérer.
- Le bump de version + CHANGELOG se fait à la merge via `release-on-main` (hors périmètre de ce plan).

## Review Focus

1. **Doc sans type + utilisateur à domaines restreints** : doit rester visible/téléchargeable (NULL = « both »). Test : `meili_doc_json` unitaire + liste handler (Task 3) ; check manuel domaine (Task 8).
2. **Alignement `type_ids`** : l'ordre = ordre d'ARRIVÉE des parties `files` (les champs texte partent dans une HashMap, l'ordre ne compte que pour les fichiers). Test lot mixte (Task 2).
3. **Ancien client ne envoyant que `type_id`** : comportement inchangé — suite `test_documents_v2.rs` au vert à chaque tâche backend.
4. **PUT sans champ `type_id`** ne doit PAS effacer le type (sémantique `dual_option` : absent = inchangé). Test (Task 3).
5. **`type_ids` incohérent** (JSON invalide, non-tableau, mauvaise longueur, entrée non string) → 422 **avant toute écriture disque/INSERT**. Tests (Task 2).

---

### Task 1: Migration 006 — type nullable + catalogue élargi

**Files:**
- Create: `backend/migrations/006_type_optional.sql`
- Modify: `backend/tests/test_document_types.rs` (ajout d'un test)

**Interfaces:**
- Produces: 10 types seedés, UUIDs figés (consumés par les tests Task 2/3) ; `documents.type_id` nullable.

- [ ] **Step 1: Écrire la migration** `backend/migrations/006_type_optional.sql` :

```sql
-- ged-am : type de document OPTIONNEL (design 2026-11-29-ged-generalisation) —
-- migration ADDITIVE, idempotente (conventions socle).
-- 1) FK nullable : un document peut être déposé sans type.
ALTER TABLE documents ALTER COLUMN type_id DROP NOT NULL;

-- 2) Catalogue élargi (seed idempotent, UUIDs figés).
INSERT INTO document_types (id, code, libelle, applies_to, sort_order)
VALUES
    ('85b08343-8246-4b7a-a371-a4559e5b5e82', 'facture',          'Facture',             'both',    5),
    ('1f35acf6-454d-48b5-83cd-457386936915', 'devis',            'Devis',               'both',    6),
    ('3af2f89d-f65e-4390-9f85-d2158290e03d', 'attestation',      'Attestation',         'both',    7),
    ('20765de9-8f07-4dc3-b91e-90a311edf334', 'bulletin_salaire', 'Bulletin de salaire', 'salarie', 8),
    ('8b0f05e2-e3b1-498e-9184-4a6372408969', 'certificat',       'Certificat',          'both',    9),
    ('328a9ca1-60ed-4e40-afbf-af3c60e43cc4', 'piece_identite',   'Pièce d''identité',   'both',    10),
    ('5828c339-74e1-445c-8c03-1361ca041031', 'rib',              'RIB',                 'both',    11),
    ('7df7fdec-2de2-49fe-8fb3-7590044861e3', 'courrier',         'Courrier',            'both',    12),
    ('c9321a0a-5d0f-448e-b3a7-2b418f854f51', 'assurance',        'Assurance',           'both',    13),
    ('1d3299f8-58f6-4770-b0e7-44e86ce77c6e', 'autre',            'Autre',               'both',    14)
ON CONFLICT (code) DO NOTHING;

-- 3) Domaines/rétentions par défaut (éditables admin ; NULL = jamais purgée).
UPDATE document_types SET domain='both', retention_years=10 WHERE code='facture';
UPDATE document_types SET domain='rh',   retention_years=5  WHERE code='bulletin_salaire';
UPDATE document_types SET domain='both', retention_years=NULL WHERE code IN
    ('devis','attestation','certificat','piece_identite','rib','courrier','assurance','autre');
```

- [ ] **Step 2: Test du seed** — dans `backend/tests/test_document_types.rs`, ajouter (miroir du helper GET existant du fichier) :

```rust
#[tokio::test]
async fn seed_catalogue_elargi() {
    let ctx = /* setup identique aux tests du fichier */;
    let (status, body) = /* GET /api/document-types */;
    assert_eq!(status, 200);
    let codes: Vec<&str> = body.as_array().unwrap()
        .iter().map(|t| t["code"].as_str().unwrap()).collect();
    for code in ["facture", "devis", "attestation", "bulletin_salaire",
                 "certificat", "piece_identite", "rib", "courrier",
                 "assurance", "autre"] {
        assert!(codes.contains(&code), "type manquant : {code}");
    }
}
```

- [ ] **Step 3: Run tests** — `cargo test --test test_document_types`
  Attendu : PASS (la migration 006 est appliquée au boot du ctx de test).

- [ ] **Step 4: Régression** — `cargo test` (suite complète)
  Attendu : PASS (DROP NOT NULL n'affecte pas les INSERT existants, tous typés).

- [ ] **Step 5: Commit**

```bash
git add backend/migrations/006_type_optional.sql backend/tests/test_document_types.rs
git commit -m "feat(ged): migration 006 - type optionnel + catalogue élargi (+10 types)"
```

---

### Task 2: Upload sans type / type par fichier (backend)

**Files:**
- Modify: `backend/src/routes/documents.rs` (handler `upload_documents` l. 594 ; bloc type l. 745-773 ; checks l. 835-856 ; stockage l. 910-971 ; INSERT l. 1018-1051 ; réponse 201 l. 1083-1103)
- Create: `backend/tests/test_type_optional.rs`

**Interfaces:**
- Produces: helper privé `build_per_file_types(fields: &HashMap<String, String>, n_files: usize) -> Result<Vec<Option<String>>, Response>` ; constante `STORAGE_UNTYPED: &str = "non-classe"` (segment de chemin pour doc sans type). Consommés par Task 3 (même fichier).
- Champ multipart **`type_ids`** : chaîne JSON `[string|null, ...]` alignée sur l'ordre d'arrivée des parties `files`. Présent → prioritaire sur `type_id`.

- [ ] **Step 1: Écrire les tests (failing)** — `backend/tests/test_type_optional.rs` : setup `Ctx` miroir de `backend/tests/test_document_types.rs` ; définir les constantes `SEED_*` nécessaires (UUIDs des seeds, migrations 001/006 — ex. `SEED_CONTRAT = "bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb"`, `SEED_FACTURE = "85b08343-8246-4b7a-a371-a4559e5b5e82"`) ; réutiliser `file_part`/`text_part`/`serve`/`multipart_request` de `backend/tests/common/mod.rs`. Tests :

```rust
#[tokio::test]
async fn upload_without_type_201_null() { /* 1 file, aucun champ type → 201 ;
    body[0]["type_id"], ["type_code"], ["type_libelle"] == Value::Null */ }

#[tokio::test]
async fn upload_type_ids_mixed_lot() { /* 2 files + text_part("type_ids",
    r#"[null, "<SEED_CONTRAT>"]"#) → 201 ; body[0].type_id == null,
    body[1]["type_id"] == SEED_CONTRAT, body[1]["type_code"] == "contrat" */ }

#[tokio::test]
async fn upload_type_ids_wrong_length_422() { /* 1 file + type_ids "[]" → 422,
    message contient "autant d'entrées" ; aucun INSERT (GET liste vide) */ }

#[tokio::test]
async fn upload_type_ids_bad_json_422() { /* type_ids "{oops" → 422 "type_ids invalide" */ }

#[tokio::test]
async fn upload_general_without_type_201() { /* aucun champ identité ni type →
    201 (avant : 422 « Type requis ») */ }
```

- [ ] **Step 2: Run** — `cargo test --test test_type_optional`
  Attendu : FAIL/compile-error (helper et comportement absents).

- [ ] **Step 3: Implémenter** dans `documents.rs` :

  - Remplacer le bloc « 4. Type existe » (l. 745-773) par :
    ```rust
    let per_file_types = match build_per_file_types(&fields, files.len()) {
        Ok(types) => types,
        Err(response) => return response,
    };
    ```
  - `build_per_file_types` : `type_ids` présent non vide → `serde_json::from_str::<Vec<Option<String>>>` (échec → 422 « type_ids invalide : tableau JSON attendu » ; entrée non string/null → même 422) ; longueur ≠ `n_files` → 422 « type_ids doit contenir autant d'entrées que de fichiers ({n}) ». Sinon `type_id` non vide → `vec![Some(id); n]`, sinon `vec![None; n]`.
  - Déplacer la validation par type AVANT la boucle : pour chaque id distinct fourni → fetch `(code, libelle, applies_to, domain)` via `WHERE id = ANY($1)` (id absent → 404 « Type introuvable ») ; `check_coherence(applies_to, code, kind)` (422 inchangé) ; puis le check domaine existant (grep `"Domaine non habilité"` l. ~849-856) appliqué à ce type (403 inchangé). Construire `HashMap<String, (String, String, String, String)>` id→(code, libelle, applies_to, domain).
  - Stockage : par fichier, segment type = `map.get(type_id).code` ou `"non-classe"` (`STORAGE_UNTYPED`) passé à `storage::build_stored_path` (l. 950-957).
  - INSERT (l. 1018-1051) : binder `per_file_types[i].clone()` (Option → NULL) au lieu de `&type_id`.
  - Réponse 201 (l. 1083-1103) : `type_code`/`type_libelle` par fichier depuis la map, JSON `null` quand absent (généraliser la construction existante, qui utilise le type unique).
  - Commentaire : « `type_ids` présent → prioritaire sur `type_id` (rétro-compat) ».

- [ ] **Step 4: Run** — `cargo test --test test_type_optional` → PASS ; `cargo test` (suite complète, Review Focus 3) → PASS.

- [ ] **Step 5: Commit**

```bash
git add backend/src/routes/documents.rs backend/tests/test_type_optional.rs
git commit -m "feat(ged): upload sans type + type_ids par fichier (rétro-compat type_id)"
```

---

### Task 3: Lecture, filtres, édition — type nullable partout (backend)

**Files:**
- Modify: `backend/src/routes/documents.rs` (SELECT_DOCUMENT l. 222-229 ; DocumentRow l. 180-214 ; meili_doc_json l. 286-313 ; ListQuery l. 1112 / ListFilters l. 1150-1179 ; build_documents_filters l. 1267-1298 ; keyset domain clause ; search_documents l. 2116+ ; update_document l. 1750-1930)
- Modify: `backend/src/routes/domain.rs:91` (`ensure_document_allowed`)
- Modify: `backend/tests/test_type_optional.rs` (ajout de tests)

**Interfaces:**
- Consumes: `DocumentRow` et la réponse 201 de Task 2 (tests du même fichier).
- Produces: `DocumentRow { type_id, type_code, type_libelle, type_domain }` tous `Option<String>` ; filtre query **`sans_type=true`** (liste + recherche) ; PUT `{"type_id": null}` efface le type.

- [ ] **Step 1: Écrire les tests (failing)** — ajouter à `test_type_optional.rs` :

```rust
#[tokio::test]
async fn list_sans_type_filter() { /* 1 doc typé (contrat) + 1 doc sans type ;
    GET /api/documents?sans_type=true → 1 item, type_id null ;
    GET /api/documents → 2 items */ }

#[tokio::test]
async fn put_type_id_semantics() { /* upload typé contrat ;
    PUT {"type_id": null} → 200, re-GET : type_id null ;
    PUT {"type_id": "<SEED_FACTURE>"} → type_code "facture" ;
    PUT sans champ type_id → type inchangé */ }

#[test]
fn meili_doc_json_null_type() { /* DocumentRow avec type_* None →
    json! result : body["type_code"] == Value::Null ET clé présente
    (attribut filterable Meili doit exister) */ }
```

- [ ] **Step 2: Run** — `cargo test --test test_type_optional` → FAIL.

- [ ] **Step 3: Implémenter** :

  - `SELECT_DOCUMENT` (l. 222-229) : `JOIN document_types t` → `LEFT JOIN document_types t`. Puis `grep -rn "JOIN document_types" backend/src` → convertir toute autre jointure en LEFT JOIN.
  - `DocumentRow` (l. 180-214) : `type_id`, `type_code`, `type_libelle`, `type_domain` → `Option<String>`. Corriger les usages non-Option (grep `row.type_` / `.type_id`) : sérialisation `json!` OK telle quelle (null) ; `update_document` ci-dessous.
  - `meili_doc_json` (l. 286-313) : aucun changement de code (Option → null) — vérifier seulement que les clés restent présentes.
  - Cloisonnement : `ensure_document_allowed` (domain.rs l. 91) — paramètre type `Option<&str>` ; `None` → `Ok(())` (doc sans type = visible par tous). Appels : `ensure_document_allowed(..., row.type_id.as_deref())` (PUT l. 1771-1780 + miroir download — grep les appels).
  - Filtre liste : `ListQuery` (l. 1112) + `ListFilters` (l. 1150-1164) + `from_query` (l. 1169-1179) : ajouter `sans_type: Option<String>` (aucune validation). `build_documents_filters` (l. 1267-1298) : binder
    ```rust
    let sans_type_i = next_binding(next_param);
    // clause ajoutée : AND (${i}::text IS NULL OR (${i}::text = 'true' AND d.type_id IS NULL))
    ```
    avec `FilterValue::Text(filters.sans_type.clone())` (pas de variante Bool : texte suffit).
  - Visibilité domain : dans le WHERE du keyset (`list_documents_keyset`) et du search, la clause de restriction domaine devient `(t.domain = ANY($i) OR d.type_id IS NULL)` (Meili : `(domain IN [...] OR domain IS NULL)` — grep la construction du filter string dans `search_documents` l. 2116+ ; ajouter aussi `sans_type` → `type_code IS NULL`).
  - `update_document` (l. 1878-1901) :
    ```rust
    let new_type_id: Option<String> = match &input.type_id {
        Some(v) => v.clone(),        // Some(None) = efface ; Some(Some(id)) = change
        None => row.type_id.clone(), // absent = inchangé (Review Focus 4)
    };
    ```
    Validation (fetch type + `check_coherence`) uniquement si `Some(Some(id))` ; UPDATE bind `new_type_id` (Option → NULL) ; `ensure_document_allowed(..., row.type_id.as_deref())`.

- [ ] **Step 4: Run** — `cargo test --test test_type_optional` → PASS ; `cargo test` → PASS.

- [ ] **Step 5: Commit**

```bash
git add backend/src/routes/documents.rs backend/src/routes/domain.rs backend/tests/test_type_optional.rs
git commit -m "feat(ged): lecture/filtres/édition avec type nullable (sans_type, PUT null, LEFT JOIN)"
```

---

### Task 4: Upload frontend — type optionnel + override par fichier

**Files:**
- Modify: `frontend/src/components/DocumentUpload.jsx` (états l. 33-84 ; submit l. 133-163 ; changeIdentity l. 122-131 ; removeFile ; liste fichiers l. 235-267 ; select type l. 322-340)

**Interfaces:**
- Consumes: champ API `type_ids` (Task 2) ; `useDocumentUpload` tel quel (les tableaux sont déjà JSON.stringify dans le hook, l. 43-48).
- Produces: payload `{ type_ids: (string|null)[] }` (le champ `type_id` unique disparaît de l'envoi).

- [ ] **Step 1: Global optionnel** — select type (l. 322-340) : label « Type de document (optionnel, appliqué à tous) », première option `<option value="">Aucun type</option>` ; supprimer le bloc validation `if (!typeId)` (l. 140-143).

- [ ] **Step 2: Override par fichier** — état `const [fileTypes, setFileTypes] = useState({})` (clé `` `${file.name}:${file.size}` `` comme la liste). Dans chaque `<li>` (l. 235-267), entre le nom et le bouton retirer, ajouter un select compact :

```jsx
<select
  className="hub-select"
  aria-label={`Type de ${file.name}`}
  value={fileTypes[`${file.name}:${file.size}`] ?? ''}
  onChange={(e) => setFileTypes((prev) => ({ ...prev, [`${file.name}:${file.size}`]: e.target.value }))}
  disabled={uploading}
>
  <option value="">Type global</option>
  {allowedTypes.map((type) => <option key={type.id} value={type.id}>{type.libelle}</option>)}
</select>
```

- [ ] **Step 3: Cohérence des overrides** — `removeFile` : retirer aussi l'entrée de la map (spread, pas de delete mutatif). `changeIdentity` (l. 122-131) : miroir du reset de `typeId` — toute override devenue invalide selon les `allowedTypes` de la nouvelle identité → `''`.

- [ ] **Step 4: Payload** — dans `submit` (l. 133-163), remplacer `type_id: typeId` par :

```jsx
type_ids: files.map((file) => fileTypes[`${file.name}:${file.size}`] || typeId || null),
```

- [ ] **Step 5: Vérifier** — `npm run build` → OK ; `npm run lint:classes` → OK.

- [ ] **Step 6: Commit**

```bash
git add frontend/src/components/DocumentUpload.jsx
git commit -m "feat(ged-ui): dépôt avec type optionnel global + override par fichier (type_ids)"
```

---

### Task 5: Aperçu images dans le viewer

**Files:**
- Modify: `frontend/src/lib/pdf.js` (`isPdfDocument` l. 6-8)
- Modify: `frontend/src/components/PdfViewer.jsx` (fetch l. 341-372 ; rendu section l. 527+ ; zoom déjà générique l. 21-23, 118, 197-201, 518-524, 609-647)
- Modify: `frontend/src/components/DocumentsTable.jsx` (import l. 4 ; gating œil l. 219-225)

**Interfaces:**
- Produces: `isViewableDocument(doc) -> bool` (PDF **ou** image par extension : `.png/.jpg/.jpeg/.webp/.gif`), exportée de `lib/pdf.js` ; `PdfViewer` inchangé côté props (`{doc, query, onClose, onDownload}`).

- [ ] **Step 1: Gate** — `lib/pdf.js` : ajouter

```js
const IMAGE_EXTENSIONS = ['.png', '.jpg', '.jpeg', '.webp', '.gif']
export function isViewableDocument(doc) {
  return isPdfDocument(doc) || IMAGE_EXTENSIONS.some((ext) =>
    typeof doc?.filename === 'string' && doc.filename.toLowerCase().endsWith(ext))
}
```

  `DocumentsTable.jsx` : importer `isViewableDocument`, condition œil l. 219 `onView && isViewableDocument(doc)`, `title="Visualiser"`.

- [ ] **Step 2: Branche image du viewer** — dans `PdfViewer.jsx` :
  - Après le fetch (l. 341+) : si le Content-Type commence par `image/` (le Content-Type tranche, miroir du commentaire l. 361-368) → `const blob = await response.blob()` puis `URL.createObjectURL(blob)` dans un état `imageUrl` ; statut `ready`, rendu d'un `<img src={imageUrl} alt={title}>` (CSS : `max-width: 100%`, zoom appliqué en `transform: scale(zoom/100)` réutilisant `zoom`/`stepZoom`/`resetZoom` existants — aucune animation). Sinon branche PDF existante (l. 369+). Autre Content-Type → erreur existante « Aperçu indisponible pour ce format ».
  - Révoquer l'object URL au unmount / reload / nouvelle image (`URL.revokeObjectURL`, miroir du `controller`/`reloadNonce` existants).
  - Overlay de surlignage (query/snippets) : sauté en branche image (PDF uniquement, comportement existant).
  - Icône en-tête : `Image` (lucide) si image sinon `FileText` ; `aria-label` section : `` `Aperçu : ${title}` ``.

- [ ] **Step 3: Vérifier** — `npm run build` → OK ; `npm run lint:classes` → OK.

- [ ] **Step 4: Commit**

```bash
git add frontend/src/lib/pdf.js frontend/src/components/PdfViewer.jsx frontend/src/components/DocumentsTable.jsx
git commit -m "feat(ged-ui): aperçu images (PNG/JPEG/WebP/GIF) dans le viewer embarqué"
```

---

### Task 6: « Sans type » dans la liste, les filtres et l'édition

**Files:**
- Modify: `frontend/src/components/DocumentsTable.jsx` (badge l. 111-113)
- Modify: `frontend/src/components/BadgeFilter.jsx` (l. 48-60, 142-152)
- Modify: `frontend/src/components/DocumentsView.jsx` (params l. 91-128)
- Modify: `frontend/src/components/DocumentEditDialog.jsx` (label + option + payload l. 243-261, 166-186)

**Interfaces:**
- Consumes: query param `sans_type` (Task 3) ; PUT `type_id: null` (Task 3) ; `doc.type_libelle` nullable (Task 3).
- Produces: `filters.sans_type === true` (BadgeFilter ↔ DocumentsView).

- [ ] **Step 1: Badge** — `DocumentsTable.jsx` l. 112 : `{doc.type_libelle || 'Sans type'}`.

- [ ] **Step 2: Filtre** — `BadgeFilter.jsx` : bouton « Sans type » devant les badges de type :

```jsx
<button
  type="button"
  className="hub-badge hub-search-badge ged-filter-badge"
  aria-pressed={Boolean(filters.sans_type)}
  onClick={() => onFiltersChange({ ...filters, sans_type: filters.sans_type ? undefined : true })}
>
  Sans type
</button>
```

- [ ] **Step 3: Params** — `DocumentsView.jsx` : dans les `params` liste (l. 106-124) ajouter `sans_type: listFilters.sans_type ? 'true' : undefined` ; dans les `params` recherche ajouter `sans_type: listFilters.sans_type ? 'true' : undefined`. (Le reset curseur au changement de filtres existe déjà.)

- [ ] **Step 4: Édition** — `DocumentEditDialog.jsx` : label « Type de document » (sans `*`) ; option `<option value="">Sans type</option>` toujours rendue (sélectionnable — remplacer l'option disabled conditionnelle l. 246-251) ; mémoriser `const initialTypeId = doc.type_id ?? ''` ; payload (l. 166-186) :

```jsx
...(typeId !== initialTypeId ? { type_id: typeId || null } : {}),
```

  (inchangé = omis → Review Focus 4).

- [ ] **Step 5: Vérifier** — `npm run build` → OK ; `npm run lint:classes` → OK.

- [ ] **Step 6: Commit**

```bash
git add frontend/src/components/DocumentsTable.jsx frontend/src/components/BadgeFilter.jsx frontend/src/components/DocumentsView.jsx frontend/src/components/DocumentEditDialog.jsx
git commit -m "feat(ged-ui): sans type - badge, filtre, édition vidable"
```

---

### Task 7: Retrait des mentions sectorielles de l'intitulé

**Files:**
- Modify: `README.md:1,3` · `.env.example:10,11` · `backend/src/lib.rs:4` · `backend/Cargo.toml:9` · `docs/API.md:495` · `frontend/index.html:6`

- [ ] **Step 1: Remplacer** :
  - `README.md` l. 1 : `# GED` ; l. 3 : `GED documents clients et salariés.`
  - `.env.example` l. 10 : `APP_NAME=GED` ; l. 11 : `APP_DESCRIPTION=GED documents clients et salariés`
  - `backend/src/lib.rs` l. 4 : ``//! `ged-am` — GED documents clients et salariés.``
  - `backend/Cargo.toml` l. 9 : `description = "GED documents clients et salariés"`
  - `docs/API.md` l. 495 : `GED documents clients et salariés — backend Rust (axum + sqlx).`
  - `frontend/index.html` l. 6 : `<title>GED</title>`

- [ ] **Step 2: Vérifier** — grep sur l'intitulé sectoriel retiré (`--exclude=CHANGELOG.md`) → 0 occurrence (l'historique CHANGELOG reste) ; `npm run build` → OK ; `cargo build` (doc-comment/lib) → OK.

- [ ] **Step 3: Commit**

```bash
git add README.md .env.example backend/src/lib.rs backend/Cargo.toml docs/API.md frontend/index.html
git commit -m "chore(ged): retrait des mentions sectorielles - GED générique"
```

---

### Task 8: Vérification finale (cycle app)

**Files:** aucun (vérification).

**Interfaces:**
- Consumes: toutes les tâches ; skill app `verify-feature` (cycle Docker/make).

- [ ] **Step 1: Cycle Docker** — invoquer le skill `verify-feature` : rebuild conteneurs, logs de boot propres (migration 006 appliquée), health endpoints.

- [ ] **Step 2: Checklist manuelle** (UI) :
  1. Dépôt d'un doc **sans type** → 201, badge « Sans type » dans la liste.
  2. Multi-dépôt 3 fichiers avec type global + 1 override + 1 sans → types par fichier conformes dans la liste.
  3. Filtre « Sans type » (liste + mode recherche) → seuls les non-typés.
  4. Aperçu œil : PDF (surlignage recherche OK) et PNG (zoom +/- / ajusté, fermeture Échap).
  5. Édition : vider le type d'un doc typé → badge « Sans type » ; rééditer sans toucher le type → inchangé.
  6. Admin : les 10 nouveaux types listés, éditables.
  7. Ancien flux : dépôt avec type global seul (pas d'override) → fonctionne.
- [ ] **Step 3: Suite complète** — `cargo test` → PASS (récapitulatif dans la réponse).

- [ ] **Step 4: Pas de commit** (sauf fix éventuel — commit dédié `fix(ged-ui): ...`).
