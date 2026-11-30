# GED

GED documents clients et salariés.

App fine générée par **INITIALISE v2** — socle POULIDOR `2.38.0`, backend **Rust** (axum + sqlx + hub-client embarqué).

- API : `http://localhost:46903` (port alloué, cf. `make sync-env`)
- Front : `http://localhost:46956` (React + @poulidor/hub-socle + HUBCSS)

## Fonctionnalités (v1 « documents »)

- **Documents** clients / salariés avec type paramétrable (Contrat, Avenant, Justificatif, Diplôme), dates début/fin, statut actif/archivé
- **Upload multipart** multi-fichiers (limites : `GED_MAX_FILE_SIZE_BYTES` 50 Mo/fichier, `GED_MAX_FILES_PER_UPLOAD` 10, SHA-256 vérifiée)
- **Recherche par badges** (type, statut, domaine, identité client/salarié) + vue globale paginée
- **Échéances** de contrats (J-30, regroupement en retard / semaine / mois)
- **Partage externe** via FileTransfert (dispatch M2M, traçabilité `ft_shares`)

## Fonctionnalités (v2 — recherche, cloisonnement, cycle de vie)

- **Cloisonnement RH / médico-social** : chaque type de document porte un domaine
  (`rh` | `medicosocial` | `both`), les habilitations par utilisateur sont gérées en
  base (`user_domains`, routes `/api/admin/domains` réservées admin). Le
  cloisonnement est **fail-closed** (aucune habilitation = ne voit rien) et appliqué
  à **toutes** les routes documents / échéances / partages / recherche — listes 200
  vides (jamais 500), documents hors domaine → 403.
- **Recherche plein-texte à facettes** : conteneur **Meilisearch** sur le réseau
  interne du compose (**aucun port public**), index `documents` avec facettes
  `type_code` / `domain` / `status` / `ext_kind` / `ext_id` et contenu extrait. `MEILI_MASTER_KEY` est
  **requise** au démarrage du compose — la générer une fois :

  ```bash
  openssl rand -hex 32   # → MEILI_MASTER_KEY dans .env
  ```

  PostgreSQL reste la source de vérité du texte (`text_content`), la clé ne sort
  jamais côté front. **Meili est optionnel à l'exécution** : en cas de panne/timeout,
  `/api/documents/search` répond en **repli SQL dégradé** (`"degraded": true`,
  facettes vides) — l'app démarre et cherche même sans index.
