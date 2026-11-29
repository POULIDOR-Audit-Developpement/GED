# Design — Conteneur IA dédié, v1 classification automatique des types (ged-am)

Date : 2026-11-29 · Branche : `feat/ged-generalisation` (à recommencer en branche dédiée
`feat/ged-ia-v1` si préféré) · Statut : approuvé (utilisateur)

## Intention et pourquoi

La GED vient de généraliser son catalogue (14 types, type optionnel). La suite
logique, posée « vision à terme » dans le design du 2026-11-29, est la
**détection automatique du type** à l'ingestion. On la réalise en deux temps
sur **un seul conteneur d'inférence dédié** :

- **V1 (ce design)** : un modèle basique propose le type de chaque document
  **nouvealement déposé**, à partir du texte déjà extrait par l'OCR. Le type
  est **appliqué automatiquement** mais marqué `ai_suggested` jusqu'à
  modification humaine (décision utilisateur : « Auto + badge suggéré »).
- **V2 (futur, hors scope ici)** : un modèle vision plus puissant, tiré dans le
  **même** conteneur, pour extraire des métadonnées (dates, montants,
  émetteurs) sur les documents ciblés. La v1 doit rendre la v2 **additive** :
  nouveau modèle + nouveau job type, aucune restructuration.

Tout reste en local (RTX 3090 24 Go de l'hôte, actuellement inutilisée) :
**aucune donnée document ne quitte le serveur** — documents clients/salariés.

## Goals

- Conteneur `ai` dédié (Ollama), réseau interne compose, GPU réservé, modèles
  persistés dans un volume.
- Classification **best-effort** dans le worker d'ingestion, après extraction
  texte réussie ; catalogue filtré par cohérence `ext_kind` (miroir de
  `check_coherence`) et **revalidé côté worker** avant application.
- `documents.ai_suggested` : traçabilité du type posé par l'IA ; toute
  modification humaine du type fait tomber le flag.
- **Zéro impact quand désactivé** : `GED_AI_ENABLED=0` par défaut (déploiements
  sans GPU continuent tel quel) ; IA en panne → document reste sans type,
  ingestion jamais bloquée (miroir de la sémantique Meili `degraded`).

## Non-goals / anti-goals

- **V2 extraction de métadonnées** (VLM, job `meta`) : architecture prête, pas
  implémentée ici.
- Re-classification du corpus existant / action admin « re-classer » : pas en
  v1 (décision utilisateur : « Nouveaux dépôts »).
- Remplacement de tesseract par de l'OCR IA : tesseract reste la source texte.
- Résumé / Q&A / toute IA générative exposée à l'utilisateur : pas en v1.
- **Anti-goals** : exposer le conteneur IA (ports, proxy) ; appeler une API
  d'IA externe ; classification synchrone dans l'upload (latence + dépendance
  nouvelle sur le chemin critique du dépôt).

## Contraintes

- Backend Rust (axum + sqlx + PostgreSQL), worker existant : file `jobs`,
  claim par lease `SKIP LOCKED`, `process_extract` → `sync` Meili. Aucun
  changement au schéma de jobs en v1 (classification dans `process_extract`).
- Settings : pattern `GedSettings` (`settings.rs`, champs `ged_*` lus au boot,
  `from_env`/`from_map` pour tests).
- Hôte : `nvidia-container-toolkit` 1.20.2 installé, runtime Docker `nvidia`
  présent, GPU libre. Le compose durcit les services (`no-new-privileges`,
  `cap_drop: ALL`) — le conteneur IA suit, avec les caps strictement
  nécessaires validés en test réel.
- Tests : pas de GPU ni d'Ollama en test — le client IA est mocké par
  **wiremock** (pattern existant pour Meili, `GED_AI_URL` par test).
- Frontend : tokens HUBCSS uniquement, icônes Lucide (`hub-icon`), aucune
  valeur en dur, pas d'animation.

## Approches (décisions + rejetées)

1. **Serveur d'inférence = Ollama** (image officielle, API OpenAI-compatible,
   gestion/pull de modèles intégrée, GPU automatique). Rejetés : `vLLM`
   (ops nettement plus lourdes, intéressant seulement en batch haute densité)
   et `llama.cpp-server` (gestion manuelle des modèles, pas de pull).
