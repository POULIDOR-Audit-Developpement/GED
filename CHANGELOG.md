## [0.4.0] - 23 novembre 2026

### ⚡ Documents rattachés aux identités proxy-metier — suppression des fiches

- **Rattachement externe** : `documents.ext_source/ext_kind/ext_id` + snapshot
  `ext_nom/ext_prenom` (CHECK `documents_ext_complete`, index partiel) ; upload typé
  avec résolution serveur (proxy-metier → cache local → 422), snapshot jamais accepté
  du client ; 409 SHA-256 et cloisonnement rh/medicosocial inchangés.
- **`GET /api/persons/lookup`** (MANAGER) : recherche d'identité M2M via proxy-metier
  (`depends.yaml`), repli sur le cache local flaggé `degraded:true` (dépôt hors-ligne
  sur identité déjà connue, `cachedAt` affiché).
- **Cache d'identités `person_cache`** : upsert automatique à chaque lookup réussi,
  propagation nom/prénom vers les documents + re-file `sync` Meili ; jamais édité
  manuellement, pas de CRUD.
- **SUPPRESSION DES FICHES (breaking UX)** : table `persons`, CRUD `/api/persons`,
  `documents_for_person` supprimés ; migration 004 avec filet `metadata.legacy_person`
  (les documents autrefois liés redeviennent généraux, nom conservé et cherchable).
- **Meili** : filterable `ext_kind`/`ext_id` (remplacent `person_id`/`kind`) —
  **reindex admin recommandé après déploiement** (`POST /api/admin/search/reindex`).
- **RGPD** : chaîne inchangée (rétention, sweep 24 h, purge_log avant suppression,
  soft delete) ; note : l'événement « clôture de fiche » n'existe plus — la rétention
  des documents sans dates reste ancrée à `created_at`.
- **M2M** : proxy-metier ajouté à `backend/depends.yaml` ; client `proxy_metier.rs`
  (timeout 30 s, échecs → 503 fail-closed).
- Tests : 129 passed / 0 SKIP (17 suites, DB réelle) ; front build OK.

---

# Changelog - GED Aide à Domicile

Historique des modifications de l'application.