- **Worker d'ingestion** (service compose `worker` **dédié** depuis la vague 2 —
  l'api ne worker plus, `GED_WORKER_ENABLED=0`, cf. « Scaling ingestion ») :
  extraction texte des PDF (`poppler-utils`) et **OCR français des scans**
  (`tesseract-ocr-fra`, packages embarqués dans l'image), puis push Meilisearch ;
  file de jobs en base (`jobs`, 3 tentatives max, un PDF corrompu finit
  `search_status='failed'` sans jamais crasher le worker) ; **purge RGPD** :
  sweep toutes les 24 h des documents au-delà de `retention_until` (fichier +
  ligne, traçabilité `purge_log`).
- **Cycle de vie enrichi** : statuts à 4 états (`brouillon`,
  `en_attente_signature`, `actif`, `archive`), metadata JSONB validée (profondeur
  ≤ 3, clés ≤ 64 car., ≤ `GED_METADATA_MAX_BYTES`) filtrable (`?meta=<JSON>`),
  **dédoublonnage SHA-256** (batch refusé 409 avec `existing_document_id`),
  **versioning chaîné** (`parent_document_id`, garde anti-cycle), rétention
  calculée automatiquement et prolongeable (PUT `retention_until` future stricte),
  route détail avec aperçu `text_content` (10 000 caractères), chaîne de versions,
  réindexation unitaire (manager) et rebuild global (admin).
- **Nommage UUID pur du stockage** : `{kind}/{ext_id}/{type_code}/{YYYY}/{MM}/{uuid}.{ext}`
  (partition année/mois du dépôt, le nom original n'entre plus dans le chemin).

### Backfill optionnel du nommage v2

Les documents déposés avant la v2 gardent leur ancien chemin (`{doc_id}_{filename}`)
et **restent pleinement fonctionnels** — `stored_path` en base est la source de
vérité, aucune migration de fichiers n'est requise. Pour homogénéiser volontairement
l'arborescence :

```bash
python3 scripts/backfill_paths.py                 # DRY-RUN : affiche les renommages + UPDATE, n'écrit rien
python3 scripts/backfill_paths.py --apply         # exécution, confirmation ligne par ligne
python3 scripts/backfill_paths.py --apply --yes   # exécution sans confirmation (tout accepter d'un coup)
```

Le script lit `GED_STORAGE_DIR` (ou `--storage-dir`), interroge la base via
`docker compose exec postgres psql` et renomme **jamais de suppression**.
Code de sortie wrapper-détectable : `0` sans avertissement, `1` si au moins un
⚠️ a été émis (ligne psql mal formée, chemin suspect, fichier introuvable,
UPDATE sans effet — soft-delete concurrent), `2` en erreur d'environnement
(volume ou base indisponible).

## Identités externes (proxy-metier) — rattachement des documents

Les documents ne sont plus rattachés à des fiches internes : ils portent une
**identité externe Philia** résolue via l'app **proxy-metier** (dépendance
déclarée dans `backend/depends.yaml`) — colonnes `ext_kind`/`ext_id`
(`client` | `salarie`) + snapshot nom/prénom **écrit par le serveur** (jamais
lu depuis le client) :

- **Upload typé** : champs multipart `ext_kind` + `ext_id` fournis **ensemble
  ou absents** (document général sinon). Résolution serveur : proxy-metier
  (snapshot frais) → cache local (snapshot en cache) → **422 fail-closed**
  (« ext_kind et ext_id doivent être fournis ensemble », « Identité inconnue
  côté proxy-metier », « Identité non vérifiable : proxy-metier injoignable
  et identité absente du cache local ») — jamais de document rattaché à une
  identité non vérifiée.
- **Recherche d'identités** `GET /api/persons/lookup?q=&kind=&limit=`
  (rôle `manager`) : proxy OK → résultats frais (`"degraded": false`) ;
  proxy injoignable → **repli cache local** (`"degraded": true`, `cachedAt`
  renseigné). `limit` borné 1..50 (défaut 15).
- **Cache `person_cache`** : alimenté automatiquement à chaque recherche
  d'identité réussie (l'upload réutilise le cache sans l'alimenter —
  aucune saisie manuelle) ; si le nom/prénom change côté
  proxy-metier, la propagation met à jour les documents rattachés et
  re-planifie leur réindexation Meilisearch.
- **Fiches internes supprimées** (migration 004) : le CRUD `/api/persons*`
  et la table `persons` ont disparu ; les anciens documents liés à une fiche
  conservent leur identité en `metadata.legacy_person` (filet de migration).

## Stockage externe (obligatoire)