2. **Signal v1 = texte OCR existant** (classification par un petit LLM
   instruct, français correct). Rejeté : petite passe vision dès la v1 —
   rendu image coûteux en worker et redondant avec le VLM de la v2.
3. **Intégration = dans le worker, en fin de `process_extract`** (le texte est
   en base, le job `sync` est enqueued après → Meili indexe directement le
   type appliqué, une seule passe). Rejetés : appel synchrone dans l'upload
   (anti-goal) ; service séparé qui scanne la table (duplique la file de jobs
   déjà là).
4. **Résultat = auto-appliqué + `ai_suggested`** (choix utilisateur) devant
   « suggestion à valider » (friction par document) et « proposition stockée
   à part » (deuxième source de vérité, UI plus lourde).
5. **Catalogue présenté au modèle = filtré** par `ext_kind` du document
   (`None`/général → seuls `applies_to='both'`) ; le worker **revalide** la
   réponse (code existe, actif, cohérent) avant toute écriture — le modèle
   ne fait jamais autorité.

## Le decided-how

- **Compose — service `ai`** : `ollama/ollama` (tag figé), **`profiles: ["ai"]`**
  *(arbitrage builder)* — opt-in par `COMPOSE_PROFILES=ai` dans le `.env` :
  aucun déploiement du parc sans GPU n'instancie le conteneur (`make up`
  inchangé, zéro création sans profil) ; activation = `COMPOSE_PROFILES=ai`
  + `GED_AI_ENABLED=1`. `container_name` `${APP_SLUG}-ai`, volume nommé
  `${APP_SLUG}-ollama-data` (`/root/.ollama`), env **`OLLAMA_KEEP_ALIVE=30m`**
  *(arbitrage builder : modèle maintenu chargé — pas de cold-start timeout
  après idle)*, **aucun `ports`** (réseau interne `app-network`), healthcheck
  `ollama list`, réservation GPU (`deploy.resources.reservations.devices` :
  driver `nvidia`, count `all`, capabilities `[gpu]`), limite mémoire CPU
  (8G), durcissement miroir des autres services. Modèle par défaut chargé
  via `make ai-pull` (`docker compose exec ai ollama pull $GED_AI_MODEL`) —
  documenté README ; le volume le persiste (aucun pull au boot).
- **Settings** (`GedSettings` + `.env.example` + compose api & worker) :
  - `GED_AI_ENABLED` (défaut `0`, seul `"1"` active — miroir `ged_worker_enabled`)
  - `GED_AI_URL` (défaut `http://ai:11434`)
  - `GED_AI_MODEL` (défaut `qwen2.5:3b-instruct` — 3B, bon français, ~2 Go
    en Q4 ; ajustable sans rebuild)
  - `GED_AI_TIMEOUT_MS` (défaut `10000` — best-effort : timeout = pas de type)
  - `GED_AI_MAX_TEXT_BYTES` (défaut `4000` — extrait de texte envoyé au
    modèle : début du document, suffisant pour la classification)
- **Migration 007** `007_ai_suggested.sql` (additive, idempotente) :
  `ALTER TABLE documents ADD COLUMN IF NOT EXISTS ai_suggested BOOLEAN NOT NULL DEFAULT FALSE;`
