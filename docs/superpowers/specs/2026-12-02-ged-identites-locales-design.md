# Design — Identités clients/salariés locales + rattachement IA hybride

**Date** : 2026-12-02 · **Statut** : approuvé (direction validée en session) · **Branche** : `feat/identites-locales-ia`

## 1. Intention et pourquoi

Depuis la v0.4.0 (23/11/2026), les identités clients/salariés de la GED vivent dans
Philia, résolues via le service externe `proxy-metier` (M2M). En environnement de
travail, ce service n'est pas déployé : le rattachement est bloqué à 100 %
(0 document rattaché sur 46, cache `person_cache` vide, proxy éteint au Hub).

Décision utilisateur (02/12/2026) : **la GED ne doit plus dépendre de PhiliaNG**.
Les clients/salariés redeviennent des **entités locales**, créées et gérées
manuellement dans la GED. L'IA (doc-ia, déjà branchée) lit le texte extrait du
document et **propose l'identité** : match exact sur une fiche connue →
rattachement automatique silencieux ; identité inconnue → suggestion de création
confirmée par l'utilisateur en 1 clic.

## 2. Goals / non-goals / anti-goals

**Goals**
- Créer, rechercher, renommer, désactiver des clients/salariés **dans la GED**
- Rattacher un document à une identité locale (upload ou correction a posteriori)
- Rattachement IA hybride : auto si match exact connu, suggestion sinon
- Conserver à l'identique le socle `ext_*` (filtres, recherche Meili, cohérence
  type↔kind, snapshot nom/prénom, arborescence de stockage)
- Supprimer toute dépendance à `proxy-metier` (code, config, table cache)

**Non-goals**
- Pas de fuzzy matching en v1 (Levenshtein etc.) — source de fiches fantômes
- Pas de fusion de fiches (merge) en v1
- Pas d'authentification des clients/salariés (ils restent des données, pas des users)
- Pas de réimport automatique de `metadata.legacy_person` (données historiques :
  aucune fiche exploitable, 0 document rattaché)

**Anti-goals** (ce qui serait un échec même si ça marche)
- Recréer une dépendance réseau fail-closed pour rattacher un document
- Créer automatiquement des fiches depuis l'OCR sans validation humaine
- Casser les 3 tiers de cache nginx ou les conventions du template

## 3. Contraintes

- **RGPD** : le texte extrait n'est jamais persisté hors durée de vie du document
  (le matching tourne dans le worker, texte en mémoire). `ai_suggestions.result`
  ne contient que l'identité détectée (nom/prénom), jamais de contenu dérivé.
- **Template** : Rust/Axum + sqlx (migrations numérotées app 001-08x), React +
  TanStack Query, tokens `--hub-*`, classes conventionnées, Lucide icons.
- **Habilitations** : le fail-closed domaine (rh/médico-social) est inchangé.
- **Migration 017** appliquée au boot (socle 090+ / app 001-08x, table
  `schema_migrations`) — zéro donnée à porter (cache vide, 0 doc rattaché).

## 4. Approches considérées

| Approche | Verdict |
|---|---|
| **A. Table locale `persons` + socle `ext_*` conservé (`ext_source='local'`)** | **Retenue.** Tout le pipeline existant (filtres liste, facettes Meili, CHECK cohérence, snapshot, propagation renommage) reste fonctionnel ; seule la source change. Retour arrière simple. |
| B. Identités en `metadata` JSON | Rejetée : casse filtres/facettes Meili, perd les CHECK, réindexation complète, plus de travail pour un résultat identique. |
| C. Recycler `person_cache` comme référence | Rejetée : mauvaise forme (PK 3 colonnes, `cached_at`, sémantique cache), viole le contrat lecture-seule du cache. Supprimée. |

## 5. Décisions de conception

### 5.1 Modèle de données (migration `017_persons_local.sql`)

```sql
CREATE TABLE IF NOT EXISTS persons (          -- schéma v0.3 restauré
    id VARCHAR(36) PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('client','salarie')),
    nom TEXT NOT NULL,
    prenom TEXT NOT NULL,
    dossier_ref TEXT,
    notes TEXT,
    actif BOOL NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_persons_name ON persons (nom, prenom);
CREATE INDEX IF NOT EXISTS idx_persons_kind ON persons (kind) WHERE actif;

-- socle ext_* inchangé ; nouvelles écritures : ext_source = 'local'
ALTER TABLE documents ALTER COLUMN ext_source SET DEFAULT 'local';

-- ai_suggestions : accueillir le kind 'identity'
ALTER TABLE ai_suggestions DROP CONSTRAINT ai_suggestions_kind_check;
ALTER TABLE ai_suggestions ADD CONSTRAINT ai_suggestions_kind_check
  CHECK (kind IN ('classify','meta','identity'));

-- ai_events : accueillir le rattachement auto (sinon l'INSERT best-effort
-- perd l'événement en silence — builder check 02/12). V1 minimal :
-- identity_auto seul ; les actions manuelles restent visibles sur le document.
ALTER TABLE ai_events DROP CONSTRAINT ai_events_event_check;
ALTER TABLE ai_events ADD CONSTRAINT ai_events_event_check
  CHECK (event IN ('suggested','accepted','corrected','cleared','identity_auto'));

DROP TABLE IF EXISTS person_cache;
```