Les fichiers sont stockés sur un **volume hôte en bind mount** — `docker-compose.yml`
monte `${GED_STORAGE_DIR}:/app/uploads`. Le répertoire doit exister et appartenir à
**uid/gid 999** (appuser de l'image Rust — le template Python utilise 1000) :

```bash
sudo mkdir -p /mnt/data2/ged/uploads
sudo chown -R 999:999 /mnt/data2/ged
# .env :
GED_STORAGE_DIR=/mnt/data2/ged/uploads
```

Sans `GED_STORAGE_DIR` défini, le compose **refuse de démarrer** (fail-fast `:?`).
Arborescence interne (toujours générée serveur, confinement anti-traversée) —
nommage UUID pur v2 : `{kind}/{ext_id}/{type_code}/{YYYY}/{MM}/{doc_id}.{ext}`,
`kind` ∈ client | salarie | general (document général → `ext_id="none"`).
Les anciens chemins v1 (`{doc_id}_{filename}`) restent valides ; le script
optionnel `scripts/backfill_paths.py` permet de les homogénéiser (dry-run par défaut).

## Partage externe (FileTransfert)

La dépendance est déclarée dans `backend/depends.yaml` (slug `file-transfert`,
aux côtés de `proxy-metier`), poussée au Hub au register. Côté **FileTransfert**, créer une fois le flux `ged-share`
(Admin → Dispatch → Flux, app émettrice `ged-am`) avec sa destination (dépôt NAS/SFTP/HTTP
du tiers). La GED liste les flux via `GET /api/ft/flux` et pousse via
`POST /api/dispatch/m2m/flux/{flux_id}/push` (header `X-App-Slug: ged-am`) ; chaque envoi
est tracé en base (`ft_shares`). Les limites sont compatibles : `DISPATCH_MAX_UPLOAD_BYTES`
(FT, 100 Mo) > `GED_MAX_FILE_SIZE_BYTES` (50 Mo).

## Variables `.env` spécifiques GED

| Variable | Défaut | Rôle |
|---|---|---|
| `GED_STORAGE_DIR` | — (requis) | chemin hôte du bind mount de stockage |
| `GED_MAX_FILE_SIZE_BYTES` | 52428800 | taille max par fichier (422 au-delà) |
| `GED_MAX_FILES_PER_UPLOAD` | 10 | nb max de fichiers par dépôt |
| `MEILI_MASTER_KEY` | — (requis compose) | clé maître Meilisearch (`openssl rand -hex 32`) |
| `MEILI_URL` | `http://meilisearch:7700` | URL interne du service (aucun port public) |
| `MEILI_INDEX` | `documents` | nom de l'index de recherche |
| `MEILI_TIMEOUT_MS` | 2000 | timeout des appels Meili → repli SQL `degraded` |
| `GED_WORKER_ENABLED` | fixé compose (api `0` / worker `1`) | vague 2 : ingestion déportée sur le service `worker` dédié — sans effet dans le `.env` |
| `GED_WORKER_POLL_MS` | 2000 | intervalle entre deux cycles de claim (ex. `500` pour réduire la latence d'indexation) |
| `GED_WORKER_BATCH_SIZE` | 8 | jobs claimés PAR cycle (batch-claimer, SKIP LOCKED ; borné 1..=100) — un dépôt massif est avalé par tranches |
| `GED_WORKER_CONCURRENCY` | 2 | concurrence fixe du batch — utilisée uniquement quand `GED_WORKER_AUTOSCALE=0` |
| `GED_WORKER_AUTOSCALE` | `1` | auto-scaling de la concurrence selon la backlog pending (`jobs` pending) — `0` = concurrence fixe |
| `GED_WORKER_CONCURRENCY_MIN` | 1 | concurrence au repos (backlog ≤ batch) — borné 1..=8 |
| `GED_WORKER_CONCURRENCY_MAX` | 4 | concurrence en pic (≈ `pending/batch` plafonné) — borné 1..=8, ≥ MIN ; la RAM du worker 2G plafonne physiquement |
| `GED_WORKER_INSTANCE_ID` | HOSTNAME (repli uuid4) | identité du worker pour le lease des jobs (`jobs.claimed_by`) — distincte par réplica `--scale`, laisser vide |
| `GED_WORKER_LEASE_SECONDS` | 900 | durée du lease d'un job claimé (`jobs.lease_until`, borné 60..=3600) — dépasser le lease = double traitement possible mais idempotent |
| `GED_WORKER_ONLY` | `1` (service `worker`) | mode worker seul : aucun serveur HTTP, aucun port — fixé par le compose |
| `GED_OCR_LANG` | `fra` | langue tesseract pour l'OCR des scans |
| `GED_OCR_DPI` | 300 | résolution pdftoppm avant OCR |
| `GED_TEXT_MAX_BYTES` | 2000000 | taille max du texte stocké/indexé (tronqué) |
| `GED_METADATA_MAX_BYTES` | 8192 | taille max de la metadata JSONB (422 au-delà) |
| `GED_RETENTION_WARNING_DAYS` | 30 | fenêtre d'alerte UI avant `retention_until` |

> Toutes les variables `GED_*` du `.env` sont câblées dans `docker-compose.yml`
> (`api.environment`, et `worker.environment` pour les réglages du worker) — un
> déploiement qui les change dans `.env` est effectif après
> `docker compose up -d` (avant le fix, seul le défaut code s'appliquait).

## Classification IA (v2 — vision + métadonnées)

Optionnelle et **100 % locale** : un conteneur **Ollama** dédié (service
compose `ai`, réseau interne, **aucun port public**) propose automatiquement
le type des documents déposés **sans type**, puis leur **titre / dates /
métadonnées suggérées** (job `meta`). Sans activation, le comportement est
strictement identique à avant (aucun conteneur `ai`, aucun appel IA).

### Activation (3 temps)

```bash
# 1) Dans le .env — instancier le conteneur ai (profil compose opt-in) :
COMPOSE_PROFILES=ai
# 2) Dans le .env — activer la classification :
GED_AI_ENABLED=1
# 3) Télécharger le modèle dans le conteneur (~6 Go, une seule fois) :
make ai-pull
```

Puis `docker compose up -d`. Le modèle par défaut est `qwen2.5vl:7b`
(**vision** — l'image de la 1ʳᵉ page accompagne le texte OCR ; un rejet
d'image 4xx retente en texte seul, timeout = arrêt) : surcharge
`GED_AI_MODEL` dans le `.env` ou `make ai-pull GED_AI_MODEL_TAG=<modèle>`
(le 3B texte seul reste possible) ; les autres réglages gardent des défauts
sûrs (`GED_AI_URL=http://ai:11434`, `GED_AI_TIMEOUT_MS=10000`,
`GED_AI_MAX_TEXT_BYTES=8000`, cf. `.env.example`).

### Comportement

- À la **première ingestion** d'un dépôt **sans type** (après extraction du
  texte), l'IA propose un type **parmi le catalogue** (types `rh` /
  `medicosocial` inclus, filtrés selon le domaine du document) — le type est
  posé automatiquement.
- Toujours à la **première extraction** d'un document **typé** (typage
  classification réussie OU typage humain à l'upload), le job `meta` propose
  un **titre** (jamais écrasé si le titre n'est plus le nom du fichier), des
  **dates** (seulement si vides) et les **clés du `meta_schema` du type**
  (seulement si absentes) — posés avec le flag `aiMetaSuggested`. Les
  réindexations PUT/admin ne déclenchent JAMAIS `meta` : aucun
  enrichissement rétroactif du corpus.
- **Vision sans OCR (v2.1)** : un document **sans texte extractible**
  (scan sans couche texte — extraction vide) est classé **et** enrichi
  d'après son **image seule** : la garde « texte vide » ne bloque plus
  quand l'image 1ʳᵉ page est disponible. Sans texte **ni** image
  (rasterisation impossible), l'IA s'abstient — best-effort inchangé.
- Le document affiche alors un badge **« suggéré »** avec une icône dans la
  liste : **modifier le type / le champ à la main = validation** (le badge
  disparaît) — l'IA ne fait jamais autorité.
- Les documents **déjà typés ne sont jamais re-classés** (ni à la réindex
  admin, ni à un dépôt ultérieur) : un type choisi par un humain est définitif.
- Si le type ou des dates sont posés par l'IA, la rétention RGPD est
  recalculée exactement comme pour un typage manuel.

### Panne

Conteneur `ai` arrêté, modèle absent ou timeout → les documents restent
**sans type** et tout fonctionne **nominalement** (ingestion, extraction/OCR,
recherche, purge RGPD) : l'IA est **best-effort**, elle ne fait **jamais**
échouer l'ingestion (miroir du repli SQL dégradé de Meilisearch). Les
documents déposés pendant la panne restent à typer à la main — l'IA ne
rattrape pas a posteriori (garde « première extraction »).

### Confidentialité

- Modèle exécuté **100 % en local** : l'inférence tourne sur le **GPU de
  l'hôte** (réservation NVIDIA, opt-in), dans un conteneur sans aucun port
  publié.
- **Aucune donnée vers une API externe** : seuls le texte extrait du document
  (tronqué à `GED_AI_MAX_TEXT_BYTES`, 8 000 octets par défaut) et l'image de
  sa 1ʳᵉ page transitent vers le conteneur Ollama local ; le traitement RGPD
  est identique au typage manuel.

Design détaillé :
[`docs/superpowers/specs/2026-11-29-ged-ia-classification-design.md`](docs/superpowers/specs/2026-11-29-ged-ia-classification-design.md).

## Démarrage

```bash
make sync-env                       # ports + subnet + version (idempotent)
docker compose build && docker compose up -d
make health                         # GET /api/health
make health-deps                    # GET /api/health/deps — sondes PostgreSQL + Meilisearch
```

> **Supervision** : `GET /api/health/deps` (public, toujours 200) sonde
> PostgreSQL et Meilisearch — `status: degraded` dès qu'une dépendance est
> `down` (une panne Meili n'est plus masquée par le repli SQL dégradé).
> Branchez-y un cron / uptime-kuma.

Rôles Hub : `user` consulte/télécharge · `manager+` dépose/modifie/partage et
recherche les identités (`/api/persons/lookup`) · `admin` gère les types.

### Scaling ingestion

Depuis la vague 2, l'ingestion (extraction/OCR + purge RGPD) ne tourne **plus
dans l'api** (`GED_WORKER_ENABLED=0`) : elle vit dans le service compose
`worker` dédié — `GED_WORKER_ONLY=1` (aucun serveur HTTP, aucun port, pas de
healthcheck) et **2G de RAM** : c'est là que la RAM OCR (tesseract) compte
désormais. Le service est **scalable** :

```bash
docker compose up -d --scale worker=3   # 3 réplicas worker (1 par défaut)
```

Les N réplicas cohabitent sans collision : chaque job est **claimé sous
lease** instance-scopé (`SKIP LOCKED`, `GED_WORKER_INSTANCE_ID` distinct par
réplica — défaut HOSTNAME, repli uuid4, laisser vide) et le sweep RGPD
tourne sous **advisory lock** (une purge à la fois). Un traitement qui
dépasse son lease (`GED_WORKER_LEASE_SECONDS`, défaut 900 s borné
60..=3600 — OCR très long) peut être re-claimé par un autre worker :
double traitement possible mais **idempotent** (l'extraction réécrit le
même texte, la sync re-push la même ligne Meili).

> Le service `worker` n'a volontairement **ni `container_name`** (compose
> refuse de scaler un service à nom fixe) **ni healthcheck** (aucun port à
> sonder) : supervision via `docker compose logs -f worker` et la table
> `jobs` (`claimed_by` / `lease_until`).

## Développement

- Tests backend : `cargo test` (harnass RSA+wiremock+PG : `HUB_TEST_DATABASE_URL`)
- Vérification : skill app `verify-feature` ; conventions socle : `HUBsocle/docs/REFERENCE-APP-FINE.md`
- Mise à jour hub-client : `make sync-env` (script `sync_hub_client.py`) + matrice `HUBsocle/rust/CHANGELOG.md` — **jamais** `migrate-app-to-socle`.