Format basé sur [Keep a Changelog](https://keepachangelog.com/fr/1.0.0/),
et ce projet adhère au [Semantic Versioning](https://semver.org/lang/fr/).

---

## [0.3.0] - 22 novembre 2026

### ⚡ Triage complet des mineurs GED v2 (35+ items)

- **Recherche** : attribut indexé renommé `person_kind` → `kind` (conformité
  spec §7 — la query param API reste `person_kind`) ; `attributesToRetrieve`
  sur `/search` (le `text_content` jusqu'à 2 Mo/doc ne transite plus dans les
  hits) ; filtres `domain=` et `person_kind=` acceptés sur `GET /api/documents`
  ET dans le repli dégradé (intersection réelle avec les habilitations).
- **Worker** : backfill d'extraction au boot rendu atomique
  (`INSERT...SELECT...NOT EXISTS`) ; purge des jobs `done` > 7 jours dans le
  sweep ; pin du DELETE Meili lors des purges.
- **Documents** : dédoublonnage intra-batch (lot avec fichiers identiques →
  409 avant toute écriture) ; `reindex` unitaire transactionnel ; rebuild
  admin en pagination keyset ; message 422 parent unifié
  (« Document parent indisponible » — fermeture de l'oracle d'existence) ;
  message PathEscape exact ; limite metadata en caractères (pas bytes) ;
  `root_id` de `/versions` masqué si le root est hors domaine ; 404 propre
  sur remontée de chaîne introuvable ; `warn!` sur échecs DB de
  `text_content`.
- **Types de documents** : `domain` et `retention_years` acceptés au POST
  (miroir PUT, POST minimal inchangé) ; exposition lecture complète.
- **Hygiène** : clause types parenthésée, rustdoc `ged_router` restaurée,
  ft_shares list filtrée `deleted_at` (cohérente avec refresh 404).
- **Frontend** : placeholder « — » sur type de hit non résolu (payload PUT
  n'écrase plus le type) ; formulaire habilitations séquentiel (erreur par
  domaine, vidage après succès).
- **Backfill script** : compteur de lignes mal formées, warning sur UPDATE
  sans effet, exit code 1 si avertissements (documenté `--help` + README).
- **Tests** : 118 verts (16 binaires, +9 pins).

## [0.2.0] - 22 novembre 2026

### ⚡ GED v2 — conformité checklist (cloisonnement RH/médico, OCR, Meilisearch, versioning, RGPD)

Fond v1 (branche feat/ged-v1) : fiches clients/salariés, types paramétrables,
upload streamé anti-OOM, stockage externe confiné, échéances, partages
FileTransfert (M2M). V2 ci-dessous.

- **Cloisonnement RH / médico-social fail-closed** : table `user_domains`
  (admin CRUD `/api/admin/domains`), filtre domaine systématique dans toutes
  les requêtes documents/deadlines/ft_shares/recherche
  (`(t.domain='both' OR t.domain=ANY(...))`), 403 uniforme hors domaine,
  bypass admin/tokens service (M2M, backup) ; appliqué aussi côté Meilisearch
  et au repli dégradé.
- **Stockage** : nommage UUID pur partitionné `{kind}/{person}/{type}/{YYYY}/{MM}/{uuid}.{ext}`
  (compat `stored_path` existants — anciens fichiers lisibles sans migration,
  script optionnel `scripts/backfill_paths.py` dry-run par défaut, refus des
  collisions) ; dédoublonnage SHA-256 (409 avec `existing_document_id`,
  batch entier refusé avant toute écriture) ; `metadata` JSONB + index GIN
  `jsonb_path_ops` + filtre `meta=@>`.
- **Documents** : statuts étendus (`brouillon`, `en_attente_signature`,
  `actif`, `archive`) ; prolongation `retention_until` (strict-future) ;
  route détail `GET /api/documents/{id}` (aperçu `text_content` 10k) ;
  `POST /api/documents/{id}/reindex` (manager).
- **Versioning** : `parent_document_id` (validations existant/non-supprimé +
  garde domaine parent + anti-cycle cap 100) ;
  `GET /api/documents/{id}/versions` (chaîne ASC, filtrée domaine).
- **RGPD** : `retention_until` = COALESCE(date_fin, date_debut, created_at)
  + `retention_years` du type (hooks upload/PUT/changement type/clôture
  fiche) ; sweep quotidien du worker : préavis J-30, purge (INSERT
  `purge_log` AVANT suppression fichier+ligne, retrait index), journal
  consultable `GET /api/admin/purge-log`.
- **Pipeline asynchrone** : worker tokio in-process (`GED_WORKER_ENABLED`),
  file jobs PostgreSQL (`FOR UPDATE SKIP LOCKED`, retry 3 avec backoff,
  reprise orphelins au boot, isolation panic par itération), extraction
  `pdftotext` + OCR `pdftoppm`/`tesseract-ocr-fra` embarqués (heuristique
  scan < 20 caractères, timeout 30 s, troncature UTF-8), backfill
  d'extraction des documents hérités au boot.
- **Meilisearch** : service compose pin `v1.13.3` (aucun port public,
  `MEILI_MASTER_KEY` requise, panne non bloquante) ; index dérivé de PG
  (source de vérité) ; `GET /api/documents/search` — facettes
  type_code/domain/status, filtres d'habilitation injectés serveur
  (`domain IN [...] OR both`), repli SQL `degraded:true` ;
  `POST /api/admin/search/reindex` (wipe + push actifs).
- **Frontend** : recherche plein texte à facettes avec compteurs + badge
  dégradé, colonne indexation (réessayer manager), badge rétention + chip
  « bientôt purgeables » (J-30 client), arbre de versions, upload
  avenant/version, éditeur metadata, prolongation, AdminView (habilitations,
  réindexation, journal de purge).
- **Docs** : `docs/API.md` section GED v2 complète (shapes, erreurs
  409/403/422/degraded), README (MEILI_MASTER_KEY, OCR embarqué, backfill).
- **Tests** : 109 verts sur 16 binaires (PG réel + wiremock JWKS/Meili/FT ;
  suites v1 maintenues) ; E2E in-container upload→OCR→recherche contenu.

## [0.1.0] - 20 novembre 2026

### ⚡ Création

- App fine générée par INITIALISE v2 — backend Rust (hub-client embarqué,
  parité socle 2.38.0, cf. HUBsocle/docs/REFERENCE-APP-FINE.md).
- CRUD `/api/items` sur table `app_items` (id uuid4, `name`, owner,
  created_at) : 4 endpoints owner-cloisonnés (POST / GET liste / GET {id} /
  DELETE), `require_role("user")` partout, sans PUT ; liste = tableau nu
  ordonné created_at DESC.
- Garde métier `ITEMS_MAX_NAME_LENGTH` via Config (-> 422 « Nom trop
  long : n caractères (maximum m) »).
- Tests backend : miroir canari dans HUBsocle/rust/app-skeleton + suite
  de contrat backend-agnostique (HUBsocle/tests/contract) — non embarqués
  dans l'app générée.