- **Worker** (`worker.rs::process_extract`, branche `ExtractOutcome::Text`
  uniquement — un doc `skipped` (pas de texte) reste sans type) : après le
  `UPDATE text_content` et **avant** l'enqueue du `sync` :
  1. si `ged_ai_enabled` ET **première extraction** (`text_content IS NULL`
     avant l'extraction — le SELECT initial du job est étendu) ET document
     **sans type** (`type_id IS NULL`) → `classify_document(...)`.
     *(Ruling — garde première-extraction :)* les réindex PUT passent aussi
     par `process_extract` (`enqueue_search_reindex` insère des jobs
     `extract`) — sans la garde, l'IA re-typerait un type qu'un humain vient
     de **vider**, et toute réindex admin deviendrait un « re-classer » de
     fait (non-goal v1). Conséquence assumée : un échec IA au premier passage
     laisse le document sans type (best-effort — typage manuel en 1 clic ;
     une action admin « re-classer » reste une piste v1.1, hors scope) ;
  2. `classify_document` : charge le catalogue **actif complet** — filtré par
     `ext_kind` (miroir `check_coherence` : `None`/général → seuls `both`)
     mais **incluant les types à domaine `rh`/`medicosocial`** *(choix
     utilisateur « catalogue complet » : la visibilité suit le type
     correctement identifié ; un document sensible non reconnu resterait
     visible de tous en restant sans type — le risque à fermer est la fuite,
     pas le resserrement ; une erreur de domaine est corrigible par un admin
     tout-domaine)*, construit le prompt (liste `code — libelle` + consigne
     « réponds UNIQUEMENT `{"type_code": "..."}` » + extrait), appelle
     `POST {GED_AI_URL}/v1/chat/completions` (API OpenAI-compatible,
     température 0) ;
  3. parse strict (`{"type_code": String}`) ; code inconnu, incohérent ou
     JSON invalide → `warn!` + aucune écriture ;
  4. succès → `UPDATE documents SET type_id=$2, ai_suggested=TRUE,
     updated_at=NOW() WHERE id=$1 AND type_id IS NULL` (garde anti-course :
     n'écrase jamais un type posé entre-temps), **puis
     `recompute_for_document`** (documents.rs:109 — la même fonction que
     l'upload et le PUT) *(ruling builder : le typage IA déclenche les
     mêmes effets RGPD que le typage manuel — `retention_until` recalculé
     AVANT l'enqueue du `sync`, donc indexé Meili à jour ; sans lui, tout
     document typé par l'IA échapperait à la purge RGPD)* ;
  5. toute erreur IA (timeout, 5xx, connexion) → `warn!` + job terminé
     normalement : **l'IA ne fait jamais échouer l'ingestion**.
- **API lecture/édition** :
  - `DocumentRow`/`SELECT_DOCUMENT` : + `ai_suggested` ; réponses 201/GET/PUT
    l'exposent (booléen) ; `meili_doc_json` inchangé en v1 (aucun filtre IA
    côté recherche).
  - `update_document` : si `input.type_id` présent (changement OU vidage) →
    `ai_suggested = FALSE` ; absent → inchangé (sémantique `dual_option`
    existante préservée).
- **Frontend** : `DocumentsTable` — quand `doc.ai_suggested` et type présent,
  icône Lucide `Bot` (14px, `hub-icon`) à côté du libellé du badge type,
  `title="Type proposé par l'IA — modifiez le type pour valider"`. Le flag
  tombe naturellement à la première modification du type via
  `DocumentEditDialog` (PUT). Badge « Sans type » inchangé.
- **README / docs** : section « Classification IA (v1) » — activation
  (`GED_AI_ENABLED=1`), `make ai-pull`, résolution de panne (conteneur `ai`
  down = documents sans type, aucun blocage), note confidentialité (100 %
  local). `docs/API.md` : champ `ai_suggested`.

## Laissé au builder

- Prompt exact (français, zéro/few-shot) et struct serde de la réponse ;
  choix définitif du modèle par défaut (taille disque/VRAM à valider au pull).
- Markup précis du badge (conventions `.ged-*`/`.hub-*` existantes dans
  `DocumentsTable`), icône finale (Bot vs Sparkles).
- Caps exacts du conteneur IA (démarrer avec `cap_drop: ALL` +
  `no-new-privileges`, ajouter le minimum si l'accès GPU l'exige — valider au
  premier boot réel).
- Tests wiremock : happy path (type posé + flag + `retention_until`
  recalculé), timeout/500 (job OK, sans type), JSON invalide/code incohérent
  (aucune écriture), catalogue filtré `ext_kind` (assert sur le corps
  capturé), doc déjà typé (aucun appel IA), **réindex après PUT vidage
  (`text_content` déjà présent) → aucun appel IA** (garde
  première-extraction), **type à domaine posé (visibilité suit)**, PUT type
  → flag tombant, PUT sans `type_id` → flag inchangé.
- Vérification finale : cycle `verify-feature` + checklist manuelle
  (dépôt sans type avec IA active → badge suggéré ; IA coupée → sans type,
  ingestion OK ; édition du type → flag disparu).
