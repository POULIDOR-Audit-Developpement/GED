# Spec — Vague 2 « Montée en charge » : pool OCR + pagination keyset

- **Date** : 23 novembre 2026
- **App** : ged-am (Rust/axum + PostgreSQL 15 + Meilisearch, worker embarqué)
- **Version cible** : 0.6.0 (minor — breaking pagination documenté, convention
  locale 0.4.0)
- **Statut** : design validé en chat (sections 1 et 2 approuvées), spec à relire
- **Branche** : `feat/vague2-scale` · **Ordre** : pool OCR (chantier 4) puis
  keyset (chantier 5)

## 1. Objectif et critères de succès

| Objectif | Critère de succès |
|---|---|
| Ingestion/OCR scalable en N workers | `docker compose up -d --scale worker=2` : zéro collision de claim, zéro purge concurrente, jobs orphelins repris sans reset global |
| Listes fluides à 50k+ docs | `GET /api/documents` en keyset : pas de COUNT, pas d'OFFSET, temps de page constant (index `(created_at DESC, id DESC)`) |
| Stabilité | 138 tests cargo verts avant, suite étendue verte après ; verify-feature Docker avec api SANS worker + worker dédié |

Contraintes transverses : perf/stabilité d'abord ; **pas de divergence socle**
(hub-client vendu dans le repo — tout nouveau knob se lit côté app) ;
breaking API assumé et documenté (front dans le même release).

## 2. Chantier 4 — Pool OCR (service worker dédié)

### 2.1 Migration `005_worker_scale.sql`

```sql
ALTER TABLE jobs ADD COLUMN IF NOT EXISTS claimed_by TEXT;
ALTER TABLE jobs ADD COLUMN IF NOT EXISTS lease_until TIMESTAMPTZ;
CREATE INDEX IF NOT EXISTS idx_documents_keyset
  ON documents (created_at DESC, id DESC) WHERE deleted_at IS NULL;
```

- `claimed_by` : id d'instance (`GED_WORKER_INSTANCE_ID`, défaut hostname du
  container). Jamais purgé (diagnostic), ignoré par le reste du code.
