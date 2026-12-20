# 📚 Documentation API - HUBapp Template

![Version](https://img.shields.io/badge/version-0.30.1-blue)
Cette documentation décrit tous les endpoints de l'API REST du template HUBapp.

## 🔗 Accès à la documentation interactive

L'API propose une documentation Swagger/OpenAPI interactive :

- **Swagger UI** : `http://localhost:9045/api/docs`
- **ReDoc** : `http://localhost:9045/api/redoc`
- **OpenAPI JSON** : `http://localhost:9045/api/openapi.json`

---

## 📋 Table des matières

1. [Authentification](#authentification)
2. [Endpoints Publics](#endpoints-publics)
3. [Endpoints Protégés](#endpoints-protégés)
4. [Gestion des Rôles](#gestion-des-rôles)
5. [Items (CRUD)](#items-crud)
6. [Préférences Utilisateur](#préférences-utilisateur)
7. [GED v2 (Documents)](#ged-v2-documents)
8. [Découverte des Services](#découverte-des-services)
9. [Machine-to-Machine (M2M)](#machine-to-machine-m2m)
10. [Tests des Services](#tests-des-services)
11. [Codes d'erreur](#codes-derreur)

---

## 🔐 Authentification

L'API utilise des **JWT tokens** validés par le Hub central.

### Header d'authentification

```http
Authorization: Bearer <token>
```

### Types de tokens

| Type | Description |
|------|-------------|
| `user` | Token utilisateur (obtenu via login Hub) |
| `service` | Token service account (M2M) |

### Hiérarchie des rôles

```
admin > manager > user > viewer
```

Chaque rôle hérite des permissions des rôles inférieurs.

---

## 🌐 Endpoints Publics

Ces endpoints sont accessibles **sans authentification**.

### Health Check

```http
GET /api/health
```

Vérifie que l'API est opérationnelle.

**Réponse** `200 OK`
```json
{
  "status": "healthy",
  "app": "app-slug",
  "timestamp": "2026-01-03T10:30:00.000000"
}
```

---

### Configuration Publique

```http
GET /api/config
```

Retourne la configuration publique pour le frontend.

**Réponse** `200 OK`
```json
{
  "app_slug": "myapp",
  "app_name": "Mon Application",
  "hub_frontend_url": "http://hub.example.com:80",
  "hub_api_url": "http://hub.example.com:8000",
  "api_url": "http://localhost:9045"
}
```

---

### Endpoint Public

```http
GET /api/public
```

Exemple d'endpoint accessible à tous.

**Réponse** `200 OK`
```json
{
  "message": "Cet endpoint est accessible à tous",
  "authenticated": false
}
```

---

## 🔒 Endpoints Protégés

Ces endpoints nécessitent une **authentification valide**.

### Endpoint Protégé

```http
GET /api/protected
```

Accessible à tout utilisateur authentifié.

**Headers requis**
```http
Authorization: Bearer <token>
```

**Réponse** `200 OK`
```json
{
  "message": "Bienvenue ! Vous êtes authentifié.",
  "user": "username",
  "app_role": "user",
  "token_type": "user"
}
```

---

### Informations Utilisateur

```http
GET /api/me
```

Retourne les informations de l'utilisateur connecté.

**Réponse** `200 OK`
```json
{
  "username": "john.doe",
  "roles": ["hub_user", "myapp_user"],
  "app_role": "user",
  "is_service_account": false
}
```

---

## 👥 Gestion des Rôles

Endpoints accessibles selon le niveau de rôle.

### Viewer+ (lecture seule)

```http
GET /api/viewer-only
```

**Rôles autorisés** : `viewer`, `user`, `manager`, `admin`

**Réponse** `200 OK`
```json
{
  "message": "Accès viewer accordé",
  "user": "username",
  "role": "viewer",
  "level": "viewer (lecture seule)"
}
```

---

### User+ (lecture/écriture)

```http
GET /api/user-only
```

**Rôles autorisés** : `user`, `manager`, `admin`

**Réponse** `200 OK`
```json
{
  "message": "Accès user accordé",
  "user": "username",
  "role": "user",
  "level": "user (lecture/écriture)"
}
```

---

### Manager+ (gestion)

```http
GET /api/manager-only
```

**Rôles autorisés** : `manager`, `admin`

**Réponse** `200 OK`
```json
{
  "message": "Accès manager accordé",
  "user": "username",
  "role": "manager",
  "level": "manager (gestion)"
}
```

---

### Admin Only

```http
GET /api/admin-only
```

**Rôles autorisés** : `admin` uniquement

**Réponse** `200 OK`
```json
{
  "message": "Accès admin accordé",
  "user": "username",
  "role": "admin",
  "level": "admin (tous droits)"
}
```

---

### Service Account Only

```http
GET /api/service-only
```

**Réservé aux** : Service Accounts (M2M)

**Réponse** `200 OK`
```json
{
  "message": "Accès service account accordé",
  "service": "service-name",
  "token_type": "service"
}
```

---

## 📦 Items (CRUD)

Gestion des items avec base de données.

### Lister les Items

```http
GET /api/items
```

**Paramètres de requête**

| Paramètre | Type | Défaut | Description |
|-----------|------|--------|-------------|
| `page` | int | 1 | Numéro de page |
| `per_page` | int | 20 | Items par page (1-100) |

**Comportement selon l'authentification**
- **Sans auth** : Items publics uniquement
- **Authentifié** : Items publics + ses propres items
- **Admin** : Tous les items

**Réponse** `200 OK`
```json
{
  "items": [
    {
      "id": 1,
      "title": "Mon Item",
      "description": "Description...",
      "is_public": true,
      "owner": "john.doe",
      "created_at": "2026-01-03T10:00:00",
      "updated_at": "2026-01-03T10:00:00"
    }
  ],
  "total": 50,
  "page": 1,
  "per_page": 20,
  "pages": 3
}
```

---

### Créer un Item

```http
POST /api/items
```

**Rôle minimum** : `user`

**Corps de la requête**
```json
{
  "title": "Nouvel Item",
  "description": "Description optionnelle",
  "is_public": false
}
```

| Champ | Type | Requis | Description |
|-------|------|--------|-------------|
| `title` | string | ✅ | Titre (1-255 caractères) |
| `description` | string | ❌ | Description |
| `is_public` | bool | ❌ | Visible par tous (défaut: false) |

**Réponse** `201 Created`
```json
{
  "id": 42,
  "title": "Nouvel Item",
  "description": "Description optionnelle",
  "is_public": false,
  "owner": "john.doe",
  "created_at": "2026-01-03T10:30:00",
  "updated_at": "2026-01-03T10:30:00"
}
```

---

### Récupérer un Item

```http
GET /api/items/{item_id}
```

**Paramètres**

| Paramètre | Type | Description |
|-----------|------|-------------|
| `item_id` | int | ID de l'item |

**Réponse** `200 OK`
```json
{
  "id": 1,
  "title": "Mon Item",
  "description": "Description...",
  "is_public": true,
  "owner": "john.doe",
  "created_at": "2026-01-03T10:00:00",
  "updated_at": "2026-01-03T10:00:00"
}
```

**Erreurs possibles**
- `404` : Item non trouvé
- `401` : Authentification requise (item privé)
- `403` : Accès non autorisé

---

### Modifier un Item

```http
PUT /api/items/{item_id}
```

**Rôle minimum** : `user` (propriétaire ou admin)

**Corps de la requête** (tous les champs optionnels)
```json
{
  "title": "Nouveau titre",
  "description": "Nouvelle description",
  "is_public": true
}
```

**Réponse** `200 OK` : Item mis à jour

**Erreurs possibles**
- `404` : Item non trouvé
- `403` : Seul le propriétaire peut modifier

---

### Supprimer un Item

```http
DELETE /api/items/{item_id}
```

**Rôle minimum** : `user` (propriétaire ou admin)

**Réponse** `200 OK`
```json
{
  "message": "Item supprimé",
  "detail": "Item #42 supprimé avec succès"
}
```

**Erreurs possibles**
- `404` : Item non trouvé
- `403` : Seul le propriétaire peut supprimer

---

## ⚙️ Préférences Utilisateur

Gestion des préférences personnelles.

### Récupérer les Préférences

```http
GET /api/preferences
```

**Authentification** : Requise

**Réponse** `200 OK`
```json
{
  "username": "john.doe",
  "theme": "system",
  "language": "fr",
  "items_per_page": 20,
  "email_notifications": true,
  "created_at": "2026-01-03T10:00:00",
  "updated_at": "2026-01-03T10:00:00"
}
```

> **Note** : Si les préférences n'existent pas, elles sont créées avec les valeurs par défaut.

---

### Modifier les Préférences

```http
PUT /api/preferences
```

**Authentification** : Requise

**Corps de la requête** (tous les champs optionnels)
```json
{
  "theme": "dark",
  "language": "en",
  "items_per_page": 50,
  "email_notifications": false
}
```

| Champ | Type | Valeurs | Défaut |
|-------|------|---------|--------|
| `theme` | string | `light`, `dark`, `system` | `system` |
| `language` | string | Code langue (2-5 car.) | `fr` |
| `items_per_page` | int | 5-100 | 20 |
| `email_notifications` | bool | true/false | true |

**Réponse** `200 OK` : Préférences mises à jour

---

## 🗂️ GED v2 (Documents)

GED documents clients et salariés — backend Rust (axum + sqlx).
Base commune : `http://localhost:$API_PORT` (port alloué par le Hub, cf. `make sync-env`).

### Concepts v2

| Concept | Détail |
|---------|--------|
| **Domaines métier** | Chaque type de document porte `domain` ∈ `rh` \| `medicosocial` \| `both`. Habilitations par utilisateur en base (`user_domains`, table ADMIN). Le cloisonnement est **fail-closed** : aucune ligne en base (ou DB injoignable) → l'utilisateur ne voit **rien** ; les types `both` (ex. contrat) restent visibles à tout utilisateur **habilité** ; tokens service et rôles `admin` bypassent. |
| **Identité locale** | Un document est rattaché à une **identité locale** (fiche `persons` de la GED : `ext_kind` ∈ `client` \| `salarie` + `ext_id` = id de la fiche + snapshot `ext_nom`/`ext_prenom` **écrit serveur**, jamais lu du client) **ou** est **général** (ext_* tout NULL). Le rattachement se pose à l'**upload** ou par **PUT** (`ext_kind`+`ext_id`, résolution serveur fail-closed). `ext_source` = `local` sur les nouvelles écritures (les lignes historiques `philia` restent valides) ; **plus aucune dépendance proxy-metier** (design 2026-12-02 : le rattachement est une simple lecture locale, jamais de 503 réseau). Le renommage d'une fiche propage le snapshot des documents rattachés + réindexation Meili. Les fiches se gèrent via `POST/PUT/DELETE /api/persons` (cf. section « Identités clients/salariés »). |
| **Statuts document** | 4 états : `brouillon`, `en_attente_signature`, `actif`, `archive` (contrainte CHECK en base ; hors liste → 422). |
| **search_status** | `pending` → `indexed` \| `failed` \| `skipped` — état d'ingestion recherche du worker (extraction texte/OCR puis sync Meilisearch). |
| **Job `identity` (rattachement IA)** | Design 2026-12-02 — enfilé à l'ingestion (première extraction uniquement) et par la ré-analyse manuelle `POST /api/documents/{id}/analyze`. Le worker scanne le `text_content` contre les fiches `persons` **actives** filtrées par `applies_to` du type (match exact normalisé : casse/accents ignorés, word-boundary, ordres « prénom nom » et « nom prénom »). **1 fiche distincte** → auto-rattachement silencieux : `ext_source='local'` + snapshot + event `identity_auto` + sync Meili. **≥ 2 fiches (homonymes)** → suggestion `ai_suggestions` kind `identity` `{matches:[…]}` (l'humain choisit). **0 fiche** → **candidat doc-ia** (task 3, best-effort, seulement si `GED_AI_ENABLED` est actif) : profil « identité » (champs `nom`/`prenom`), garde-fous non vide / ≤ 80 caractères et **re-scan local** du candidat (s'il correspond en fait à une fiche connue → auto-rattachement ou `{matches}` comme ci-dessus, jamais de candidate pour un connu) → suggestion `{candidate: {nom, prenom}}` — l'UI proposera « Créer » (formulaire prérempli, confirmation humaine obligatoire). **Document SANS texte extrait** (scanné, OCR raté — follow-ups reviews 02/12) : scan local sauté (impossible sans texte) mais le **candidat doc-ia est tenté** — il lit le fichier lui-même, mêmes garde-fous/gate (doc-ia absent → rien, jamais bloquant). doc-ia KO/absent/réponse vide/hors garde-fous → rien, **jamais d'erreur**. Jamais d'écrasement d'une identité posée (`ext_id` présent → job sauté). Knob `GED_IDENTITY_MATCH` (défaut **1**, indépendant de `GED_AI_ENABLED`) — seul « 0 » désactive. |
| **Rétention RGPD** | `retention_until = (COALESCE(date_fin, date_debut, created_at::date) + retention_years du type)::date`. `retention_years` NULL = jamais purgée automatiquement. Recalcul automatique : upload, PUT dates/type changés, PUT type `retention_years` changé. Le manager peut prolonger via PUT `retention_until` (date future stricte). |
| **Metadata JSONB** | Objet JSON libre, **profondeur ≤ 3**, **clés ≤ 64 caractères** (G14 : comptés en CARACTÈRES, pas en bytes — un multibyte ne raccourcit pas la borne), sérialisation ≤ `GED_METADATA_MAX_BYTES` (défaut 8192). Hors règles → 422, jamais panic. Filtre containment côté liste : `meta=<JSON>` → `metadata @> <JSON>`. |
| **Versioning** | Champ `parent_document_id` (upload avenant) : chaîne insert-only. Garde anti-cycle défensive plafonnée à 100 maillons → 422 « Cycle de versions détecté », jamais de boucle infinie. |
| **Dédoublonnage** | SHA-256 par fichier : tout le batch est refusé **409** si un hash existe déjà en base (hors soft-deleted). |
| **Pagination** | Liste `GET /api/documents` : **keyset pur** `{"items":[…],"next_cursor":"…"\|"null","has_more":bool}` — plus de OFFSET ni de COUNT (`total` disparaît), temps de page constant (index partiel `(created_at DESC, id DESC)`). Recherche `/search` et journal admin `purge-log` : pagination `page`/`page_size` conservée. |
| **Recherche** | Meilisearch (réseau interne) ; en cas de panne/timeout → **repli SQL dégradé** `degraded: true`, jamais 500. |

### Shape `DocumentItem`

Shape unique de toutes les lectures (listes, détail, PUT, PATCH, versions, échéances) —
`stored_path` jamais exposé :

```json
{
  "id": "0d7c2e3a-…",
  "type_id": "e5f6a7b8-…",
  "titre": "Contrat 2026",
  "filename": "contrat_martin.pdf",
  "mime_type": "application/pdf",
  "size_bytes": 254310,
  "sha256": "64 caractères hexadécimaux",
  "status": "actif",
  "date_debut": "2026-01-15",
  "date_fin": "2026-12-31",
  "notes": "Signé le 15/01",
  "uploaded_by": "j.dupont",
  "created_at": "2026-11-22T10:30:00+00:00",
  "updated_at": "2026-11-22T10:30:00+00:00",
  "search_status": "indexed",
  "retention_until": "2031-12-31",
  "metadata": {"numero": "C-2026-042"},
  "extKind": "client",
  "extId": "0d7c2e3a-5f6a-4b7c-8d9e-1a2b3c4d5e6f",
  "extNom": "Martin",
  "extPrenom": "Claire",
  "personName": "Martin Claire",
  "type_code": "contrat",
  "type_libelle": "Contrat",
  "aiSuggested": false,
  "aiMetaSuggested": false
}
```

> **`aiSuggested`** (IA v1) : `true` = type posé par la classification IA à
> l'ingestion (badge « suggéré » dans l'UI) — la première modification
> humaine du type via PUT (`type_id` fourni, changement ou vidage) repasse
> le flag à `false`.

> **`aiMetaSuggested`** (IA v2, design 2026-11-29-ged-corrections-ia-liste) :
> `true` = titre/dates/métadonnées posés par le job `meta` à la première
> extraction (jamais sur les réindexations — aucun enrichissement rétroactif
> du corpus). Les écritures sont gardées : jamais un titre humain (garde
> `titre = filename`), dates seulement si vides, clés du `meta_schema` du
> type seulement si absentes. Le flag tombe au PUT quand le champ concerné
> change vraiment (titre/date présent ; metadata différente de la valeur
> stockée).

> `extKind`/`extId`/`extNom`/`extPrenom` portent l'identité externe (clés
> camelCase, miroir du lookup `/api/persons/lookup`) et `personName` est la
> concaténation `extNom + " " + extPrenom` — tous `null` pour un document
> **général** (aucune identité). Le snapshot nom/prénom est écrit par le
> serveur depuis la fiche `persons` ; il suit les renommages de la fiche
> (propagation + réindexation Meili automatiques).

### Déposer des documents

```http
POST /api/documents
```

**Rôle minimum** : seuil runtime `documents_upload` (**défaut `user`**,
configurable par l'admin — cf. [Seuils de rôles](#seuils-de-rôles-runtime)) —
multipart/form-data. **Garde fail-closed** : un déposant non-bypass aux
habilitations **vides** ne peut rien déposer — `403 « Domaine non habilité »`
avant tout traitement, même sans type (ne voit rien → ne dépose rien).

**Champs du formulaire**

| Champ | Type | Requis | Description |
|-------|------|--------|-------------|
| `files` | file | ✅ (1..=10) | Fichiers (≤ `GED_MAX_FILE_SIZE_BYTES`, 50 Mo par défaut) |
| `type_id` | string | ✅ | Type de document (404 « Type introuvable ») |
| `ext_kind` | string | ❌ | Kind de l'identité externe : `client` \| `salarie` — **ensemble avec `ext_id` ou absent avec** (422 « ext_kind et ext_id doivent être fournis ensemble ») ; absent → document **général** (exige un type `applies_to=both`) |
| `ext_id` | string | ❌ | Id de la fiche locale `persons` (résolution serveur, voir ci-dessous) |
| `titre` | string | ❌ | Défaut : nom du fichier |
| `notes` | string | ❌ | Notes libres |
| `date_debut` | string | ❌ | Date ISO `YYYY-MM-DD` |
| `date_fin` | string | ❌ | Date ISO `YYYY-MM-DD` |
| `metadata` | string | ❌ | Objet JSON (règles ci-dessus) |
| `parent_document_id` | string | ❌ | Parent de version (avenant) |
| `ai_detect` | string | ❌ | `true` (défaut) \| `false` — opt-out de détection IA pour **le lot entier** (design 2026-12-17) : `false` → ni classification doc-ia, ni métadonnées IA, ni rattachement identité automatiques pour ces documents ; OCR/recherche inchangés ; la relance manuelle « Détecter par l'IA » reste possible. Toute autre valeur → 422 « Champ ai_detect invalide » |

**Header `X-App-Slug` (dépôt par une app, design 2026-12-20-ged-phase2)** : une
app du parc déposant via M2M (token service account) s'identifie par le header
`X-App-Slug: <slug>` (charset `[a-z0-9-]`, ≤ 100 car., sinon 422 « Header
X-App-Slug invalide »). La valeur est stockée en `documents.source_app` et
exposée en `sourceApp`. **Engagement contractuel** : en envoyant ce header,
l'app déclare implémenter le récepteur de résultats IA
(`POST /api/m2m/ged-results`, voir la section M2M) — sans lui, le header ne
doit PAS être envoyé (les appels produiraient des livraisons en échec).
Trace incontestable du déposant : `uploaded_by` (= client_id du service
account, non modifiable par le header). Dépôt humain (sans header) :
`sourceApp` null, jamais de callback.

> **Résolution de l'identité (serveur, fail-closed)** : quand `ext_kind`+`ext_id`
> sont fournis, le serveur les résout **lui-même** par une lecture LOCALE de
> la table `persons` (design 2026-12-02, sortie de proxy-metier) : fiche
> trouvée **active** → snapshot nom/prénom de la fiche + `ext_source='local'` ;
> fiche **désactivée** → 422 « Fiche désactivée » (follow-ups reviews 02/12 :
> plus aucun rattachement sur une fiche inactive — la réactivation est la
> voie) ; identité inconnue → 422 « Identité inconnue ». **Plus aucun réseau**
> — la résolution est toujours disponible. Les champs client
> `ext_nom`/`ext_prenom`, s'ils étaient envoyés, sont **ignorés** (le snapshot
> n'est jamais accepté du client) — jamais de document rattaché à une
> identité inconnue.

**Réponse** `201 Created` — enveloppe `{items, skipped}` : les `DocumentItem`
créés (ordre de dépôt conservé) + les fichiers **ignorés** comme doublons de
contenu (SHA-256, périmètre GLOBAL, vivants uniquement ; intra-lot = premier
gardé). Un lot 100 % doublon → `items: []` sans erreur.

```json
{
  "items": [ { "id": "0d7c2e3a-…", "titre": "Contrat 2026", "search_status": "pending", "…": "…" } ],
  "skipped": [
    { "filename": "copie.pdf", "sha256": "53ea…", "reason": "duplicate_existing",
      "existing_document_id": "0d7c2e3a-…", "existing_titre": "Contrat 2026" },
    { "filename": "jumeau.pdf", "sha256": "53ea…", "reason": "duplicate_in_batch",
      "existing_document_id": null, "existing_titre": null }
  ]
}
```

**Erreurs possibles**

| Code | Body (`{"detail": …}`) |
|------|------------------------|
| `403` | « Domaine non habilité » — type hors habilitations (avant toute écriture) |
| `404` | « Type introuvable » |
| `422` | « Requête multipart invalide », « Aucun fichier reçu », « Trop de fichiers : N (maximum M) », « Fichier trop volumineux : {fichier} (X Mo, maximum Y Mo) », « Date invalide : {champ} », « Metadata invalide : … », « ext_kind et ext_id doivent être fournis ensemble », « Identité inconnue », « Fiche désactivée » (rattachement vers une fiche inactive — follow-ups reviews 02/12), « Type incohérent : « code » ne s'applique pas aux fiches {kind} » (message historique — {kind} = celui de l'identité rattachée), « Type requis : les documents généraux exigent un type « both » », « Document parent indisponible » (message unifié G15 — inexistant OU soft-deleted, pas d'oracle d'existence), « Cycle de versions détecté », « Chemin hors du répertoire de stockage » (confinement, G13), « Champ ai_detect invalide (attendu : true ou false) » (design 2026-12-17) |
| `500` | « Écriture du document impossible » (rollback fichier best-effort) |

**Exemple avec cURL**

```bash
curl -X POST "http://localhost:$API_PORT/api/documents" \
  -H "Authorization: Bearer $TOKEN" \
  -F "files=@contrat.pdf;type=application/pdf" \
  -F "type_id=e5f6a7b8-…" \
  -F "ext_kind=client" \
  -F "ext_id=0d7c2e3a-5f6a-4b7c-8d9e-1a2b3c4d5e6f" \
  -F "titre=Contrat 2026" \
  -F "date_debut=2026-01-15" \
  -F 'metadata={"numero":"C-2026-042"}'
```

### Lister les documents

```http
GET /api/documents
```

**Rôle minimum** : `user` — cloisonnement domaine appliqué serveur (200 **vide** si aucune habilitation, jamais 500).

**Paramètres de requête**

| Paramètre | Type | Défaut | Description |
|-----------|------|--------|-------------|
| `cursor` | string | — | Curseur opaque de fenêtrage : absent = première page ; `cursor` vide = première page (traité comme absent) ; sinon la valeur `next_cursor` de la page précédente. Illisible (non vide) → 422 « Curseur invalide » |
| `ext_id` | string | — | Documents d'une identité externe (id amont exact) |
| `type_id` | string | — | Documents d'un type |
| `status` | string | — | `brouillon` \| `en_attente_signature` \| `actif` \| `archive` |
| `q` | string | — | Contient (ILIKE) sur titre, filename, nom+prénom (snapshot de l'identité externe) |
| `meta` | string | — | JSON de containment : `meta={"numero":"C-2026-042"}` → `metadata @> JSON` (JSON invalide → 422 « Meta invalide ») |
| `domain` | string | — | Domaine métier du type : `rh` \| `medicosocial` \| `both` (422 sinon) — **intersecté à l'habilitation** : un user rh demandant `domain=medicosocial` obtient une liste vide |
| `ext_kind` | string | — | Kind de l'identité externe : `client` \| `salarie` (422 sinon) — les documents généraux (sans identité) sortent du filtre |
| `page_size` | int | 20 | Par page (défaut 20, cap 100 silencieux) |

> **Breaking (0.6.0)** : le paramètre `page` et les champs `total`/`page` de la
> réponse **disparaissent** (le COUNT est abandonné avec la pagination OFFSET).
> Un ancien client envoyant `page=3` reçoit une première page keyset normale
> (param ignoré, pas de 422 — breaking doux). Navigation : **Suivant** =
> `?cursor=<next_cursor>` (repeat jusqu'à `has_more=false`) ; **Précédent** =
> réinterroger avec le cursor de la page d'avant (le front garde son stack de
> cursors). Les filtres ci-dessus restent combinables au cursor — un
> changement de filtre repart de la première page (cursor abandonné).

**Réponse** `200 OK` — fenêtrage keyset (tuple strict `(created_at, id)`, tiebreaker
`id DESC` : ni trou ni recouvrement entre pages, insensible aux insertions
concurrentes — la fenêtre avance sur le curseur, pas sur un rang) :

```json
{
  "items": [ { "…": "DocumentItem" } ],
  "next_cursor": "0190f6c4a1b2c3d40d7c2e3a-9b1c-4e2f-8a3b-5c6d7e8f9a0b",
  "has_more": true
}
```

> `next_cursor` est `null` en fin de liste (`has_more=false`). Format interne
> du curseur : 16 caractères hex des **microsecondes epoch** de `created_at`
> du dernier item rendu + son `id` (52 caractères, opaque — le front le
> transmet tel quel).

### Compter les documents

```http
GET /api/documents/stats
```

**Rôle minimum** : `user` — cloisonnement domaine appliqué serveur (`0` **sans requête** si aucune habilitation).

Compteur SQL dédié (retour utilisateur 28/11/2026) : la carte « Documents actifs »
du tableau de bord lisait `total` sur la **liste** — champ disparu du contrat
keyset (vague 2) → `0` permanent. Le COUNT ne revient PAS dans la liste (coût
à chaque page + régression « count avalé » historique) : il vit sur cette route,
qui partage les filtres de la liste (mêmes paramètres que `GET /api/documents`,
`cursor`/`page_size` exclus — sans objet sur un compteur).

**Paramètres de requête** — mêmes filtres que la liste : `ext_id`, `type_id`,
`status`, `q`, `meta`, `domain`, `ext_kind` (le dashboard appelle
`?status=actif`).

**Réponse** `200 OK`

```json
{ "total": 3 }
```

### Rechercher (plein-texte + facettes)

```http
GET /api/documents/search
```

**Rôle minimum** : `user` — Meilisearch, filtre domaine **injecté serveur** (jamais pris dans la query).

**Paramètres de requête**

| Paramètre | Type | Description |
|-----------|------|-------------|
| `q` | string | Requête plein-texte (titre, filename, nom personne, contenu extrait) |
| `type_code` | string | Facette type (ex. `contrat`) |
| `domain` | string | Facette domaine (`rh` \| `medicosocial` — `both` n'est pas une valeur d'index) |
| `status` | string | Facette statut document |
| `ext_id` | string | Documents d'une identité externe (id amont exact — **param API = attribut indexé**, même nom) |
| `ext_kind` | string | `client` \| `salarie` — **param API = attribut indexé**, même nom (`ext_kind` a remplacé l'ancien attribut de fiche `kind`) |
| `page` / `page_size` | int | Défaut 1 / 20, cap 100 |

> **`attributesToRetrieve`** : la recherche ne rapatrie JAMAIS `text_content`
> (liste fixe : `id`, `titre`, `filename`, `ext_id`, `person_name`, `ext_kind`,
> `type_code`, `type_libelle`, `domain`, `status`, `date_debut`, `date_fin`,
> `retention_until`, `created_at`) — le texte sert au matching mais reste en
> base (source de vérité), évitant jusqu'à 2 Mo/doc × 20 hits de transfert
> inutile. `person_name` est le snapshot concaténé (ext_nom + ext_prenom)
> indexé pour la recherche.

**Réponse** `200 OK`

```json
{
  "items": [ { "id": "…", "titre": "…", "_formatted": { "…": "…" } } ],
  "total": 7,
  "page": 1,
  "page_size": 20,
  "facets": {
    "type_code": { "contrat": 4, "avenant": 3 },
    "domain": { "rh": 5, "medicosocial": 2 },
    "status": { "actif": 6, "archive": 1 }
  },
  "degraded": false
}
```

> **Repli dégradé** : Meilisearch absent/HS/timeout → la même route répond via la
> requête SQL de liste (mêmes filtres — `domain` et `ext_kind` compris,
> `q` en ILIKE), `facets: {}` et
> **`degraded: true`** — jamais de 500.

### Identités clients/salariés (locales)

Les identités clients/salariés sont des **entités locales** de la GED (table
`persons`, migration 017 — design 2026-12-02) : créées et gérées dans la GED,
plus aucune dépendance proxy-metier. Une fiche rattachée à des documents ne
peut pas être supprimée (409) ; la désactivation (`PUT … actif=false`) la
retire de la recherche sans casser l'historique. Le renommage propage le
snapshot `ext_nom`/`ext_prenom` des documents rattachés + réindexation Meili.

#### Créer une fiche

```http
POST /api/persons
```

**Rôle minimum** : seuil runtime `persons_crud` (**défaut `manager`**,
configurable — cf. [Seuils de rôles](#seuils-de-rôles-runtime)) — corps JSON :

| Champ | Type | Requis | Description |
|-------|------|--------|-------------|
| `kind` | string | ✅ | `client` \| `salarie` (422 « Kind invalide : … » sinon) |
| `nom` | string | ✅ | Nom de famille (trim, non vide — 422 « Nom requis » sinon) |
| `prenom` | string | ✅ | Prénom (trim, non vide — 422 « Prénom requis » sinon) |
| `dossierRef` | string | ❌ | Référence de dossier (désambiguïsation des homonymes ; alias `dossier_ref` accepté) |
| `notes` | string | ❌ | Notes libres |

**Réponse** `201 Created` — la fiche complète :

```json
{
  "id": "0d7c2e3a-5f6a-4b7c-8d9e-1a2b3c4d5e6f",
  "kind": "client",
  "nom": "Martin",
  "prenom": "Claire",
  "dossierRef": "D-2026-042",
  "notes": null,
  "actif": true,
  "createdAt": "2026-12-02T09:00:00+00:00",
  "updatedAt": "2026-12-02T09:00:00+00:00"
}
```

#### Modifier une fiche

```http
PUT /api/persons/{id}
```

**Rôle minimum** : seuil runtime `persons_crud` (défaut `manager`) — même corps que la création, plus :

| Champ | Type | Requis | Description |
|-------|------|--------|-------------|
| `actif` | bool | ❌ | Absent = inchangé ; `false` = désactivation (retirée du lookup, documents intacts) |

**Réponse** `200 OK` — la fiche à jour. **Renommage** (nom/prénom changés) :
les documents rattachés suivent (`ext_nom`/`ext_prenom`) et reçoivent chacun
un job `sync` Meili — la recherche reste exacte ; **les suggestions `identity`
existantes sont rafraîchies** (follow-ups reviews 02/12 : les copies
nom/prénom des `matches` pointant vers la fiche affichent le nouveau nom —
best-effort). `actif=false` retire la fiche du lookup par défaut (documents
intacts) ; `actif=true` la réactive.

| Code | Body (`{"detail": …}`) |
|------|------------------------|
| `404` | « Personne introuvable » |
| `422` | « Kind invalide : … » · « Nom requis » · « Prénom requis » |

#### Consulter une fiche

```http
GET /api/persons/{id}
```

**Rôle minimum** : seuil runtime `persons_lookup` (**défaut `user`** — même
porte que la recherche : la consultation est ouverte à tout utilisateur
habilité).

**Réponse** `200 OK` — la fiche complète (clés camelCase, miroir POST/PUT).
**`notes` est OMISE du payload** (clé absente, pas `null`) si le rôle de
l'appelant est **< seuil `persons_crud`** (défaut `manager`) — texte libre
potentiellement sensible : la consultation n'est pas la gestion.

```json
{
  "id": "0d7c2e3a-5f6a-4b7c-8d9e-1a2b3c4d5e6f",
  "kind": "client",
  "nom": "Martin",
  "prenom": "Claire",
  "dossierRef": "D-2026-042",
  "actif": true,
  "createdAt": "2026-12-02T09:00:00+00:00",
  "updatedAt": "2026-12-02T09:00:00+00:00"
}
```

(le payload du manager porte en plus `"notes": "…"` — 9 clés.)

| Code | Body (`{"detail": …}`) |
|------|------------------------|
| `403` | « Rôle insuffisant. Requis: {seuil}, Actuel: {rôle} » (byte-exact hub-client — seuil courant `persons_lookup`) |
| `404` | « Personne introuvable » |

#### Supprimer une fiche (dure)

```http
DELETE /api/persons/{id}
```

**Rôle minimum** : seuil runtime `persons_crud` (défaut `manager`) — suppression dure, REFUSÉE si des documents
sont rattachés (désactivation recommandée sinon).

**Réponse** `204 No Content` — fiche supprimée (aucun document rattaché) ;
**les suggestions `identity` dont les `matches` contenaient la fiche sont
purgées** (follow-ups reviews 02/12 : jamais de suggestion orpheline —
best-effort).

| Code | Body (`{"detail": …}`) |
|------|------------------------|
| `404` | « Personne introuvable » |
| `409` | « Impossible : N document(s) rattaché(s) à cette personne » |

#### Rechercher une identité (lookup)

```http
GET /api/persons/lookup?q=&kind=&limit=&actif=
```

**Rôle minimum** : seuil runtime `persons_lookup` (**défaut `user`** — abaissé
du manager historique par le design 2026-12-02 : la consultation est ouverte à
tout utilisateur habilité) — recherche LOCALE (alimente le champ de
recherche du formulaire d'upload) : ILIKE sur nom/prénom/dossier_ref, fiches
**actives** par défaut (follow-ups reviews 02/12 : `actif=false` liste les
**inactives uniquement** — la voie de réactivation), tri nom/prénom. Toujours
disponible (`degraded: false` constant — plus aucun repli réseau).

**Paramètres de requête**

| Paramètre | Type | Défaut | Description |
|-----------|------|--------|-------------|
| `q` | string | — | Requête (nom/prénom/dossier_ref) — **2 caractères minimum** (422 « Recherche trop courte (2 caractères minimum) » sinon) |
| `kind` | string | — | Filtre optionnel : `client` \| `salarie` (422 « Kind invalide : « client » ou « salarie » attendu, « {kind} » reçu » sinon) |
| `limit` | int | 15 | 1..50 — borné silencieusement (cap 50) |
| `actif` | bool | `true` | `true` (ou absent) = fiches **actives** seulement · `false` = fiches **inactives uniquement** (liste de réactivation) — suivi du toggle front « Afficher les inactives » |

**Réponse** `200 OK` — forme historique conservée (`degraded` + `results`,
clés camelCase épinglées) **plus `dossierRef`** ; les clés Philia sans colonne
locale sont à `null` (`extId` = id de la fiche locale) :

```json
{
  "degraded": false,
  "results": [
    {
      "kind": "client",
      "extId": "0d7c2e3a-5f6a-4b7c-8d9e-1a2b3c4d5e6f",
      "nom": "Martin",
      "prenom": "Claire",
      "ville": null,
      "dateNaissance": null,
      "telephone": null,
      "agencyId": null,
      "cachedAt": null,
      "dossierRef": "D-2026-042"
    }
  ]
}
```

**Erreurs possibles**

| Code | Body (`{"detail": …}`) |
|------|------------------------|
| `401` | Token manquant/invalide (byte-exact hub-client) |
| `403` | « Rôle insuffisant. Requis: {seuil}, Actuel: {rôle} » (byte-exact hub-client — `{seuil}` = valeur courante de `persons_lookup`, `user` par défaut) |
| `422` | « Recherche trop courte (2 caractères minimum) » · « Kind invalide : « client » ou « salarie » attendu, « {kind} » reçu » |
| `500` | Erreur DB (lecture) |

**Exemple avec cURL**

```bash
curl -H "Authorization: Bearer $USER_TOKEN" \
  "http://localhost:$API_PORT/api/persons/lookup?q=martin&kind=client&limit=15"
```

### Détail d'un document

```http
GET /api/documents/{id}
```

**Rôle minimum** : `user`

**Réponse** `200 OK` — `DocumentItem` + aperçu du texte extrait :

```json
{
  "…": "DocumentItem",
  "text_content": "CONTRAT DE TRAVAIL … (aperçu tronqué à 10 000 caractères)"
}
```

`text_content` est `null` tant que l'extraction n'a pas tourné ; le texte complet
reste en base (source de vérité) et dans l'index de recherche.

**Erreurs possibles**
- `404` : Document introuvable (ou soft-deleted)
- `403` : Domaine non habilité

### Chaîne de versions

```http
GET /api/documents/{id}/versions
```

**Rôle minimum** : `user` — remonte au root de la chaîne puis liste les descendants
actifs (cloisonnement appliqué), tri `created_at` ASC.

**Réponse** `200 OK`

```json
{
  "items": [ { "…": "DocumentItem (root d'abord, versions ensuite)" } ],
  "root_id": "uuid-du-root"
}
```

> **`root_id` est nullable (G11)** : l'id du root n'est renvoyé que s'il
> figure parmi les `items` **visibles** (filtrés domaine) — sinon `null`, pour
> ne jamais fuiter l'uuid d'un maillon hors des habilitations de l'appelant.
> Cas fail-closed (ceinture) : domaines résolus à vide → `{items: [], root_id: null}`
> sans même interroger la chaîne.

**Erreurs possibles** : `404` introuvable · `403` hors domaine.

### Télécharger

```http
GET /api/documents/{id}/download
```

**Rôle minimum** : `user` — stream (`Content-Type` = mime du document,
`Content-Disposition: attachment; filename="…"`, jamais de lecture complète en mémoire).

**Erreurs possibles** : `404` document ou fichier introuvable sur le volume ·
`403` « Domaine non habilité ».

### Modifier un document

```http
PUT /api/documents/{id}
```

**Rôle minimum** : seuil runtime `documents_edit` (**défaut `manager`**,
configurable par l'admin — cf. [Seuils de rôles](#seuils-de-rôles-runtime)) —
corps JSON, **tous les champs optionnels** :

| Champ | Sémantique |
|-------|------------|
| `titre` | absent = inchangé · `null`/`""` interdit vide (422). **Task 3 (IA v2)** : présent → `aiMetaSuggested` repasse à `false` (le front n'envoie que les champs réellement modifiés) |
| `date_debut`, `date_fin`, `notes`, `type_id` | absent = inchangé · `null` = remis à NULL · valeur = remplacement. dates présentes → `aiMetaSuggested` à `false` |
| `ext_kind` + `ext_id` | **Task 2 (design 2026-11-29)** : rattachement identité MODIFIABLE — absents = inchangé · les deux `null` = détachement (document général, CHECK tout-ou-rien) · les deux fournis = rattachement/changement, résolution SERVEUR LOCALE fail-closed (lecture `persons`, design 2026-12-02 — 422 « Identité inconnue » si id inconnu, 422 « Fiche désactivée » si la fiche est inactive — follow-ups reviews 02/12), snapshot `ext_nom`/`ext_prenom` rafraîchi + `ext_source='local'`. **Un seul des deux → 422 « ensemble »**. La cohérence `applies_to`/kind est re-validée sur le kind EFFECTIF : type existant devenu incohérent sans `type_id` fourni → 422 « Type incohérent avec la nouvelle identité — changez aussi le type ». **Task 4 (design 2026-12-02)** : tout rattachement POSÉ (NULL→Some ou changement) purge la suggestion `identity` du document (best-effort) |
| `metadata` | objet JSON **revalidé** (profondeur/clés/taille → 422) ; `null` remet à NULL. Présent **et différent** de la valeur stockée → `aiMetaSuggested` à `false` |
| `status` | 4 états (hors liste → 422 shape enum) |
| `retention_until` | date **future stricte** (aujourd'hui ou passé → 422 « retention_until doit être une date future ») ; `null` retire la prolongation |

> ~~Le rattachement identité n'est pas modifiable par PUT~~ **Task 2
> (design 2026-11-29)** : `ext_kind`/`ext_id` sont désormais des champs PUT
> (dual_option pair, fail-closed serveur). Tout changement d'identité (et
> de type) déclenche la réindexation Meili (`ext_id`/`ext_kind` indexés).

Un changement de `date_debut`/`date_fin`/`type_id` recalcule automatiquement
`retention_until` (formulaire canonique) — un PUT metadata/status seul n'écrase
jamais une prolongation manuelle.

**Réponse** `200 OK` : `DocumentItem` à jour (relecture JOIN).

**Erreurs possibles** : `403` document courant **ou** type cible hors domaine ·
`404` document/type introuvable · `422` date invalide, statut hors enum,
`retention_until` non future, metadata hostile, titre vide, type incohérent
avec le kind de l'identité (message historique « … ne s'applique pas aux
fiches {kind} » ou « Type incohérent avec la nouvelle identité — changez
aussi le type »), identité inconnue, `ext_kind`/`ext_id`
fournis seuls.

### Changer le statut

```http
PATCH /api/documents/{id}/status
```

**Rôle minimum** : seuil runtime `documents_edit` (**défaut `manager`** —
marquer actif/archivé = édition de document ; DELETE/analyze/reindex restent
manager fixes)

**Corps de la requête**
```json
{ "status": "archive" }
```

**Réponse** `200 OK` : `DocumentItem` à jour.
**Erreurs** : `422` hors des 4 états · `404` · `403`.

### Supprimer un document (soft delete)

```http
DELETE /api/documents/{id}
```

**Rôle minimum** : `manager` — `deleted_at=NOW()`, fichier conservé (purge RGPD par
le worker à échéance de `retention_until`) ; retrait de l'index de recherche best-effort.

**Réponse** `200 OK`
```json
{ "message": "Document supprimé" }
```

**Erreurs possibles** : `404` · `403`.

### Réindexer un document

```http
POST /api/documents/{id}/reindex
```

**Rôle minimum** : `manager` — repasse `search_status` à `pending` et re-planifie
l'extraction (utile après un `failed`).

**Réponse** `200 OK`
```json
{ "message": "Réindexation planifiée" }
```

**Erreurs possibles** : `404` · `403`.

### Détection IA manuelle

```http
POST /api/documents/{id}/analyze
```

**Rôle minimum** : `manager` — planifie le job IA adapté à l'état du document
(bouton « Détecter par l'IA » des actions) :

- document **sans type** → job `classify` : classification doc-ia, puis
  métadonnées + réindexation en cascade côté worker ;
- document **déjà typé** → job `meta` SEULEMENT : relance des métadonnées
  (titre/dates/champs du schéma, remplissage additif — les valeurs humaines
  ne sont jamais écrasées), le type n'est jamais remplacé.
- **job `identity` en plus** (design 2026-12-02, task 2) : enfilé AVANT le
  garde IA, quand `GED_IDENTITY_MATCH` est actif (défaut) et que le document
  n'est **pas déjà rattaché** (`ext_id` NULL) — le job se re-protège
  lui-même. C'est la voie de **ré-analyse du corpus existant** : chaque
  document déjà déposé peut être (re)scanné manuellement pour le
  rattachement aux identités locales, sans backfill automatique au boot.

**Garde service IA** : IA désactivée (`GED_AI_ENABLED`) ou doc-ia absent de la
découverte M2M → `409` immédiat, aucun job classify/meta planifié (le job
`identity` ci-dessus reste enfilé — il ne dépend pas de doc-ia). Le message
du 409 reflète ce qui a effectivement été lancé (follow-ups reviews 02/12) :
quand un job `identity` a été enfilé (knob actif + document non rattaché),
« Service IA désactivé — **rattachement local planifié si applicable** » ;
sinon (document déjà rattaché ou knob off) le wording historique
« Service IA désactivé — **aucun document analysé** » reste exact.

**Réponse** `200 OK`
```json
{ "message": "Détection IA planifiée", "mode": "classify" }
```
(`mode`: `"classify"` | `"meta"`, message `"Analyse des métadonnées IA
planifiée"` en mode `meta`.)

**Erreurs possibles** : `404` · `403` · `409`.

### Suggestions IA d'un document

```http
GET /api/documents/{id}/suggestions
```

**Rôle minimum** : `user` — toutes les suggestions IA du document (tous kinds
confondus), triées `created_at` DESC (la plus récente d'abord). La carte UI
identité s'en sert (design 2026-12-02 : aucune route ne lisait `ai_suggestions`).

**Réponse** `200 OK` : tableau nu — vide si aucune suggestion.

```json
[
  {
    "kind": "identity",
    "result": { "candidate": { "nom": "Lefevre", "prenom": "Julien" } },
    "createdAt": "2026-12-02T10:30:00+00:00"
  }
]
```

> `result` est le JSON posé par le job IA : identités détectées UNIQUEMENT
> (RGPD — jamais de contenu du document). `kind: "identity"` porte soit
> `{matches:[…]}` (homonymes — l'humain choisit), soit `{candidate:{nom,
> prenom}}` (identité inconnue détectée par doc-ia — l'UI propose « Créer »,
> confirmation humaine obligatoire).

**Erreurs possibles** : `404` document introuvable/supprimé · `403` hors
domaine (miroir détail/download).

```http
DELETE /api/documents/{id}/suggestions/{kind}
```

**Rôle minimum** : `manager` — « Ignorer » une suggestion : supprime la ligne
`ai_suggestions` (document, kind). `kind` ∈ `classify` | `meta` | `identity`
(422 « Kind invalide : classify, meta ou identity attendu » sinon).

**Réponse** `204 No Content` (corps vide).

**Erreurs possibles** : `404` document introuvable **ou** aucune suggestion de
ce kind · `403` hors domaine · `422` kind hors enum.

> **Purge au rattachement** : un PUT qui **pose** une identité (`ext_kind`+
> `ext_id` fournis — NULL→Some ou changement) supprime la suggestion
> `identity` du document (best-effort — Review Focus 4 : jamais de suggestion
> fantôme après un choix tranché). Un détachement (`ext_*` à `null`) ne purge
> pas.

### Échéances de contrats

```http
GET /api/deadlines?days=30
```

**Rôle minimum** : `user` — documents avec `date_fin` dans la fenêtre (bornes
**incluses**, dépassées comprises — regroupement « expirés » côté UI). `days` :
1..365, hors bornes ou non numérique → défaut 30. Cloisonnement domaine appliqué.

**Réponse** `200 OK` : tableau nu de `DocumentItem` trié `date_fin` ASC.

### Types de documents

```http
GET /api/document-types
```

**Rôle minimum** : `user` — tableau nu trié `actif DESC, lower(libelle) ASC, code ASC`
(actifs d'abord pour les sélecteurs d'upload, puis ordre alphabétique de libellé ;
`sort_order` reste exposé mais n'ordonne plus la liste — design
2026-11-30-refonte-vues-ged) :

```json
[
  {
    "id": "e5f6a7b8-…",
    "code": "contrat",
    "libelle": "Contrat",
    "applies_to": "both",
    "sort_order": 10,
    "actif": true,
    "domain": "both",
    "retention_years": 5,
    "meta_schema": [
      { "key": "numero", "label": "Numéro de facture", "kind": "text" }
    ]
  }
]
```

> Les colonnes v2 `domain` et `retention_years` sont **exposées** en lecture
> (classification visible, cloisonnement appliqué serveur ; durée visible aussi
> via `retention_until` des documents). **`meta_schema`** (Task 1, design
> 2026-11-29-ged-corrections-ia-liste) : champs de métadonnées SUGGÉRÉS du
> type — tableau `[{key (≤64 car.), label, kind ∈ text|number|date}]` ;
> `null` = aucun. Préremplit l'éditeur de métadonnées et alimente le job
> IA `meta`.

```http
POST /api/document-types
```

**Rôle minimum** : `admin` — corps JSON (`code`, `libelle`, `applies_to` requis ;
`sort_order` optionnel) + champs v2 **acceptés dès le POST (G16, miroir PUT)** :

> **Format du `code`** (BUG-01) : `^[A-Za-z0-9][A-Za-z0-9-]{0,63}$` — lettres/chiffres
> ASCII + tirets, 1ᵉʳ caractère alphanumérique, 64 max. Le code alimente le chemin de
> stockage (`{kind}/{ext_id}/{type_code}/{YYYY}/{MM}`) : un code hors format est refusé
> en `422 string_pattern_mismatch` au POST **et** au PUT (sinon le type serait créable
> mais ses uploads échoueraient en 422 « Chemin hors du répertoire de stockage »).

| Champ | Sémantique |
|-------|------------|
| `domain` | absent → `'both'` (comportement v1) · valeur ∈ `rh` \| `medicosocial` \| `both` (422 « Domaine invalide » sinon) |
| `retention_years` | absent ou `null` → NULL (jamais purgée automatiquement) · valeur = 1..100 (422 « retention_years doit être entre 1 et 100 » sinon) |
| `meta_schema` (Task 1, design 2026-11-29) | absent → NULL (aucun champ suggéré) · `null` → NULL · tableau `[{key ≤64, label non vide, kind ∈ text\|number\|date}]` — clé dupliquée/vide/kind invalide → 422 « meta_schema invalide … » |

**Réponse** `201 Created` : type créé (`domain`/`retention_years`/`meta_schema` exposés).

```http
PUT /api/document-types/{id}
```

**Rôle minimum** : `admin` — corps JSON (`code`, `libelle`, `applies_to` requis ;
`sort_order` optionnel) + champs v2 :

| Champ | Sémantique |
|-------|------------|
| `domain` | absent = inchangé · valeur ∈ `rh` \| `medicosocial` \| `both` (422 « Domaine invalide : rh, medicosocial ou both attendu » sinon) |
| `retention_years` | absent = inchangé · `null` = jamais purgée automatiquement · valeur = 1..100 (sinon 422 « retention_years doit être entre 1 et 100 ») |

> Un changement de `retention_years` recalcule `retention_until` de **tous** les
> documents du type.

**Réponse** `200 OK` : type à jour.
**Erreurs** : `404` « Type introuvable » · `422` code/libellé vide, code hors format
(`string_pattern_mismatch`, cf. BUG-01 au POST), `applies_to`
hors enum (« Input should be 'client', 'salarie' or 'both' »), « Code déjà utilisé »,
`retention_years` hors bornes.

### Documents sans type & `type_ids` par fichier

> Type de document **optionnel** (2026-11-29) : un document peut exister sans
> aucun type (document « général »).

**Dépôt** — `POST /api/documents` :

| Champ | Sémantique |
|-------|------------|
| `type_id` | type unique pour TOUT le lot (historique) · absent = documents sans type |
| `type_ids` | tableau JSON `[string\|null]` **aligné sur l'ordre des parties `files`** : type par fichier, `null` = fichier sans type · **prioritaire** sur `type_id` · longueur ≠ nombre de fichiers → 422 « autant d'entrées » · JSON invalide → 422 « type_ids invalide » |

**Filtre `sans_type`** — `GET /api/documents?sans_type=true` comme
`GET /api/documents/search?sans_type=true` : **seul `true` filtre** (toute
autre valeur ou absence du paramètre = aucun filtre).

**Document sans type** :

- `type_id`, `type_code`, `type_libelle` remontent `null` ;
- **visible par tous** — aucun cloisonnement domaine ne s'applique, y compris
  à un user SANS aucune habilitation (accès direct par id) ;
- `retention_until` reste `null` : jamais purgé automatiquement.

**Édition** — `PUT /api/documents/{id}` : `type_id` absent = inchangé ·
`null` = efface le type · valeur = change. Un changement de type (modification
OU vidage) **déclenche la réindexation de recherche** : `search_status`
repasse à `pending` avec enqueue d'un job extract (miroir
`POST /api/documents/{id}/reindex` — sans cela le `type_code` indexé dans
Meili resterait stale : doc vidé invisible du filtre `sans_type=true` en mode
recherche, déplacement rh↔medicosocial non cloisonné côté recherche).

> **Écart assumé** : l'API n'exige pas `actif=true` sur le type fourni au
> dépôt/PUT (un type désactivé reste accepté côté serveur) — l'UI filtre les
> types actifs dans ses sélecteurs.

### Partage externe (FileTransfert)

Partage M2M d'un document vers le flux FileTransfert `ged-share` (dépendance
déclarée `backend/depends.yaml`) — cloisonnement domaine appliqué.

```http
POST /api/documents/{id}/share-ft      # manager
GET  /api/ft-shares?document_id=…      # user (historique, récents d'abord)
GET  /api/ft-shares/{share_id}/refresh # manager (suivi du transfert)
GET  /api/ft/flux                      # manager (proxy liste des flux FT)
```

**POST body** : `{"destination_label": "Dépôt NAS ONA"}` → `201`

```json
{ "share_id": "…", "transfer_id": "…", "status": "queued" }
```

**GET /api/ft-shares** → tableau nu :

```json
[
  {
    "id": "…",
    "document_id": "…",
    "destination_label": "Dépôt NAS ONA",
    "transfer_id": "…",
    "status": "queued",
    "shared_by": "j.dupont",
    "created_at": "2026-11-22T10:30:00+00:00"
  }
]
```

**GET /api/ft-shares/{share_id}/refresh** → `200 { "share_id": "…", "status": "sent" }`
(`status` ∈ `queued` \| `sending` \| `sent` \| `dead`, valeur FT).

**Erreurs communes** : `404` document/share introuvable · `403` hors domaine ·
`503` « FileTransfert injoignable » (découverte, token, réseau ou 4xx/5xx FT —
**aucune ligne écrite** sur le push, pas de share orpheline).

### Seuils de rôles (runtime)

Quatre opérations sont gated par des **seuils de rôles configurables en base**
(migration 018 `role_thresholds`, design 2026-12-02-fiche-personne) : l'admin
les ajuste depuis l'UI des Paramètres et l'effet est **immédiat, sans
redémarrage** (lecture DB par requête, sans cache). La hiérarchie hub-client
reste la base : un rôle ≥ seuil passe (`viewer` < `user` < `manager` <
`admin`). **Bypass** (follow-ups reviews 02/12, miroir du cloisonnement
domaine) : un token **service account** (M2M inter-apps) ou un rôle app
`admin` traverse les seuils — ils gouvernent les humains, pas les services.

| Clé | Opération | Défaut seedé |
|-----|-----------|--------------|
| `persons_lookup` | `GET /api/persons/lookup` (recherche d'identités) | `user` |
| `documents_upload` | `POST /api/documents` (dépôt) | `user` |
| `documents_edit` | `PUT /api/documents/{id}` + `PATCH …/status` (édition, rattachement, statut) | `manager` |
| `persons_crud` | `POST/PUT/DELETE /api/persons` (+ visibilité des `notes` de la fiche) | `manager` |

Hors périmètre (jamais abaissables) : DELETE document, analyze, reindex,
partage FT — gates `manager` fixes. Le cloisonnement domaine (habilitations
rh/medicosocial) reste **systématique** quel que soit le seuil : un déposant
aux habilitations vides ne peut rien déposer (`403 « Domaine non habilité »`,
même sans type).

#### Lire les seuils (authentifié)

```http
GET /api/thresholds
```

**Rôle minimum** : `user` (lecture seule, pour le front) → valeurs effectives :

```json
{
  "persons_lookup": "user",
  "documents_upload": "user",
  "documents_edit": "manager",
  "persons_crud": "manager"
}
```

#### Lister les seuils (admin)

```http
GET /api/admin/thresholds
```

**Rôle minimum** : `admin` → les 4 seuils avec valeur effective, défaut et
libellé :

```json
[
  { "key": "persons_lookup", "min_role": "user", "default": "user", "description": "Recherche d'identités (lookup) — consultation des fiches" },
  { "key": "documents_upload", "min_role": "user", "default": "user", "description": "Dépôt de documents (upload)" },
  { "key": "documents_edit", "min_role": "manager", "default": "manager", "description": "Édition d'un document (PUT, rattachement, statut)" },
  { "key": "persons_crud", "min_role": "manager", "default": "manager", "description": "Gestion des fiches personnes (créer, modifier, supprimer)" }
]
```

#### Modifier un seuil (admin)

```http
PUT /api/admin/thresholds/{key}
```

**Rôle minimum** : `admin` — corps `{"min_role": "user"}` → `200 {"key":
"persons_lookup", "min_role": "user"}`, appliqué immédiatement.

| Code | Body (`{"detail": …}`) |
|------|------------------------|
| `403` | « Rôle insuffisant. Requis: admin, Actuel: {rôle} » (byte-exact hub-client) |
| `404` | « Seuil inconnu » (clé hors des 4 épinglées) |
| `422` | « Rôle invalide : viewer, user, manager ou admin attendu » |

### Administration

```http
GET    /api/admin/domains                # liste des habilitations (ADMIN)
POST   /api/admin/domains                # créer une habilitation (ADMIN)
DELETE /api/admin/domains/{sub}/{domain} # retirer une habilitation (ADMIN)
GET    /api/admin/thresholds             # seuils de rôles + défauts (ADMIN)
PUT    /api/admin/thresholds/{key}       # modifier un seuil (ADMIN)
GET    /api/thresholds                   # seuils effectifs (user, lecture)
POST   /api/admin/search/reindex         # rebuild complet de l'index (ADMIN)
GET    /api/admin/purge-log              # journal des purges RGPD (ADMIN)
GET    /api/admin/ai/status              # statut du conteneur IA (ADMIN)
GET    /api/admin/ai/stats               # stats de classification IA (ADMIN)
```

**GET /api/admin/domains** → tableau nu trié `(sub, domain)` :

```json
[ { "sub": "j.dupont", "domain": "rh" }, { "sub": "m.robert", "domain": "medicosocial" } ]
```

**POST /api/admin/domains** — corps `{"sub": "j.dupont", "domain": "rh"}` → `201`

| Code | Body |
|------|------|
| `201` | `{ "sub": "j.dupont", "domain": "rh" }` |
| `409` | « Habilitation déjà présente » (doublon PK) |
| `422` | « Sub requis : identifiant utilisateur attendu » · « Domaine invalide : rh ou medicosocial attendu » |

**DELETE /api/admin/domains/{sub}/{domain}** → `200 {"message": "Habilitation retirée"}` ·
`404 « Habilitation introuvable »`.

**POST /api/admin/search/reindex** — réapplique les settings (facettes/filtres) puis
pousse **tous** les documents actifs par lots de 500 (texte tronqué à
`GED_TEXT_MAX_BYTES` comme le worker). → `200 {"message": "42 documents réindexés"}` ·
`500 « Recherche indisponible » / « Réindexation impossible »` (Meili HS — les
recherches restent en repli SQL dégradé).

**GET /api/admin/ai/status** — statut du conteneur IA (Ollama, réseau interne), sonde
best-effort sous 2 s : **jamais 500** (injoignable → 200 + `up:false`). `enabled=false`
→ réponse immédiate sans sonde. Tables consommées : aucune (lecture Ollama + config).

```json
{
  "enabled": true,
  "model": "qwen2.5:3b-instruct",
  "container": { "up": true, "latency_ms": 12 },
  "loaded": [
    { "name": "qwen2.5:3b-instruct", "size_vram_bytes": 2946822144, "expires_in_seconds": 1680 }
  ],
  "available": [
    { "name": "qwen2.5:3b-instruct", "size_bytes": 1929912432 },
    { "name": "qwen2.5vl:7b", "size_bytes": 6442450944 }
  ]
}
```

**GET /api/admin/ai/stats** — agrégats de classification (migration 008 `ai_events`).
**Tous les comptes portent sur les documents vivants uniquement**
(`deleted_at IS NULL`) ; `acceptance_rate` = accepted/(accepted+corrected),
`null` si aucune décision.

```json
{
  "documents": { "pending": 3, "untyped": 1, "total": 42 },
  "events": { "suggested": 23, "accepted": 17, "corrected": 3, "cleared": 1, "acceptance_rate": 0.85 },
  "by_type": [
    { "type_code": "facture", "suggested": 9, "accepted": 8, "corrected": 1 },
    { "type_code": "contrat", "suggested": 8, "accepted": 7, "corrected": 1 }
  ]
}
```

Événements tracés : `suggested` (worker, classification réussie), `accepted`
(PUT même type que suggéré), `corrected` (PUT autre type — code NOUVEAU tracé),
`cleared` (PUT vidage — code ANCIEN tracé). Un PUT sans `type_id` ne trace rien ;
l'écriture est best-effort (jamais bloquante).

**GET /api/admin/purge-log** — `?page=1&page_size=20` (cap 100) :

```json
{
  "items": [
    {
      "id": "…",
      "document_id": "…",
      "titre": "Justificatif 2024",
      "filename": "justif.pdf",
      "sha256": "…",
      "retention_until": "2027-01-15",
      "purged_at": "2027-01-15T03:00:00+00:00",
      "details": { "reason": "retention_expired" }
    }
  ],
  "total": 3,
  "page": 1,
  "page_size": 20
}
```

(`stored_path` volontairement absent du journal — la ligne documents a disparu ;
`person_id` n'y figure plus depuis la suppression des fiches — la purge
journalise des documents, pas des fiches.)

### Codes d'erreur GED v2

| Code | Signification |
|------|---------------|
| `401` | Token manquant/invalide (byte-exact hub-client) |
| `403` | Rôle insuffisant (byte-exact hub-client) **ou** « Domaine non habilité » (cloisonnement) |
| `404` | Document / type / share introuvable (soft-deleted inclus) |
| `409` | Dédoublonnage SHA-256 (`existing_document_id`), habilitation déjà présente, type utilisé par des documents |
| `422` | Validation : dates, metadata hostile, statut hors enum, `retention_until` non future, cohérence type/kind de l'identité, rattachement `ext_kind`/`ext_id` (ensemble ou résolution serveur échouée), parent/versioning, JSON `meta` invalide, lookup (`q` trop courte, `kind` invalide) |
| `500` | Erreur serveur (Meili HS sur les routes ADMIN de recherche uniquement — `/search` utilisateur bascule en `degraded`) |
| `503` | FileTransfert injoignable (partage) — la résolution d'identité est LOCALE : jamais de 503 pour rattacher un document (design 2026-12-02, sortie de proxy-metier) |

**Exemples avec cURL**

```bash
# Recherche à facettes (utilisateur habilité RH)
curl -H "Authorization: Bearer $TOKEN" \
  "http://localhost:$API_PORT/api/documents/search?q=contrat&domain=rh&page=1"

# Documents d'une identité externe (liste + recherche)
curl -H "Authorization: Bearer $TOKEN" \
  "http://localhost:$API_PORT/api/documents?ext_kind=client&ext_id=0d7c2e3a-5f6a-4b7c-8d9e-1a2b3c4d5e6f"
curl -H "Authorization: Bearer $TOKEN" \
  "http://localhost:$API_PORT/api/documents/search?ext_kind=client"

# Liste keyset : page 1 puis page suivante via le cursor (has_more=false = fin)
curl -H "Authorization: Bearer $TOKEN" \
  "http://localhost:$API_PORT/api/documents?page_size=20"
curl -H "Authorization: Bearer $TOKEN" \
  "http://localhost:$API_PORT/api/documents?page_size=20&cursor=$NEXT_CURSOR"

# Recherche d'identités locales (seuil persons_lookup, défaut user ;
# `actif=false` liste les fiches désactivées — réactivation via PUT actif:true)
curl -H "Authorization: Bearer $MANAGER_TOKEN" \
  "http://localhost:$API_PORT/api/persons/lookup?q=martin&kind=client"

# Filtrage metadata (containment JSONB)
curl -H "Authorization: Bearer $TOKEN" \
  "http://localhost:$API_PORT/api/documents?meta=%7B%22numero%22%3A%22C-2026-042%22%7D"

# Prolonger la rétention (date future stricte)
curl -X PUT http://localhost:$API_PORT/api/documents/$ID \
  -H "Authorization: Bearer $MANAGER_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"retention_until": "2032-01-01"}'

# Déposer un avenant (version chaînée)
curl -X POST "http://localhost:$API_PORT/api/documents" \ \
  -H "Authorization: Bearer $MANAGER_TOKEN" \
  -F "files=@avenant_v2.pdf" -F "type_id=$AVENANT_ID" \
  -F "parent_document_id=$CONTRAT_ID"
```

---

## 🔍 Découverte des Services

Endpoints pour découvrir les services partagés dans l'écosystème Hub.

### Découverte des Services (utilisateur)

```http
GET /api/apps/discover
```

**Authentification** : Requise (tout utilisateur authentifié)

Découvre les services partagés (IS_SHARED=true) disponibles via le Hub.
Cet endpoint permet aux utilisateurs authentifiés de voir les services
disponibles dans l'écosystème, utile pour construire des intégrations
ou afficher les services disponibles dans le frontend.

Les résultats sont mis en cache pendant 60 secondes.

**Paramètres de requête**

| Paramètre | Type | Défaut | Description |
|-----------|------|--------|-------------|
| `force_refresh` | boolean | false | Force le rafraîchissement du cache |

**Réponse** `200 OK`
```json
{
  "count": 2,
  "services": [
    {
      "slug": "inventaire-app",
      "name": "Application Inventaire",
      "description": "Gestion de l'inventaire",
      "api_url": "http://192.168.1.100:9045",
      "frontend_url": "http://192.168.1.100:7676",
      "version": "1.2.0",
      "status": "online",
      "is_healthy": true
    },
    {
      "slug": "commandes-app",
      "name": "Application Commandes",
      "description": "Gestion des commandes",
      "api_url": "http://192.168.1.101:9045",
      "frontend_url": "http://192.168.1.101:7676",
      "version": "2.0.1",
      "status": "online",
      "is_healthy": true
    }
  ],
  "cached_at": "2026-01-05T14:30:00.000000"
}
```

**Erreurs possibles**

| Code | Description |
|------|-------------|
| `401` | Token invalide ou absent |
| `503` | Hub non accessible |

---

### Health Check Détaillé

```http
GET /api/health/detailed
```

**Authentification** : Non requise

Retourne des informations détaillées sur l'état de l'application,
incluant la connexion au Hub et les services découverts.

**Réponse** `200 OK`
```json
{
  "status": "healthy",
  "app": {
    "slug": "myapp",
    "name": "Mon Application",
    "version": "1.6.0"
  },
  "timestamp": "2026-01-05T14:30:00.000000",
  "uptime_seconds": 3600.5,
  "hub": {
    "connected": true,
    "can_authenticate": true,
    "api_url": "http://192.168.1.1:8000"
  },
  "services": {
    "discovered_count": 2,
    "cache_age_seconds": 45.2,
    "services": [
      {"slug": "inventaire-app", "status": "online", "is_healthy": true},
      {"slug": "commandes-app", "status": "online", "is_healthy": true}
    ]
  },
  "config": {
    "is_shared": false,
    "debug": false
  }
}
```

---

### Sondes de dépendances (`/api/health/deps`)

```http
GET /api/health/deps
```

**Authentification** : Non requise (convention socle `/api/health*` — un
superviseur externe, un cron ou un healthcheck s'y branche sans token).

Sonde PostgreSQL (`SELECT 1`) et Meilisearch (`GET /health`), sous timeout
2 s chacune. **Répond toujours `200`** avec `status: degraded` dès qu'UNE
dépendance est `down` — une panne de l'index de recherche (jusqu'ici
masquée côté utilisateur par le repli SQL `degraded: true`) devient
visible côté supervision.

**Réponse** `200 OK`
```json
{
  "status": "healthy",
  "app": "ged-am",
  "timestamp": "2026-11-23T14:30:00+00:00",
  "checks": {
    "postgres":    { "status": "up", "latency_ms": 1 },
    "meilisearch": { "status": "up", "latency_ms": 3 }
  }
}
```

> `degraded` + `meilisearch: "down"` : la recherche répond en repli SQL
> (`/api/documents/search` → `"degraded": true`, facettes vides) —
> l'ingestion (`text_content`) reste en base, un rebuild admin
> (`POST /api/admin/search/reindex`) resynchronisera au retour de Meili.

---

## 🤖 Machine-to-Machine (M2M)

Endpoints pour la communication inter-services.

### Statut M2M

```http
GET /api/m2m/status
```

**Authentification** : Non requise

**Réponse** `200 OK`
```json
{
  "registered": true,
  "client_id": "myapp-client-id",
  "can_get_token": true,
  "token_preview": "eyJhbGciOiJSUzI1NiJ9.EXEMPLE.PAYLOAD.EXEMPLE.SIGNATURE",
  "error": null
}
```

---

### Test d'Appel M2M

```http
POST /api/m2m/test-call
```

**Rôle requis** : `admin`

**Paramètres de requête**

| Paramètre | Type | Description |
|-----------|------|-------------|
| `target_url` | string | URL à appeler avec le token M2M |

**Réponse** `200 OK`
```json
{
  "success": true,
  "status_code": 200,
  "response": { ... }
}
```

---

### Découverte des Services Partagés

```http
GET /api/m2m/discover
```

**Rôle requis** : `admin`

Découvre dynamiquement tous les services partagés (IS_SHARED=true) via le Hub.
Utilise l'endpoint `GET /api/apps/discover` du Hub qui retourne les services avec leur `api_url`.

Les résultats sont mis en cache pendant 60 secondes pour optimiser les performances.

**Paramètres de requête**

| Paramètre | Type | Défaut | Description |
|-----------|------|--------|-------------|
| `force_refresh` | boolean | false | Force le rafraîchissement du cache |

**Réponse** `200 OK`
```json
{
  "count": 2,
  "services": [
    {
      "slug": "inventaire-app",
      "name": "Application Inventaire",
      "description": "Gestion de l'inventaire",
      "ip": "192.168.1.100",
      "api_url": "http://192.168.1.100:9045",
      "api_port": 9045,
      "frontend_url": "http://192.168.1.100:7676",
      "frontend_port": 7676,
      "version": "1.2.0",
      "registered_at": "2026-01-01T10:00:00",
      "last_seen": "2026-01-05T14:25:00",
      "status": "online",
      "is_healthy": true,
      "is_shared": true
    },
    {
      "slug": "commandes-app",
      "name": "Application Commandes",
      "description": "Gestion des commandes",
      "ip": "192.168.1.101",
      "api_url": "http://192.168.1.101:9045",
      "api_port": 9045,
      "frontend_url": "http://192.168.1.101:7676",
      "frontend_port": 7676,
      "version": "2.0.1",
      "registered_at": "2026-01-02T08:30:00",
      "last_seen": "2026-01-05T14:28:00",
      "status": "online",
      "is_healthy": true,
      "is_shared": true
    }
  ],
  "cached_at": "2026-01-05T14:30:00.000000"
}
```

**Erreurs possibles**

| Code | Description |
|------|-------------|
| `401` | Token invalide |
| `403` | Rôle admin requis |
| `503` | Hub non accessible |

---

### Appel d'un Service Découvert

```http
POST /api/m2m/call/{service_slug}
```

**Rôle requis** : `admin`

Appelle un service découvert via le système M2M. L'api_url est récupérée dynamiquement 
via la découverte de services, et le header `X-Slug` est automatiquement ajouté pour 
identifier le service cible.

**Paramètres de chemin**

| Paramètre | Type | Description |
|-----------|------|-------------|
| `service_slug` | string | Identifiant unique du service cible |

**Paramètres de requête**

| Paramètre | Type | Défaut | Description |
|-----------|------|--------|-------------|
| `endpoint` | string | *requis* | Endpoint à appeler sur le service (ex: `/api/items`) |
| `method` | string | "GET" | Méthode HTTP (GET, POST, PUT, DELETE) |

**Réponse** `200 OK`
```json
{
  "success": true,
  "service": {
    "slug": "inventaire-app",
    "api_url": "http://192.168.1.100:9045"
  },
  "endpoint": "/api/items",
  "method": "GET",
  "response": {
    "items": [...],
    "total": 42
  }
}
```

**Erreurs possibles**

| Code | Description |
|------|-------------|
| `401` | Token invalide |
| `403` | Rôle admin requis |
| `404` | Service non trouvé parmi les services partagés |
| `502` | Erreur lors de l'appel au service distant |

**Exemple avec cURL**

```bash
# Découvrir les services disponibles
curl -H "Authorization: Bearer $TOKEN" \
  "http://localhost:9045/api/m2m/discover"

# Appeler /api/items sur le service inventaire-app
curl -X POST -H "Authorization: Bearer $TOKEN" \
  "http://localhost:9045/api/m2m/call/inventaire-app?endpoint=/api/items&method=GET"
```

---

### Catalogue M2M (auto-introspection)

```http
GET /api/m2m/catalog
```

**Authentification** : Service Account (M2M) — `require_service_account()`

Retourne le catalogue complet des endpoints de cette application : paths, méthodes,
schémas de requête/réponse (résolus, sans `$ref`) et **niveau d'auth** de chaque
endpoint (`public`/`viewer`/`user`/`manager`/`service`/`admin`). Destiné à être
consommé par le Hub pour produire l'export global du parc.

**Réponse** `200 OK` (extrait) :
```json
{
  "slug": "mon-app",
  "name": "Mon Application",
  "introspection_source": "m2m-catalog",
  "endpoints": [
    {
      "path": "/api/m2m/sync",
      "method": "POST",
      "auth_level": "service",
      "request_body": {"required": true, "schema": {"type": "object", "...": "..."}},
      "responses": {"200": {"description": "ok"}}
    }
  ]
}
```

### Export global du catalogue (côté Hub)

```http
GET /api/apps/m2m-catalog/export
```

**Rôle requis** : `admin` (sur le Hub)

Agrège le catalogue M2M de toutes les apps partagées (`is_shared_service=true`) en un
**fichier JSON téléchargeable** (`m2m-catalog-YYYYMMDD.json`). Pour chaque app :
- essaie `GET <api_url>/api/m2m/catalog` (tagging fiable) ;
- sinon fallback `GET <api_url>/api/openapi.json` + heuristique (tagging approximatif).

Ce fichier est un **blueprint sans secret** : il sert à générer des fausses données
réalistes côté dev via une IA. Voir le design spec
`docs/superpowers/specs/2026-07-10-m2m-catalog-export-design.md`.

---

## 🧪 Tests des Services

Endpoints pour tester l'ensemble des services de l'application par rapport au Hub.

### Test complet de tous les services

```http
GET /api/tests/services
```

**Authentification requise** : Oui (tout utilisateur authentifié)

Exécute tous les tests et retourne un rapport détaillé :
- Connexion Hub
- Récupération X-Slug (role + user)
- Service M2M
- Flux SSE
- Système de backup

**Réponse** :
```json
{
  "timestamp": "2025-01-08T10:30:00.000000",
  "app_slug": "mon-app",
  "app_version": "1.0.0",
  "overall_success": true,
  "total_duration_ms": 1234.56,
  "tests": [
    {
      "name": "Hub Connection",
      "success": true,
      "duration_ms": 45.2,
      "message": "Connexion au Hub opérationnelle",
      "details": {
        "hub_url": "http://hub:9000",
        "hub_accessible": true,
        "app_registered": true,
        "credentials_valid": true
      }
    },
    {
      "name": "X-Slug Recovery",
      "success": true,
      "duration_ms": 1.2,
      "message": "Récupération X-Slug (role + user) fonctionnelle",
      "details": {
        "username": "john.doe",
        "app_slug": "mon-app",
        "app_role": "admin",
        "role_level": 4
      }
    }
    // ... autres tests
  ],
  "summary": {
    "total_tests": 5,
    "passed": 5,
    "failed": 0,
    "success_rate": "100.0%"
  }
}
```

### Tests individuels

#### Test de connexion au Hub

```http
GET /api/tests/hub-connection
```

Vérifie :
- Le Hub est accessible
- L'application est enregistrée
- Les credentials M2M sont valides

#### Test de récupération X-Slug

```http
GET /api/tests/slug-recovery
```

Vérifie :
- Le token contient l'identifiant utilisateur
- Le rôle pour cette application est défini
- Les informations globales sont présentes

#### Test du service M2M

```http
GET /api/tests/m2m
```

Vérifie :
- L'obtention d'un token M2M
- La découverte de services partagés
- La configuration des credentials

#### Test du flux SSE

```http
GET /api/tests/sse
```

Vérifie :
- L'endpoint SSE du Hub est accessible
- Le Content-Type est correct (`text/event-stream`)

#### Test du système de backup

```http
GET /api/tests/backup
```

Vérifie :
- L'application est enregistrée auprès du Hub
- L'endpoint backup du Hub est disponible
- Des données locales sont présentes

#### Envoi d'un message de test Hub

```http
POST /api/tests/messages/send
```

**Authentification requise** : Oui (admin uniquement)

Permet de valider l'integration Hub Messages avec le compte M2M de l'application.

Comportement :
- si `target_usernames` est vide ou absent, le message est envoye a l'utilisateur courant ;
- la route appelle `hub_client.send_user_message(...)` ;
- en cas d'erreur du Hub, la route retourne `502`.

**Exemple de payload** :
```json
{
  "target_usernames": ["alice", "bob"],
  "title": "Validation requise",
  "body": "Le dossier 1842 attend votre validation.",
  "priority": "warning",
  "action_url": "https://mon-app.exemple.fr/dossiers/1842",
  "action_label": "Ouvrir",
  "expires_at": "2026-04-30T18:00:00Z"
}
```

**Exemple de réponse** :
```json
{
  "message": "Message de test envoye avec succes",
  "sent_by": "admin",
  "target_usernames": ["alice", "bob"],
  "title": "Validation requise",
  "priority": "warning",
  "hub_response": {
    "status": "sent",
    "queued": 2
  }
}
```

### Démonstration SSE

```http
GET /api/tests/sse/demo
```

Retourne un flux SSE de démonstration avec des événements de test.
Utile pour vérifier la configuration SSE du client et du proxy.

**Headers de réponse** :
```http
Content-Type: text/event-stream
Cache-Control: no-cache
Connection: keep-alive
X-Accel-Buffering: no
```

**Exemple d'événements** :
```
data: {"type": "test_start", "message": "Démarrage des tests SSE"}

data: {"type": "test_progress", "message": "Test en cours...", "progress": 33}

data: {"type": "test_complete", "message": "Tests SSE terminés avec succès"}

data: {"type": "stream_end"}
```

---

## ❌ Codes d'Erreur

| Code | Signification |
|------|---------------|
| `400` | Bad Request - Données invalides |
| `401` | Unauthorized - Token manquant ou invalide |
| `403` | Forbidden - Permissions insuffisantes |
| `404` | Not Found - Ressource introuvable |
| `422` | Unprocessable Entity - Validation échouée |
| `500` | Internal Server Error - Erreur serveur |

### Format des erreurs

```json
{
  "detail": "Description de l'erreur"
}
```

Pour les erreurs de validation (422) :
```json
{
  "detail": [
    {
      "loc": ["body", "title"],
      "msg": "field required",
      "type": "value_error.missing"
    }
  ]
}
```

---

## 📝 Exemples avec cURL

### Authentification

```bash
# Obtenir la config (sans auth)
curl http://localhost:9045/api/config

# Accéder à un endpoint protégé
curl -H "Authorization: Bearer $TOKEN" http://localhost:9045/api/me
```

### CRUD Items

```bash
# Lister les items (page 2, 10 par page)
curl "http://localhost:9045/api/items?page=2&per_page=10"

# Créer un item
curl -X POST http://localhost:9045/api/items \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"title": "Mon Item", "description": "Test", "is_public": true}'

# Modifier un item
curl -X PUT http://localhost:9045/api/items/42 \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"title": "Nouveau titre"}'

# Supprimer un item
curl -X DELETE http://localhost:9045/api/items/42 \
  -H "Authorization: Bearer $TOKEN"
```

### Préférences

```bash
# Récupérer les préférences
curl -H "Authorization: Bearer $TOKEN" http://localhost:9045/api/preferences

# Modifier les préférences
curl -X PUT http://localhost:9045/api/preferences \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"theme": "dark", "items_per_page": 50}'
```

---

## 🔗 Ressources

- [FastAPI Documentation](https://fastapi.tiangolo.com/)
- [OpenAPI Specification](https://swagger.io/specification/)
- [JWT.io](https://jwt.io/) - Debugger de tokens JWT
