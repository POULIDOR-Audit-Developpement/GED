# Métadonnées par défaut par type de document — Plan d'implémentation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Préremplir `document_types.meta_schema` des 14 types seedés avec une base de 4-6 champs, sans jamais écraser une config admin, et ajouter un bouton « Réinitialiser les champs par défaut » (endpoint admin + UI TypeForm).

**Architecture:** Migration SQL idempotente `016` (pattern maison 001/002/006, dollar-quoting `$json$` pour les apostrophes françaises) + constante Rust `DEFAULT_META_SCHEMAS` (source de vérité runtime pour le reset) + test unitaire anti-dérive entre les deux + endpoint `POST /api/document-types/{id}/reset-meta` (sous-router ADMIN) + bouton dans `TypeForm` avec `ConfirmDialog`.

**Tech Stack:** Rust/Axum + sqlx/PostgreSQL (backend), React + TanStack Query via `@poulidor/hub-socle` (frontend).

**Spec:** `docs/superpowers/specs/2026-12-01-meta-schema-defaults-design.md`

## Global Constraints

- Aucune nouvelle dépendance (`serde_json` déjà présent ; aucun crate regex).
- Migration idempotente, appliquée au boot par `hub_client::database::apply_migrations` ; garde `WHERE code = '<code>' AND meta_schema IS NULL` — ne JAMAIS toucher un schéma non-NULL.
- Énoncé SQL exact (les 14 instantiations de Task 1 utilisent ce template, JSON canonique de la section ci-dessous) :
  `UPDATE document_types SET meta_schema = $json$<JSON>$json$::jsonb WHERE code = '<code>' AND meta_schema IS NULL;`