- `lease_until` : horodatage de fin de bail posé à chaque claim.
- **Pas d'index dédié sur `lease_until`** : le scan `state='running' AND
  lease_until < NOW()` ne porte que sur quelques dizaines de lignes
  (N instances × batch_size) — `idx_jobs_state` suffit.
- L'index keyset documents sert le chantier 5 (et supprime le sort complet
  actuel de la liste).
- **Course au boot simultané** (api + worker, ou N workers) : les statements
  sont tous idempotents (`IF NOT EXISTS`) — une course est bénigne ; le lock
  applicatif du runner de migrations relève du socle, hors périmètre.

### 2.2 Lease de jobs (worker.rs)

- `claim_jobs(pool, limit)` devient `claim_jobs(pool, instance_id, lease_secs,
  limit)` :
  - `SET state='running', updated_at=NOW(), claimed_by=$1,
    lease_until = NOW() + make_interval(secs => $2)` ;
  - WHERE élargi : `state='pending' AND (backoff attempts*10 s inchangé)`
    **OU** `state='running' AND lease_until < NOW()` ;
  - `FOR UPDATE SKIP LOCKED`, `ORDER BY created_at LIMIT $3`, re-tri
    `created_at` côté Rust : **inchangés**.
- **Suppression du reset orphelin global au boot** (`UPDATE jobs SET
  state='pending' WHERE state='running'`) : remplacé par la reprise par lease
  expiré. Un job d'une instance crashée est repris automatiquement par n'
  importe quelle instance dès l'expiration du bail.
- **Dépassement de lease = double traitement possible** : l'extraction est
  idempotente (ré-écrit le même `text_content`), le sync re-push la même
  ligne Meili. Risque accepté, documenté en code et dans README.
  `GED_WORKER_LEASE_SECONDS` (défaut 900, borné 60..=3600 via
  `parse_usize_env`) calibre le bail ; pas de heartbeat (complexité non
  justifiée, traitement le plus long observé ≈ 25 min pour un PDF de 50 pages
  — les jobs longs passent avec lease 3600 ou sont simplement repris une fois).

### 2.3 Sweep RGPD sous advisory lock

- `run_sweep` : `SELECT pg_try_advisory_lock(hashtext('ged-am:sweep'))` :
  - lock obtenu → sweep complet (rétention + purge_log + jobs done > 7 j)
    puis `pg_advisory_unlock` **en déférant** (guard Rust, libération
    garantie même en erreur) ;
  - lock non obtenu → `info!("sweep déjà en cours sur une autre instance")`
    + skip (re-tenté au prochain cycle 24 h).
- Le lock est SESSION-scoped : pris et libéré sur le pool de l'instance qui
  sweep. Un crash d'instance libère le lock (connexion fermée).

### 2.4 Mode `GED_WORKER_ONLY` + service compose

- **`backend/src/main.rs`** : si `GED_WORKER_ONLY=1` (lu app-side, miroir des
  autres knobs app) → `run_lifespan` conservé (register Hub inoffensif,
  migrations, outbox), spawn worker, puis `tokio::signal` (attente SIGTERM
  gracieuse) — **pas d'axum::serve, pas de routeur, pas de port**.
- **docker-compose.yml** :
  - service `worker` : même image/build que `api`, `GED_WORKER_ONLY=1`,
    `GED_WORKER_ENABLED=1`, tous les knobs `GED_*`/`MEILI_*`/`POSTGRES_*`
    identiques à l'api, `memory: 2G`, `restart: unless-stopped`, **pas de
    healthcheck** (pas de port ; le restart docker suffit), pas de `ports`,
    `depends_on: postgres service_healthy + meilisearch service_started` ;
  - service `api` : `GED_WORKER_ENABLED=0` (l'ingestion quitte le container
    api, qui reste à 512M) ;
  - scaling : `docker compose up -d --scale worker=2` (v2 : `--scale`
    disponible sans `deploy.replicas`).
- **`.env.example` + README** : `GED_WORKER_ONLY`, `GED_WORKER_LEASE_SECONDS`,
  `GED_WORKER_INSTANCE_ID`, la recette de scaling, et la note « dépassement de
  lease = double traitement idempotent ».
- Backfill boot et `ensure_settings` Meili : déjà idempotents (INSERT…SELECT
  NOT EXISTS ; PATCH settings) → sûrs en N instances, inchangés.

### 2.5 Tests (chantier 4)

| Test | Pin |
|---|---|
| `claim_sets_owner_and_lease` | le claim pose `claimed_by` + `lease_until` dans le futur |
| `expired_lease_reclaimable` | job `running` à lease backdaté → re-claimable par une « autre instance » (instance_id distinct) |
| `valid_lease_protects` | job `running` à lease valide → NON re-claimable même avec un autre instance_id |
| `boot_does_not_reset_foreign_running` | un job `running` d'une autre instance reste `running` après boot (plus de reset global) — via la fonction de boot extraite |
| `sweep_skipped_when_lock_held` | l'advisory lock pris manuellement en SQL → `sweep_retention` purge 0 et n'écrit pas purge_log |
| `sweep_runs_when_free` | sans lock concurrent → purge normale (régression) |

Vérification Docker (verify-feature) : api logue « worker GED désactivé »,
worker logue « worker GED démarré + batch/concurrence/poll », upload de test
→ extraction par le service worker (logs), `--scale worker=2` sans erreur.

## 3. Chantier 5 — Pagination keyset pure sur `GET /api/documents`

### 3.1 Contrat API (breaking assumé)

- **Query** : `cursor` (opaque) + `page_size` (défaut 20, cap 100 inchangé).
  Le param `page` **disparaît** de `ListQuery` : un ancien client qui
  l'envoie le voit ignoré (pas de 422 — breaking doux, documenté).
- **Réponse** : `{"items": [...], "next_cursor": "…|null", "has_more": bool}`.
  Plus de `total` — le COUNT coûteux disparaît **avec son bug** (count avalé →
  `total=0` silencieux, documents.rs).
- **Cursor opaque** : base64url de `"{created_at_epoch_micros}|{id}"` —
  epoch en **microsecondes** (i64) : aucune perte de précision à la
  re-sérialisation (RFC3339 string risquerait d'inclure deux fois la ligne
  frontière). Invalide/illisible → 422 `{"detail": "Curseur invalide"}`.
- Le curseur est falsifiable mais inoffensif : lecture seule, habilitations
  appliquées server-side à chaque page (fail-closed inchangé).

### 3.2 SQL et fenêtrage

- `WHERE (d.created_at, d.id) < ($cursor_ts, $cursor_id)
  ORDER BY d.created_at DESC, d.id DESC LIMIT page_size + 1` :
  `has_more` = n+1 lignes ; `next_cursor` construit sur la **page_size-ième**
  ligne (jamais la n+1-ième) ; page suivante = comparaison de tuple stricte →
  ni trou ni recouvrement même à `created_at` identique (tiebreaker `id`).
- Premier page : pas de cursor → pas de clause tuple, tri identique (les plus
  récents d'abord, comportement visible inchangé).
- **Filtres inchangés et combinables au cursor** : `ext_id`, `type_id`,
  `status`, `q` (ILIKE), `meta` (`@>`), `domain`, `ext_kind`, clause
  habilitations parenthésée, fail-closed sans habilitation (page vide sans
  requête).
- **`/api/documents/search` reste inchangé** : pagination Meili native
  (`page`/`hitsPerPage`, shape `{items, total, page, page_size, facets,
  degraded}`) ; le **repli SQL dégradé garde l'OFFSET interne** et sa shape
  exacte (mode exceptionnel, borné par l'usage recherche ; ne pas doubler le
  contrat du mode recherche). Le SQL des **filtres** reste partagé entre
  liste keyset et repli : le refactor extrait la construction du WHERE (une
  fonction `build_documents_filters`), seuls les fenêtrages diffèrent.
- L'index `idx_documents_keyset` (005) supprime aussi le sort complet actuel
  (il n'existe aujourd'hui AUCUN index sur `created_at`).

### 3.3 Frontend

- `DocumentsView` (mode liste) : state de navigation = `cursor` courant +
  stack des cursors précédents ; « Suivant » → `cursor = next_cursor` (push
  du courant), « Précédent » → pop ; queryKey TanStack
  `['documents', filtres, cursor]` ; changement de filtre → reset du stack
  (retour page 1).
- `Pagination.jsx` (page/total) **conservé pour le mode recherche** ;
  nouveau composant léger `KeysetPagination` (Précédent/Suivant, disabled
  selon le stack / `has_more`, texte « fin de liste » quand `has_more=false`)
  pour le mode liste. Les deux composants suivent les conventions hub-*.
- Le badge « N résultats » disparaît en mode liste (choix keyset pur
  validé) ; il reste en mode recherche (`total` Meili).

### 3.4 Hors périmètre (documenté)

- `GET /api/admin/purge-log` : OFFSET conservé (usage admin rare, cap 100).
- `deadlines`, `ft-shares`, `document-types` : non paginés par design
  (fenêtres bornées).
- `/search` Meili : pagination native inchangée.

### 3.5 Tests (chantier 5)

| Test | Pin |
|---|---|
| `keyset_pages_no_gap_no_overlap` | 25 docs, page_size 10 : page1 (10) → cursor → page2 (10) → cursor → page3 (5), union = les 25, intersections vides |
| `keyset_has_more_false_at_end` | dernière page : `has_more=false`, `next_cursor=null` |
| `keyset_stable_tiebreaker` | 3 docs même `created_at` (insertbackdaté identique) → ordre `id DESC` stable, aucun doublon entre pages |
| `keyset_with_filters` | filtre `type_id` + cursor combinés (fenêtre filtrée, même mécanique) |
| `keyset_invalid_cursor_422` | cursor "garbage" → 422 « Curseur invalide » |
| `keyset_page_size_cap` | page_size 500 → cap 100 (comportement existant) |
| `keyset_concurrent_insert_no_duplicate` | insertion d'un doc récent ENTRE page1 et page2 → page2 identique (pas de décalage) |
| `search_fallback_shape_unchanged` | repli /search : `{items, total, page, page_size, facets:{}, degraded:true}` inchangé (test existant mis à jour si besoin) |

## 4. Plan de release

- Branche `feat/vague2-scale`, commits atomiques : (1) migration 005 +
  lease/advisory + mode worker-only, (2) compose worker + docs, (3) keyset
  backend + tests, (4) front keyset, (5) release.
- Release **0.6.0** (minor, convention locale) — CHANGELOG technique :
  breaking pagination listé explicitement, recette de scaling, note lease.
- verify-feature Docker final : api SANS worker + worker dédié, `--scale
  worker=2`, health/deps vert, upload → extraction par le worker, liste en
  keyset (curl cursor → page suivante).
- Bench `bench_ingestion_throughput` rejoué en baseline comparée (gain
  attendu principalement côté traitement parallèle, pas de régression).

## 5. Risques et décisions assumées

| Risque | Décision |
|---|---|
| Job > lease → double traitement | Idempotent par construction ; lease configurable 60..=3600 s ; pas de heartbeat (YAGNI) |
| Perte du « N documents » en liste | Choix keyset pur validé ; le total reste en mode recherche (Meili) |
| Ancien client envoyant `page=` | Param ignoré (breaking doux) + CHANGELOG |
| N instances bootent ensemble | Migrations séquentielles du socle ; backfill idempotent ; settings Meili idempotents |
| Sweep en instance multiple | Advisory lock session-scoped, skip si occupé |