Aucune unicité nom/prénom (homonymes possibles, comme en v0.1-0.3) — la
désambiguïsation passe par `dossier_ref` affiché dans les résultats de recherche.

### 5.2 API (backend)

`backend/src/routes/persons.rs` réécrit (le routeur reste fusionné dans
`ged_router`, rôle MANAGER inchangé sur l'écriture) :

| Endpoint | Rôle | Description |
|---|---|---|
| `GET /api/persons/lookup?q=&kind=&limit=` | MANAGER | Recherche locale `persons` (ILIKE nom/prénom/dossier_ref, min 2 car., limit 1..50 défaut 15). **Réponse : forme actuelle conservée à l'identique** `{degraded: false, results: [...]}` avec les clés camelCase épinglées (`kind`, `extId`, `nom`, `prenom`, `ville`, `dateNaissance`, `telephone`, `agencyId` — à `null` pour la table locale) **plus `dossierRef`** — compat front stricte (builder check : la clé réelle est `results`, pas `persons`). |
| `POST /api/persons` | MANAGER | Création `{kind, nom, prenom, dossier_ref?, notes?}` → renvoie la fiche créée (le front enchaîne le rattachement) |
| `PUT /api/persons/{id}` | MANAGER | Modification. **Renommage → propagation** : UPDATE `documents.ext_nom/ext_prenom` des docs rattachés + job `sync` Meili par doc touché (reprend le schéma de propagation de l'ancien `person_cache::upsert_many`) |
| `DELETE /api/persons/{id}` | MANAGER | Désactivation recommandée ; suppression dure refusée (409) si des documents y sont rattachés (`SELECT count` sur `idx_documents_ext`) |
| `GET /api/documents/{id}/suggestions` | USER | Suggestions IA du document (lecture = consultation) : `[{kind, result, created_at}]` depuis `ai_suggestions`. La carte UI identité s'en sert (builder check : aucune route ne lisait la table). |
| `DELETE /api/documents/{id}/suggestions/{kind}` | MANAGER | « Ignorer » une suggestion (DELETE la ligne `ai_suggestions`) |

En complément : un rattachement réussi (`PUT /api/documents/{id}` avec
`ext_kind`/`ext_id`) **supprime la suggestion `identity`** du document.

Suppressions : `backend/src/proxy_metier.rs`, entrée `proxy-metier` de
`backend/depends.yaml`, appels dans `routes/documents.rs` (`resolve_identity_or_422`
devient une résolution **locale** : lecture `persons` par id ; inconnu → 422
« Identité inconnue », plus jamais de 503 réseau), `person_cache.rs`, modules
de tests dédiés (`test_proxy_metier.rs`, `test_person_cache.rs` — remplacés par
`test_persons_local.rs`).

### 5.3 Rattachement IA hybride (worker)

Nouveau job `identity` (module `backend/src/identity.rs`), enfilé par
`process_extract` **et par l'endpoint de ré-analyse manuelle existant**
(`POST /api/documents/{id}/analyze` — c'est lui qui couvre le corpus existant de
46 documents, sans backfill magique au boot). Texte en mémoire, jamais persisté.

**Knob** : `GED_IDENTITY_MATCH` (`.env.example` documenté), **défaut « 1 »**
(actif). Indépendant de `GED_AI_ENABLED` (défaut 0, qui ne porte que
classify/meta) — sinon la feature serait morte par défaut, précisément dans les
environnements sans services externes que cette release veut réparer (builder
check). La partie appelant doc-ia reste best-effort : sans doc-ia, seule la
détection locale s'applique, jamais d'erreur bloquante.

Flux, dans l'ordre :

1. **Déjà tranché ?** Si `ext_id` est posé → job sauté (jamais d'écrasement d'un
   choix humain, manuel ou auto antérieur).
2. **Scan local exact** : le texte est scanné pour chaque paire `(prenom, nom)`
   des `persons` actives — match exact normalisé (casse/accents ignorés,
   word-boundary, ordre « prénom nom » **et** « nom prénom »), filtrées par
   `document_types.applies_to` (type `salarie` → candidates `salarie` ;
   `both`/NULL → les deux kinds).
   - **Exactement 1 personne distincte** → auto-rattachement : UPDATE
     `documents.ext_*` avec `ext_source='local'` + job `sync` Meili + événement
     `ai_events` `identity_auto` + log worker.
   - **Plusieurs personnes distinctes (homonymes)** → suggestion
     `{matches: [{id, kind, nom, prenom, dossierRef}]}` (l'humain choisit).
3. **Aucun match local → candidat doc-ia** (la demande initiale : « l'IA essaie
   de le trouver, sinon on crée ») : appel doc-ia best-effort avec un profil
   d'extraction « identité » (champs `nom`, `prenom` texte libre — même mécanique
   que `extract_meta`). Si un candidat plausible est renvoyé → suggestion
   `{candidate: {nom, prenom}}` ; l'UI proposera **Créer « {prenom} {nom} »**
   (formulaire prérempli, confirmation humaine obligatoire — décision hybride).
   doc-ia injoignable ou réponse vide → pas de suggestion, document inchangé.
4. **Rien détecté du tout** → aucune suggestion (pas de fabrication).
5. La suggestion (`kind='identity'`) écrase la précédente du document
   (idempotence, même contrat que classify/meta).

Le job reste best-effort : échec → log + `ai_events`, jamais bloquant.

### 5.4 Frontend

- **`PersonSearchField.jsx`** : l'endpoint ne change pas ; suppression du badge
  « Cache local / dégradé » et du message proxy — la recherche est locale et
  toujours disponible. Nouvelle ligne terminale « Créer « {q} » (client/salarié) »
  quand aucun résultat : ouvre un mini-formulaire inline (kind, nom, prénom,
  dossier_ref) → `POST /api/persons` → sélection automatique de la fiche créée.
- **`DocumentUpload.jsx`** : rien de structural ; l'identité reste optionnelle à
  l'upload (l'IA rattachera après dépôt).
- **Suggestions d'identité (nouvelle carte, alimentée par
  `GET /api/documents/{id}/suggestions`)** — trois cas réels :
  - `{matches}` (homonymes) : « Plusieurs personnes correspondent » → choisir la
    bonne → rattachement ;
  - `{candidate}` (identité détectée par doc-ia, inconnue localement) :
    « Identité détectée : {prenom} {nom} » → **Créer** (formulaire prérempli →
    `POST /api/persons` → `PUT /api/documents/{id}`) ;
  - **Ignorer** → `DELETE …/suggestions/identity`.
  Placement : panneau méta / détail document, dans le sillage du badge IA live
  existant (builder check : détail laissé au builder, cf. §6).
