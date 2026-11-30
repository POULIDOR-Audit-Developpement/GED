# Design — Branchement de ged-am sur doc-ia (migration du moteur IA)

- **Date** : 2026-11-30
- **Statut** : design issu d'une session de brainstorming — deux décisions validées par l'utilisateur (moteur + stratégie de bascule), en attente d'approbation du document
- **Auteur** : Jellycode
- **Projets concernés** : `doc-ia` (upgrade v0.4.0) + `ged-am` (bascule, nettoyage moteur local)
- **Specs amont** : `docs/superpowers/specs/2026-11-23-doc-ia-design.md` (contrat doc-ia, inchangé) ; designs IA ged-am 2026-11-29/30 (comportement préservé, inchangé)

---

## 1. Intent et pourquoi

ged-am fait tourner depuis le 29/11 un moteur IA **embarqué** : un conteneur Ollama dédié (`qwen2.5vl:7b`, GPU RTX 3090 de l'hôte) appelé en direct par son worker. Parallèlement, le parc possède **doc-ia** (v0.3.3), service d'intelligence documentaire **partagé** conçu précisément pour cet usage (spec du 23/11) — déployé, healthy, mais **sans consommateur réel** : ged-am a pris le chemin de l'IA interne, et le branchement M2M prévu n'a jamais été exécuté.

**Décision du 30/11** : un seul service IA pour le parc. doc-ia devient le service **riche** (il récupère le modèle vision et le GPU aujourd'hui détenus par ged-am), et ged-am bascule dessus en **une release nette** (pas de double moteur transitoire).

Hypothèse d'intention (à corriger si faux) : mutualiser l'IA documentaire au niveau du parc — les autres apps (transmission, DIPEC, Contrat_travail_AM…) pourront consommer doc-ia via M2M sans rien embarquer, comme Gotenberg pour la conversion PDF.

## 2. Décisions cadrées (validées le 30/11/2026)

1. **Upgrader doc-ia d'abord** : baker `qwen2.5vl:7b` (vision, ~6 Go Q4_K_M) dans son image + overlay GPU, étendre le processeur pour la **vision systématique** — image 1ʳᵉ page jointe à chaque analyse de PDF/image, comportement ged-am actuel depuis v2.1 (détail §4.2). Le contrat API doc-ia est **inchangé**.
2. **Bascule nette** : ged-am supprime son moteur local (conteneur `ai`, client Ollama de `ai.rs`, settings associés) dans la même release que le branchement M2M. Pas de feature flag `GED_AI_PROVIDER`.
3. **Comportement ged-am préservé** : les deux jobs worker (`classify`, `meta`) restent, avec leurs gardes exactes (1ʳᵉ extraction, `type_id IS NULL`, best-effort absolu, human-in-the-loop, RGPD `recompute_for_document`). Seul le **client** change : Ollama direct → M2M doc-ia asynchrone (202 + polling).
4. **Le filet de sécurité de la bascule nette** : le dashboard IA existant (`ai_events`, taux d'acceptation/correction) mesure la qualité avant/après ; le rollback est un revert git + redeploy.
5. **Arbitrages du 30/11 (issues du builder check)** : vision **systématique** (parité exacte avec ged-am v2.1) ; quotas **reportés** au jalon v1.0 ; `ai_suggestions` stocke la réponse **sans le texte**, avec cascade RGPD sur le document.

## 3. Approches envisagées

| Approche | Verdict |
|---|---|
| **A. Bascule nette (1 release)** — **retenue** | Zéro code mort, anti-doublon immédiat, rollback git. Trade-off accepté : pas de comparaison A/B avant coupure, qualité mesurée a posteriori via `ai_events`. |
| B. Double moteur transitoire (`GED_AI_PROVIDER=local\|m2m`) | Rejetée par l'utilisateur : code temporaire, deux moteurs en prod, économie VRAM différée. |
| Brancher ged-am sur doc-ia tel quel (qwen3:1.7b texte-seul CPU) | Rejetée : régression vision (scans) et qualité probable. C'est pourquoi l'upgrade doc-ia précède le branchement. |
| Attendre le GPU déporté (v1.1 vision GLM-OCR) | Rejetée : branchement repoussé indéfiniment, ged-am garde son doublon entre-temps. |

## 4. Chantier doc-ia (release 0.4.0)

### 4.1 Modèle vision baked offline

- `Dockerfile.ollama` : bake **qwen2.5vl:7b Q4_K_M** (Apache 2.0) au build, sha256 vérifié, aucun pull au boot — **vigilance** : un modèle VL importé dans Ollama exige **deux blobs** (le GGUF **et** le projector `mmproj`) ; le Modelfile doit déclarer le PROJECTOR. Pattern ia-admin à étendre, pas copier tel quel.
- `DOCIA_MODEL` reste swappable par config sans changement de code ; nouveau défaut `qwen2.5vl:7b`.
- Overlay GPU `docker-compose.gpu.yml` (nvidia, pattern ia-admin). En CPU pur le modèle tourne mais lentement — le GPU est le mode cible.

### 4.2 Processeur : vision systématique (parité ged-am)

- **Arbitrage du 30/11** : l'image 1ʳᵉ page est jointe **à chaque analyse** de PDF/image — miroir exact de ged-am v2.1 (`worker.rs` `process_extract`, `extract_meta`), qui joint toujours texte + image ; le design 2026-11-29 fonde le 7B vision sur l'apport du layout, même sur PDF natifs riches en texte. Une politique « image seulement si texte insuffisant » serait moins chère mais changerait l'entrée du modèle en même temps que le moteur : la comparaison `ai_events` avant/après de la bascule serait biaisée.
- Refus client (4xx) sur l'appel multimodal → retry texte seul (miroir `ai.rs:152`).
- La garde « texte insuffisant → propositions vides + warning » reste le dernier filet (jamais d'invention sur un document illisible).

### 4.3 Exploitation

- Cold start GPU : premier appel = chargement du modèle (timeout LLM 180 s déjà généreux, `OLLAMA_KEEP_ALIVE` à caler).
- **Quota reporté** (arbitrage du 30/11) : doc-ia 0.3.3 n'a aucun rate limiter (la spec d'origine le place au jalon v1.0) — il ne fait **pas** partie du jalon 1. Au jalon 1, ged-am est le seul producteur (2 analyses/document) et maîtrise son propre rythme d'envoi ; le limiter par app sera cadré avant l'arrivée du 2ᵉ consommateur.
- Rétention 90 j et purge fichier après analyse : inchangées (posture RGPD ged-am préservée).

## 5. Chantier ged-am (bascule)

### 5.1 Dépendance M2M

- `backend/depends.yaml` : déclaration **doc-ia** (motif : analyse documentaire — classification + métadonnées) + instrumentation `report_sync` (skill `app-dependencies`).
- Client doc-ia dans `ai.rs` via `hub_client.call_discovered_service("doc-ia", …)` (pattern `proxy_metier.rs`, skill `hub-m2m-communication`).

### 5.2 Réécriture du client, pas des jobs

Les deux jobs worker restent enchaînés comme aujourd'hui (classify → meta si OK) — le timing Meili (type indexé en une passe) et toutes les gardes sont inchangés :

1. **`classify_document`** : lit `stored_path` + `ext_kind` → `POST /api/v1/analyses` (multipart file + profile : `categories` depuis `document_types` filtrées par cohérence `ext_kind`, `locale: "fra"`) → poll `GET /api/v1/analyses/{id}` (intervalle 2 s, patience totale = `GED_AI_TIMEOUT_MS`) → statut `done` : `classification[0].code` cherché dans le catalogue chargé (garde anti-hallucination existante côté ged-am conservée en **défense en profondeur**, doc-ia rejette déjà les codes hors liste) → `UPDATE … WHERE type_id IS NULL` + `ai_suggested` + `recompute_for_document` (RGPD).
2. **`extract_meta`** : même mécanique avec `profile.fields` = `{titre, date_debut, date_fin} + meta_schema` du type retenu → `fields` validés (dates ISO) → écritures gardées existantes + `ai_meta_keys`.
3. **Statuts** : `done` → traitement ci-dessus ; `skipped` (format non analysable) → comportement « aucun enrichissement » + `warn!` (miroir actuel) ; `error` → `warn!` + `false`, jamais bloquant. doc-ia gère ses propres retries internes (3×) — ged-am ne retry pas (un seul appel, best-effort).
4. **Résultat sans le texte** (arbitrage du 30/11) : **nouvelle** migration additive `012_ai_suggestions.sql` (la table n'existe pas à ce jour) — `document_id` FK **CASCADE** sur `documents` (miroir `ai_events` : disparaît au hard-delete RGPD du sweep), `result` JSONB = réponse doc-ia **amputée du champ `text`** (classification, fields, warnings, `confidence` auto-déclarée). Usage : debug + futur affichage de confiance ; jamais de contenu dérivé du document hors durée de vie RGPD.

### 5.3 Settings

- **Conservé** : `GED_AI_ENABLED` (interrupteur unique, défaut OFF) ; `GED_AI_TIMEOUT_MS` (sens élargi : patience totale du polling, défaut 60 s déjà en prod).
- **Supprimés** : `GED_AI_URL`, `GED_AI_MODEL`, `GED_AI_MAX_TEXT_BYTES` (deviennent des affaires doc-ia : `DOCIA_OLLAMA_URL`, `DOCIA_MODEL`, `DOCIA_TEXT_MAX_BYTES`).

### 5.4 Nettoyage compose / packaging

- Supprimer du `docker-compose.yml` : service `ai` (ollama/ollama:0.40.19, profil `ai`), volume `ollama_data`, env `GED_AI_URL`/`GED_AI_MODEL` sur `api`/`worker`. Le profil compose `ai` disparaît (plus d'opt-in côté ged-am — l'opt-in devient `GED_AI_ENABLED` + présence de doc-ia côté Hub).
- `Makefile` : retirer `ai-pull` (devient une affaire doc-ia). `.env.example`, `README.md` (section IA réécrite : branchement doc-ia, prérequis = doc-ia déployé + enregistré Hub), `docs/API.md` inchangés pour l'UX (mêmes champs exposés).

### 5.5 Tests

- Réécrire `backend/tests/test_ai_classify.rs` : **stub doc-ia** (serveur HTTP factice pointé par l'URL discovery/override) — cycles done / error / skipped / timeout de polling ; gardes inchangées (première-extraction-only, catalogue hors liste, PUT fait tomber le flag).
- `cargo test` vert ; `verify-feature` (cycle make app) en fin de cycle ; vérif GPU réel côté doc-ia au déploiement.

### 5.6 Ordre de déploiement

1. Déployer doc-ia 0.4.0 (GPU actif), vérifier `GET /api/v1/models` (modèle chargé) et une analyse de bout en bout via la console admin.
2. **Couper `ged-am-ai`** (libérer la VRAM) — la bascule nette l'efface au déploiement ged-am.
3. Déployer ged-am (nouveau client M2M + dépendance enregistrée Hub).
4. Surveiller : logs worker, dashboard IA (taux d'acceptation vs période précédente), santé M2M (`/api/m2m/status`).

## 6. Goals / Non-goals / Anti-goals

- **Goals** : un seul service IA documentaire pour le parc ; ged-am sans conteneur IA propre ; comportement ged-am strictement identique côté utilisateur (badges, chips, dashboard, garde human-in-the-loop) ; GPU mutualisé.
- **Non-goals** : analyse rétroactive ; processeur vision GLM-OCR (v1.1, GPU déporté) ; affichage UX de la `confidence` ; IA en direct sur la liste (design 2026-11-30 séparé, hors périmètre) ; quotas avancés multi-tenant.
- **Anti-goals** : tout échec d'ingestion causé par doc-ia (best-effort absolu intangible) ; écriture automatique non validée par un humain ; contenu de document loggué ; dépendance ged-am → doc-ia pour répondre aux requêtes utilisateurs (les suggestions peuvent manquer, jamais la fonctionnalité).

## 7. Risques et points de vigilance

| Risque | Mitigation |
|---|---|
| Prompts doc-ia ≠ prompts ged-am → dérive de qualité | Mesure via `ai_events` (acceptation/correction) avant/après ; les prompts doc-ia sont ajustables sans toucher ged-am |
| Baking VL (2 blobs gguf + mmproj) échoue ou modèle non chargé en GPU | Vigilance build dédiée + e2e compose (analyse vision réelle) avant release |
| Absence de rate limit au jalon 1 | Assumée (arbitrage du 30/11) : ged-am seul producteur, rythme sous son contrôle ; limiter par app au jalon v1.0, à cadrer avant le 2ᵉ consommateur |
| Credentials M2M doc-ia (fix 0.3.2 récent) | Vérifier le volume `storage_data` et le self-healing au déploiement GPU |
| doc-ia indisponible | ged-am : `warn!` + documents sans suggestions — upload/consultation/recherche 100 % fonctionnels (fail-safe déjà testé) |

## 8. Phasage

| Jalon | Contenu |
|---|---|
| **1. doc-ia 0.4.0** | Bake qwen2.5vl + GPU + vision systématique + tests + docs (merge `release-on-main` repo doc-ia) |
| **2. ged-am bascule** | `depends.yaml` + client M2M + nettoyage moteur local + tests (merge `release-on-main` repo ged-am) |
| **3. Vérification GPU réel** | Déploiement ordonné (§5.6), analyse réelle d'un PDF natif + d'un scan, dashboard IA, panne doc-ia simulée |

## 9. Laissé au builder

- Détails d'implémentation de la vision systématique : DPI de rasterisation (reprendre la valeur du scan `text-v1`/ged-am), composition du chat texte+image, gestion des 2 blobs (gguf + mmproj) au build et du warmup GPU.
- Schéma exact de la migration `012_ai_suggestions.sql` dans les conventions additives ged-am (colonnes au-delà de `document_id`/`result`, index).
- Détail du prompt de structuration doc-ia avec image multimodale (liste fermée de catégories + champs, consigne d'abstention — inchangés sémantiquement).
- Choix d'implémentation du polling côté ged-am (boucle tokio sleep vs helper hub-client) — pattern existant à suivre.
- Copie de cette spec dans le repo doc-ia à l'implémentation du jalon 1 (convention du 23/11).
- Versionnage : bumps via `release-on-main` à la merge, dans chaque repo.