- Endpoint reset sous le sous-router `write` (require_role(ADMIN)) de `document_types_router` ; messages 401/403 gérés par le socle (jamais réécrits ici).
- Frontend : classes `hub-*` existantes uniquement (`hub-button`, `hub-button-secondary`, `hub-button--sm`…), icônes Lucide, copy français, pas d'`alert()`/emoji.
- Décision anti-réamorçage (affinement builder du spec, anti-objectif « écraser l'intent admin ») : TypeForm envoie `[]` (et plus `null`) quand l'admin vide tous les champs — ainsi `IS NULL` reste faux après un clear délibéré et la migration ne réamorce pas au reboot. Vérifier que `ai.rs` (`extract_meta`) traite `[]` comme « aucun champ » au même titre que NULL, ajuster sinon.
- Git : 1 commit atomique par tâche ; pas de push `main` (gate `release-on-main` au merge, étape 4 de `agent-isolation-git`).

## Valeurs canoniques (source de vérité JSON)

JSON compact, ordre des clés `key`/`label`/`kind` — exactement ces chaînes dans la constante ET la migration (le test anti-dérive de Task 1 impose l'égalité byte à byte) :

```
contrat          → [{"key":"type_contrat","label":"Type de contrat","kind":"text"},{"key":"date_embauche","label":"Date d'embauche","kind":"date"},{"key":"poste","label":"Poste","kind":"text"},{"key":"service","label":"Service","kind":"text"},{"key":"duree_mois","label":"Durée en mois","kind":"number"},{"key":"coefficient","label":"Coefficient","kind":"number"}]
avenant          → [{"key":"numero_avenant","label":"N° d'avenant","kind":"number"},{"key":"date_effet","label":"Date d'effet","kind":"date"},{"key":"motif","label":"Motif","kind":"text"},{"key":"nature_modification","label":"Nature de la modification","kind":"text"},{"key":"nouveau_poste","label":"Nouveau poste","kind":"text"}]
justificatif     → [{"key":"type_justificatif","label":"Type de justificatif","kind":"text"},{"key":"organisme_emetteur","label":"Organisme émetteur","kind":"text"},{"key":"date_emission","label":"Date d'émission","kind":"date"},{"key":"periode_concernee","label":"Période concernée","kind":"text"},{"key":"reference","label":"Référence","kind":"text"}]
diplome          → [{"key":"intitule","label":"Intitulé","kind":"text"},{"key":"niveau","label":"Niveau","kind":"text"},{"key":"organisme","label":"Organisme","kind":"text"},{"key":"annee_obtention","label":"Année d'obtention","kind":"number"},{"key":"mention","label":"Mention","kind":"text"}]
facture          → [{"key":"numero_facture","label":"N° de facture","kind":"text"},{"key":"fournisseur","label":"Fournisseur","kind":"text"},{"key":"date_facture","label":"Date","kind":"date"},{"key":"montant_ht","label":"Montant HT","kind":"number"},{"key":"montant_ttc","label":"Montant TTC","kind":"number"},{"key":"date_echeance","label":"Date d'échéance","kind":"date"}]
devis            → [{"key":"numero_devis","label":"N° de devis","kind":"text"},{"key":"fournisseur","label":"Fournisseur","kind":"text"},{"key":"date_devis","label":"Date","kind":"date"},{"key":"montant_ht","label":"Montant HT","kind":"number"},{"key":"date_acceptation","label":"Date d'acceptation","kind":"date"}]
attestation      → [{"key":"type_attestation","label":"Type d'attestation","kind":"text"},{"key":"organisme_emetteur","label":"Organisme émetteur","kind":"text"},{"key":"date_emission","label":"Date d'émission","kind":"date"},{"key":"periode_concernee","label":"Période concernée","kind":"text"}]
bulletin_salaire → [{"key":"periode","label":"Période","kind":"text"},{"key":"mois","label":"Mois","kind":"number"},{"key":"annee","label":"Année","kind":"number"},{"key":"salaire_brut","label":"Salaire brut","kind":"number"},{"key":"net_a_payer","label":"Net à payer","kind":"number"}]
certificat       → [{"key":"type_certificat","label":"Type de certificat","kind":"text"},{"key":"emetteur","label":"Émetteur","kind":"text"},{"key":"date_emission","label":"Date d'émission","kind":"date"},{"key":"date_expiration","label":"Date d'expiration","kind":"date"}]
piece_identite   → [{"key":"type_piece","label":"Type de pièce","kind":"text"},{"key":"numero_piece","label":"N° de la pièce","kind":"text"},{"key":"date_delivrance","label":"Date de délivrance","kind":"date"},{"key":"date_expiration","label":"Date d'expiration","kind":"date"},{"key":"autorite","label":"Autorité","kind":"text"}]
rib              → [{"key":"titulaire","label":"Titulaire","kind":"text"},{"key":"banque","label":"Banque","kind":"text"},{"key":"iban","label":"IBAN","kind":"text"},{"key":"bic","label":"BIC","kind":"text"}]
courrier         → [{"key":"nature","label":"Nature","kind":"text"},{"key":"interlocuteur","label":"Interlocuteur","kind":"text"},{"key":"date_courrier","label":"Date","kind":"date"},{"key":"reference","label":"Référence","kind":"text"},{"key":"reponse_avant_le","label":"Réponse attendue avant le","kind":"date"}]
assurance        → [{"key":"assureur","label":"Assureur","kind":"text"},{"key":"numero_police","label":"N° de police","kind":"text"},{"key":"type_garantie","label":"Type de garantie","kind":"text"},{"key":"date_debut","label":"Date de début","kind":"date"},{"key":"date_echeance","label":"Date d'échéance","kind":"date"}]
autre            → [{"key":"description","label":"Description","kind":"text"},{"key":"categorie","label":"Catégorie","kind":"text"},{"key":"date_document","label":"Date du document","kind":"date"},{"key":"auteur","label":"Auteur","kind":"text"}]
```

## Review Focus

1. **Type personnalisé (code sans base)** → bouton caché (`has_default_meta: false`) et reset → 404 « Aucune base par défaut pour ce type ». Test : Task 3 (front, rendu conditionnel) + Task 4 (curl).
2. **Type désactivé (`actif=false`)** → reset répond 404 « Type introuvable » (miroir PUT/DELETE). Test : Task 4 (curl).
3. **Config admin préservée au reboot** : schéma personnalisé (valeur non-NULL) jamais réécrit par la 016 ; schéma vidé délibérément (`[]`) jamais réamorcé. Test : Task 1 (garde dans l'énoncé) + Task 4 (scénario boot).
4. **Labels français à apostrophes dans JSON SQL** → dollar-quoting `$json$`, pas d'échappement `''`. Test : Task 1 (test anti-dérive + validité schéma).
5. **IA avec schéma vide `[]`** → le job `meta` doit sauter le document comme avec NULL. Test : lecture/ajustement de `extract_meta` (Task 3).

---

### Task 1: Base par défaut — module Rust + migration 016 + tests anti-dérive

**Files:**
- Create: `backend/src/meta_defaults.rs`
- Create: `backend/migrations/016_default_meta_schemas.sql`
- Modify: `backend/src/lib.rs` (ajout `pub mod meta_defaults;` entre `meili` et `person_cache`)

**Interfaces:**
- Produces: `pub const DEFAULT_META_SCHEMAS: &[(&str, &str)]` (14 paires `(code, json_canonique)`) et `pub fn default_for_code(code: &str) -> Option<serde_json::Value>` — consommés par Task 2 (endpoint + `type_json`).

- [ ] **Step 1: Écrire le test d'abord** — dans `meta_defaults.rs`, module `#[cfg(test)] mod tests` :

```rust
#[test]
fn defaults_are_valid_schemas() {
    for (code, json) in DEFAULT_META_SCHEMAS {
        let schema: Vec<serde_json::Value> =
            serde_json::from_str(json).unwrap_or_else(|e| panic!("{code}: {e}"));
        assert!(!schema.is_empty(), "{code}: la base ne doit pas être vide");
        let mut seen = std::collections::HashSet::new();
        for field in &schema {
            let key = field.get("key").and_then(|v| v.as_str()).expect("{code}: key");
            assert!(!key.is_empty() && key.chars().count() <= 64, "{code}: clé {key}");
            assert!(seen.insert(key), "{code}: clé dupliquée {key}");
            assert!(!field.get("label").and_then(|v| v.as_str()).unwrap_or("").is_empty(), "{code}: label");
            assert!(
                matches!(field.get("kind").and_then(|v| v.as_str()), Some("text" | "number" | "date")),
                "{code}: kind invalide"
            );
        }
    }
}

#[test]
fn migration_matches_defaults() {
    let sql = include_str!("../migrations/016_default_meta_schemas.sql");
    for (code, json) in DEFAULT_META_SCHEMAS {
        let expected = format!(
            "UPDATE document_types SET meta_schema = $json${json}$json$::jsonb WHERE code = '{code}' AND meta_schema IS NULL;"
        );
        assert!(sql.contains(&expected), "{code}: énoncé absent ou divergent");
    }
}

#[test]
fn default_for_code_lookup() {
    assert!(default_for_code("contrat").is_some());
    assert!(default_for_code("type-personnalise").is_none());
}
```

- [ ] **Step 2: Exécuter et vérifier le rouge** — Run: `make test-docker` (ou `cargo test` local si toolchain). Expected: FAIL — `meta_defaults` n'existe pas / erreur de compilation (module vide).

- [ ] **Step 3: Implémenter** — `meta_defaults.rs` : la constante (14 paires, JSON canoniques de « Valeurs canoniques », strings brutes `r#"..."#`) et :

```rust
pub fn default_for_code(code: &str) -> Option<serde_json::Value> {
    DEFAULT_META_SCHEMAS
        .iter()
        .find(|(c, _)| *c == code)
        .and_then(|(_, json)| serde_json::from_str(json).ok())
}
```

puis `016_default_meta_schemas.sql` : en-tête de commentaire (design + garde IS NULL) et les 14 énoncés du template « Global Constraints » avec les JSON canoniques. Enregistrer `pub mod meta_defaults;` dans `lib.rs`.

- [ ] **Step 4: Exécuter et vérifier le vert** — Run: `make test-docker`. Expected: PASS (3 tests).

- [ ] **Step 5: Commit**

```bash
git add backend/src/meta_defaults.rs backend/src/lib.rs backend/migrations/016_default_meta_schemas.sql
git commit -m "feat: base de métadonnées par défaut par type (migration 016 + module + tests anti-dérive)"
```

---

### Task 2: Endpoint admin `POST /api/document-types/{id}/reset-meta` + `has_default_meta`

**Files:**
- Modify: `backend/src/routes/document_types.rs` (routeur lignes 48-63 ; `type_json` lignes 93-105 ; nouveaux handlers en fin de fichier)

**Interfaces:**
- Consumes: `crate::meta_defaults::{DEFAULT_META_SCHEMAS, default_for_code}` (Task 1).
- Produces: route `POST /api/document-types/{id}/reset-meta` → `200 {type_json}` ; `404 {"detail": "Type introuvable"}` (id absent/inactif) ou `404 {"detail": "Aucune base par défaut pour ce type"}` (code sans base). `type_json` enrichi de `"has_default_meta": bool`.

- [ ] **Step 1: Ajouter la route** dans le sous-router `write` de `document_types_router` :

```rust
.route(
    "/api/document-types/{id}/reset-meta",
    post(reset_meta_schema),
)
```

- [ ] **Step 2: Exposer `has_default_meta`** dans `type_json` : `"has_default_meta": crate::meta_defaults::default_for_code(&t.code).is_some(),`

- [ ] **Step 3: Implémenter le handler** (miroir `delete_document_type` : lookup par id actif → 404 « Type introuvable » ; `default_for_code(&code)` → 404 « Aucune base par défaut pour ce type » si `None` ; sinon `UPDATE document_types SET meta_schema = $2 WHERE id = $1 AND actif = true RETURNING {TYPE_COLUMNS}` → `Json(type_json(&t))` ; erreur SQL → `db_error("Réinitialisation métadonnées", err)`).

```rust
async fn reset_meta_schema(
    State(state): State<Arc<AppState>>,
    Path(type_id): Path<String>,
    _guard: RoleGuard,
) -> Response
```

- [ ] **Step 4: Compiler et tests verts** — Run: `make test-docker`. Expected: PASS (tests Task 1 inchangés).

- [ ] **Step 5: Commit**

```bash
git add backend/src/routes/document_types.rs
git commit -m "feat: endpoint admin reset-meta + has_default_meta exposé"
```

---

### Task 3: Frontend — bouton « Réinitialiser les champs par défaut » dans TypeForm

**Files:**
- Modify: `frontend/src/components/AdminView.jsx` (TypeForm lignes 67-270 ; `submit` ligne 102-127)

**Interfaces:**
- Consumes: `POST /api/document-types/{id}/reset-meta` et `has_default_meta` (Task 2) ; `ConfirmDialog` (`./ConfirmDialog.jsx`, props : `open`, `title`, `confirmLabel`, `danger`, `pending`, `onClose`, `onConfirm`, children) ; `toSchemaRows` (module, déjà présent).

- [ ] **Step 1: Mutation reset** dans TypeForm, après `updateType` :

```jsx
const resetMeta = useApiMutation({
  endpoint: ({ id }) => `/api/document-types/${id}/reset-meta`,
  method: 'POST',
  invalidateKeys: invalidate,
  mutationOptions: {
    onSuccess: (updated) => {
      setMetaRows(toSchemaRows(updated?.meta_schema))
      setConfirmReset(false)
    },
  },
})
const [confirmReset, setConfirmReset] = useState(false)
```

- [ ] **Step 2: Bouton** dans la section « Champs suggérés », sous « Ajouter un champ », rendu seulement en édition et si le code a une base (`type?.has_default_meta`) — classes `hub-button hub-button-secondary hub-button--sm`, libellé « Réinitialiser les champs par défaut », `disabled={pending || resetMeta.isPending}`, `onClick={() => setConfirmReset(true)}`.

- [ ] **Step 3: Confirmation** — `ConfirmDialog` en fin de JSX de TypeForm (avant fermeture du backdrop) :

```jsx
<ConfirmDialog
  open={confirmReset}
  title={`Restaurer les champs par défaut de « ${type?.libelle ?? ''} » ?`}
  confirmLabel="Restaurer"
  danger
  pending={resetMeta.isPending}
  onClose={() => setConfirmReset(false)}
  onConfirm={() => resetMeta.mutate({ id: type.id })}
>
  <p>
    Les champs actuels du type seront remplacés par la base par défaut. Les métadonnées
    déjà saisies sur les documents ne sont pas modifiées.
  </p>
</ConfirmDialog>
```

- [ ] **Step 4: Clear délibéré → `[]`** — dans `submit`, remplacer `meta_schema: schema.length > 0 ? schema : null` par `meta_schema: schema.length > 0 ? schema : []` (commentaire mis à jour : `[]` garde la colonne non-NULL pour que la migration 016 ne réamorce pas au reboot). Puis vérifier `backend/src/ai.rs` `extract_meta` : `[]` doit être traité comme « aucun champ » (saut du job) au même titre que NULL — si le code ne branche que sur `is_null()`, ajuster (ex. traiter `as_array().is_empty()`), avec test unitaire dans `ai.rs` si un cas existe déjà.

- [ ] **Step 5: Build + lint** — Run: `cd frontend && npm run build && npm run lint:classes`. Expected: build OK, 0 classe fantôme.

- [ ] **Step 6: Commit**

```bash
git add frontend/src/components/AdminView.jsx backend/src/ai.rs
git commit -m "feat: bouton réinitialisation des champs par défaut dans TypeForm (+ clear → [])"
```

---

### Task 4: Vérification complète (cycle `verify-feature`)

**Files:** aucun (vérification) — charger le skill `verify-feature` avant d'exécuter.

- [ ] **Step 1: Rebuild + boot** — Run: `make build && make up` puis `make health`. Expected: health OK.
- [ ] **Step 2: Logs de boot** — Run: `make logs-api`. Expected: migration `016_default_meta_schemas.sql` appliquée, aucune erreur runtime.
- [ ] **Step 3: Amorçage** — Requête SQL (`docker compose exec db psql -U ... -c "SELECT code, jsonb_array_length(meta_schema) FROM document_types ORDER BY code"`) : les 14 codes seedés ont 4-6 champs ; les types personnalisés NULL restent NULL.
- [ ] **Step 4: Préservation** — Avant reboot : PUT d'un schéma custom sur `rib` (admin) → reboot api (`make restart-api`) → `rib` garde le custom (jamais écrasé) ; PUT `[]` sur `contrat` → reboot → reste `[]` (jamais réamorcé).
- [ ] **Step 5: Endpoint** — `POST /reset-meta` sur `rib` → 200, schéma = base canonique ; sur un type personnalisé → 404 « Aucune base par défaut pour ce type » ; sur un id inconnu → 404 « Type introuvable » ; sans token admin → 401/403 socle.
- [ ] **Step 6: UI** — Onglet Administration → Types : ouvrir « Facture » → bouton visible, confirmation, champs restaurés dans l'éditeur ; type personnalisé → bouton absent.
- [ ] **Step 7: Clôture** — `make test-docker` vert, rapport de vérification dans la reply. Le merge (étape 4 `agent-isolation-git` + `release-on-main`) ne se fait qu'à la demande.