- **Onglet Admin → nouvelle vue « Personnes »** : liste paginée (recherche lookup,
  badges kind), édition inline nom/prénom/dossier_ref/notes, toggle actif,
  suppression dure (409 si documents rattachés — message clair). Conventions
  `data-table*` du template, `useApiQuery`/`useApiMutation`, queryKeys hiérarchiques
  (`['persons', q, kind]`, invalidation croisée documents).
- Icônes Lucide (`hub-icon`), zéro emoji, tokens `--hub-*` exclusivement.

### 5.5 Sortie de proxy-metier

- `depends.yaml` : entrée `proxy-metier` supprimée (restent `file-transfert`, `doc-ia`).
- Conteneurs/docker-compose : rien (la GED ne montait pas de dépendance compose).
- `docs/API.md` : section lookup réécrite (recherche locale), contrat upload
  mis à jour (ext_source='local', plus de 503 proxy).
- CHANGELOG : entrée mineure/breaking UX à la release (`release-on-main`).

### 5.6 Tests (Rust, suites dédiées)

- `test_persons_local.rs` : CRUD + propagation renommage → snapshots documents +
  suppression 409 si rattachée + lookup (min 2 car., limit, kind filter).
- `test_identity_job.rs` : match exact normalisé (casse/accents, ordre des termes),
  auto-rattachement unique (+ event `identity_auto` + sync Meili), homonymes →
  suggestion matches, candidat doc-ia → suggestion candidate (et rien si doc-ia
  KO), jamais d'écrasement d'une identité posée, respect `applies_to`, skip si
  `ext_id` déjà posé, knob `GED_IDENTITY_MATCH` à 0 → job no-op.
- `test_documents_attach.rs` (existant adapté) : résolution locale, plus de 503,
  cohérence type↔kind inchangée, rattachement PUT → suggestion identity purgée.
- `test_persons_suggestions_api.rs` : GET/DELETE suggestions (rôles USER/MANAGER).
- Frontend : cycle `verify-feature` (build + boot + smoke UI).

## 6. Laissé au builder

- Signature exacte du scanner de paires (structure `Candidate`, perf : une passe
  regex Aho-Corasick-like ou simple `contains` par personne — le volume vise
  quelques milliers de fiches max, un scan par personne suffit en v1).
- Placement exact de la carte suggestion dans la vue liste vs détail (suivre le
  pattern `ai-live-badge` / ticker du 01/12) et le wording exact des messages UI.
- Profil doc-ia exact de l'extraction candidate (description des champs, garde-fous
  de réponse : nom/prénom non vides, longueur bornée, refus d'un candidat qui est
  en fait un match local raté faute d'accents — re-scanner avant suggestion).
- Ordre des jobs (`extract` → `identity` → `meta`/`classify`) : `identity` peut
  tourner en parallèle de `meta` ; ne pas créer de collision d'UPDATE sur
  `documents` (le worker est mono-job par document à la fois — vérifier).
- Point d'entrée ré-analyse : brancher `identity` sur l'endpoint d'analyse
  existant ; si une action de masse existe déjà sur la liste, la proposer aussi
  (sinon ré-analyse par document — corpus actuel : 46 documents).
