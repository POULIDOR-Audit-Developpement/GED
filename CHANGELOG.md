## [0.33.5] - 30 décembre 2026

### ⚡ nginx.conf / nginx-ssl.conf : upstream /hub/ dynamique (nom DNS re-résolu)

- Symétrique du fix `/api/` (0.33.4) pour le proxy Hub : `proxy_pass` vers `${HUB_HOST}`
  résolvait le nom **une seule fois au démarrage** de nginx — un changement de DNS
  (bascule, migration, DNS dynamique) laissait le SSO et le SSE en **502** jusqu'au
  restart du frontend.
- `set $hub_api` + `proxy_pass $hub_api` (resolver Docker, re-résolution toutes les 10 s)
  avec `rewrite ^/hub/(.*)$ /$1 break` pour conserver le strip du préfixe (`/hub/x` → `/x`)
  — `break` impératif : un `last` re-matcherait `location /api/` et enverrait l'appel Hub
  au backend local.
- **No-op pour un `HUB_HOST` littéral IP** (cas standard : nginx ne résout pas une IP) —
  comportement inchangé sur les déploiements same-host. Le conteneur frontend n'a pas
  d'`extra_hosts` : aucun nom résolu au boot ne pouvait venir de `/etc/hosts`, donc pas de
  régression possible ; la contrainte (« IP ou nom DNS, pas un alias hosts ») est
  documentée dans `.env.example`.
- Validé sur banc de test dédié (image + entrypoint réels) : nom DNS, changement d'IP de
  l'upstream sans restart du frontend, IP littérale, variante HTTPS.

## [0.33.4] - 30 décembre 2026

### ⚡ nginx.conf / nginx-ssl.conf : upstream /api dynamique via resolver Docker

- L'upstream `/api` était résolu **au démarrage** de nginx : après recréation du conteneur
  backend (nouvelle IP), nginx renvoyait des **502** jusqu'à son propre redémarrage
  (`nginx -s reload` manuel nécessaire).
- `resolver 127.0.0.11 valid=10s ipv6=off` + variable d'upstream (`proxy_pass $backend_api`
  sans URI — l'URI d'origine `/api/…` est passée telle quelle, mapping identique) :
  re-résolution dynamique toutes les 10 s — les 502 post-recréation se limitent à
  ≤ 10 s puis auto-guérissent, sans intervention.
- L'alias `backend` du service compose `api` (liens `links: - api:backend`) est bien servi
  par le DNS embarqué Docker (127.0.0.11) — vérifié en runtime depuis le conteneur frontend.

## [0.33.3] - 27 décembre 2026

### 🧹 Zéro avertissement clippy — dette lint vendue

- `cargo clippy --all-targets -- -D warnings` : **0 erreur** (44 erreurs
  historiques + 6 latentes révélées par la compilation des binaires de
  tests une fois la lib propre). Sans changement de comportement :
  - 20× `result_large_err` — `clippy.toml` :
    `large-error-threshold = 256` documenté (les handlers axum
    retournent `Result<T, Response>`, pattern idiomatique dont la
    taille dépasse 128 o par construction) ;
  - `resolve_docia` : `Result<DociaTarget, ()>` →
    `Result<DociaTarget, DociaResolveError>` (enum miroir des trois
    branches d'échec réelles — service absent, `api_url` manquante,
    token M2M — Display + `Error`/`source()`, aucune nouvelle
    dépendance, logs identiques) ;
  - 21× indentation de listes dans les doc-comments + mécaniques
    (borrows inutiles, `format!` inutile, `div_ceil`, `sort_by_key`) ;
  - tests : const/imports inutilisés, alias de type, champs non lus.
- Tests : **342 passed / 0 failed / 1 ignored** — baseline identique.

## [0.33.2] - 27 décembre 2026

### 🐛 hub-client vendé 0.5.2 — parité sonde (EROFS)

- Copie vendue de la crate `hub-client` alignée sur 0.5.2 (socle 2.54.4) :
  un montage déclaré read-only n'est plus signalé dégradé par la sonde
  (EROFS = contrainte déclarée) ; `sample_readable` factorisé.
- Code applicatif inchangé (aucun montage ro sur les volumes de l app).

## [0.33.1] - 27 décembre 2026

### 🐛 hub-client vendé 0.5.1 — boot probe + dédup candidats

- Sonde évaluée **au boot** (run_lifespan) — plus de première évaluation
  différée au premier /api/health.
- Candidats dédupliqués contre les déclarés (plus de doublon
  `/app/uploads` dans la section `storage`).

## [0.33.0] - 27 décembre 2026

### ⚡ hub-client vendé 0.5.0 (socle 2.54.0) — sonde stockage dans /api/health

- Copie vendue de la crate `hub-client` rafraîchie (0.2.0 → 0.5.0) : la sonde
  stockage du socle arrive dans l'app — `/api/health` répond **503 degraded**
  avec la cause (`storage.status/detail/dirs`) si un dossier de données
  déclaré est illisible / non inscriptible / absent ; `/api/health/detailed`
  reste 200 avec la section. Healthcheck Docker et Hub passent l'app en
  dégradé → la porte d'entrée du moteur (`hubctl app fix-perms`) refuse la
  mise à jour tant que les volumes ne sont pas réalignés.
- Pins : `APP_SOCLE_TARGET=2.54.0`, `APP_HUB_CLIENT_VERSION=0.5.0`.
- Code applicatif inchangé (API hub-client 0.5.0 compatible).

## [0.32.1] - 26 décembre 2026

### ⚡ UID/GID appuser épinglés à 1000 — fichiers du volume de nouveau lisibles

- **Correctif d'exploitation** : `useradd --system` allouait un UID non
  déterministe (999) différent du propriétaire des bind mounts hôte (1000)
  → `Permission denied` sur tous les fichiers du volume `uploads` (mode
  600) après le rebuild du 26/12, et écritures impossibles dans les
  sous-dossiers 755. `Dockerfile.backend` épingle désormais
  `groupadd --gid 1000` + `useradd --uid 1000 --gid 1000` (couvre api et
  worker) — même convention que le template Python et doc-ia.
- **Docs** : `docker-compose.yml`, `.env.example`, `README.md` — uid/gid
  requis 1000 (au lieu de 999).

## [0.32.0] - 20 décembre 2026

### ⚡ Lecture unique — le texte doc-ia alimente la recherche, OCR en fallback

- **Une seule lecture par document** (design 2026-12-20-lecture-unique) :
  `extract` ne lance plus tesseract — pdftotext seul → PDF numérique = chemin
  historique (~15-30 s) ; scan/image détecté (< 20 car.) → **sonde doc-ia
  rapide (2 s)** → chemin IA pending (le texte viendra de la vision doc-ia,
  écrit dans `text_content` par classify/méta avec garde anti-course) ou OCR
  immédiat si doc-ia muet (miroir historique). Scannés ~2-3 min → ~30 s-1 min.
- **Fallback OCR encadré** : `ocr_fallback` (tesseract) n'exécute plus que
  dans les fallbacks désignés (IA off, opt-out, doc-ia muet à la sonde, texte
  doc-ia absent) ; OCR vide/échec sur première extraction → terminal
  `failed` + sync par titre — `pending` jamais terminal.
- **Bonus pivot** : les PDF corrompus (pivot doc-ia, phase 1) deviennent
  cherchables — leur texte doc-ia alimente `text_content` + identity/sync.
- **Relance manuelle** : « Détecter par l'IA » capture aussi le texte
  doc-ia (lecture unique sur toute voie doc-ia).
- **Tests** : extraction pure (6), scans sonde KO/OK, capture classify/
  méta-typed (régression critique : les scans typés gardaient tout texte),
  fallback 503 (envoi unique), pivot mis à jour au nouveau contrat ; dette
  fmt soldée.
## [0.31.0] - 20 décembre 2026

### ⚡ Phase 2 — provenance de dépôt + callback des résultats IA vers l'app déposante

- **Provenance** (migration 022) : header `X-App-Slug` sur `POST /api/documents`
  (charset slug strict, 422 sinon) → `documents.source_app`, exposé en
  `sourceApp` ; backfill des dépôts historiques inv-si
  (`metadata->>'source'='inv-si'`) ; `uploaded_by` (client_id SA) reste la
  trace incontestable. Front : mention « Déposé par {app} (M2M) » dans le
  panneau.
- **Callback résultats IA** : job `notify` enfilé en fin de chaîne (par
  `meta` à sa complétion, ou par `extract` dans les branches sans méta) —
  première extraction uniquement, jamais auto-dépôt ni dépôt humain.
  `process_notify` résout l'app déposante par découverte Hub et enfile un
  `POST {app}/api/m2m/ged-results` dans l'OUTBOX GARANTIE (auth M2M
  régénérée à la livraison, 10 retries backoff 30·2ⁿ) ; event `ai_notified`.
  Payload générique : ged_document_id, type (code/libellé/ai_suggested),
  metadata, ai_meta_keys, identity, status (done/failed/skipped/no_ai).
  Principe architecte : la GED reste générique, zéro spécialisation par app —
  chaque app déposante gère son récepteur et sa personnalisation.
- **Contrat inter-apps documenté** dans docs/API.md (section Dépôt M2M).
- **Tests** : provenance (shape/backfill), header hostile 422 sans écriture,
  enfilage notify (5 cas : méta/échec/réindex/auto-dépôt/humain), outbox
  (enfilement + retry découverte + payload opt-out) — 31 binaires verts,
  boot Docker vérifié (migration 022 + health).

## [0.30.1] - 18 décembre 2026

### 🔗 sync hub-mcp 0.17.0 durci

- `hub_mcp/` resynchronisé depuis hub-mcp 0.17.0 (release publique,
  durcissement profiles) via `make sync-hub-tooling` (`HUB_MCP_SRC`
  explicite). Bump patch de traçabilité — aucun changement applicatif.

## [0.30.0] - 17 décembre 2026

### ⚡ IA au dépôt — sans court-circuit, échecs visibles, opt-out sans détection

- **Fin du court-circuit IA** (design 2026-12-17-ged-ia-depot-phase1) : un échec
  d'extraction texte locale (pdftotext) ne termine plus le pipeline — le job
  `extract` est TERMINAL (state='error', zéro retry, décision utilisateur
  « next au premier fail ») puis bascule vers la classification doc-ia (le
  FICHIER est envoyé, extraction OCR/vision côté service) ; `meta` en cascade
  si éligible, `sync` enfilé même en échec (document retrouvable par titre).
  Helper partagé `run_classify_and_meta` (succès = pivot, gardes identiques) ;
  les erreurs DB transitoires restent retryables.
- **Attente de disponibilité doc-ia + envoi unique** : `docia::wait_for_docia`
  sonde GET /models jusqu'à `GED_AI_TIMEOUT_MS` (knob existant) AVANT chaque
  envoi classify/meta — aucun envoi à l'aveugle, aucun retry job ; runbook du
  knob documenté (`.env.example`) pour les pannes prolongées.
- **Échecs IA visibles** : event `classify_failed` (4 branches de panne, miroir
  de `meta_failed`) ; ticker `GET /api/documents/ai-progress` : clé
  `meta_failed` → `ai_failed` (dernier event ∈ {meta_failed, classify_failed}) ;
  front : badge liste « IA indisponible » + bandeau du panneau rewordé.
- **Opt-out par dépôt** : migration 021 (`documents.ai_opt_out BOOLEAN`) ;
  champ multipart `ai_detect` (défaut `true`, lot entier, 422 strict sinon) ;
  case « Détection IA » dans la fenêtre de dépôt ; le worker saute
  classify/meta/identity si opt-out (extraction + sync inchangés) ; relance
  manuelle manager NON bloquée ; mention « Désactivée au dépôt » dans le
  panneau ; shape API `aiOptOut`.
- **Tests** : pivot PDF corrompu end-to-end (type posé par IA + meta + sync),
  envoi unique (compteur POST wiremock), opt-out (0 POST), 422 sans écriture,
  ticker `ai_failed` ; suite complète verte (31 binaires) ; 3 tests worker
  réécrits vers le contrat zéro-retry ; dette `cargo fmt` (src + tests)
  soldée en commits style dédiés.

## [0.29.4] - 14 décembre 2026

### ✨ « Champ affiché en liste » — l'admin choisit la mini-fiche de la liste

- **Nouveau** : dans la modale du type, un select « Champ affiché en liste »
  (section Champs suggérés) — « Auto (premier champ) » (comportement
  historique) ou une des clés du schéma. La mini-fiche de la colonne
  MÉTADONNÉES affiche CE champ, « — » si sa valeur est encore vide sur un
  document (pas de substitution silencieuse).
- **Backend** : migration 020 (`document_types.preview_key TEXT NULL`) ;
  POST/PUT dual_option (absent inchangé / null efface / valeur setter),
  validation 422 « la clé doit appartenir au meta_schema du type » ; GET
  renvoie `preview_key` ; `reset-meta` conserve la clé si la base par défaut
  la contient, NULL sinon ; filtrage défense en profondeur si `meta_schema`
  change sans `preview_key` (fix review).
- **Fix review Critical** : le RETURNING du PUT interpolait `{TYPE_COLUMNS}`
  hors `format!` → 500 sur chaque édition de type — corrigé (le test
  d'intégration DB l'attrape désormais).
- **Tests** : 7 sous-cas d'intégration (POST valide/hors schéma, PUT null /
  absent inchangé, reset hors base / dans base, shape DocumentType +11
  clés) — suite complète verte sur DB jetable (30 suites, mode séquentiel
  pour la flakiness MockServer connue).
- Fichiers : `backend/src/routes/document_types.rs`,
  `frontend/src/components/AdminView.jsx`, `MetaChips.jsx`. Review
  fresh-context : 1 Critical + 1 Important corrigés (fix pass), 2 Minors
  traités.

## [0.29.3] - 14 décembre 2026

### ✨ Remontée de l'échec IA de la relance (fin du silence)

- **Contexte** : la relance des métadonnées IA est best-effort — quand doc-ia
  échouait (casse réelle du 14/12 : panne Ollama, `timeout_llm_sans_modele`),
  le job passait « done » sans écrire et l'utilisateur ne voyait RIEN : champ
  attendu absent du panneau, éditeur vide sans explication.
- **Backend** : événements `meta_failed` (relance échouée : doc-ia
  indisponible / status error / timeout) au 3 points d'échec IA de
  `extract_meta` ; `meta_done` au succès de la relance ; `manual_edit` sur
  écriture humaine des métadonnées (PUT). Migration 019 : CHECK `event`
  étendu (5 valeurs existantes conservées).
- **Ticker** : `GET /api/documents/ai-progress` expose `meta_failed` (ids
  dont le DERNIER event IA = meta_failed) — réponse additive, rétro-compat.
- **Front** : bandeau `hub-alert-warning` « Détection IA indisponible —
  relancez les métadonnées plus tard » dans le panneau métadonnées du viewer
  ; le document ouvert reste interrogé par le ticker tant qu'il est ouvert
  (le prune ne le retire pas au tick d'échec — review Critical 1) ; le
  bandeau s'efface après le remède : relance réussie (`meta_done`) ou
  édition humaine (`manual_edit`).
- **Tests** : nouveau test d'intégration ticker sur DB jetable (filtre
  dernier event, migration 019 exercée) ; test charset type_code réaligné
  sur le contrat 0.29.2 (pattern byte-exact périmé). `cargo test` 30 suites
  vertes (DATABASE_URL) ; build + lint:classes verts.
- Review fresh-context : 2 Critical + 1 Important corrigés (fix pass), 3
  minors traités (migration style 017, tie-breaker DISTINCT ON, test DB).

## [0.29.2] - 14 décembre 2026

### 🐛 Types de documents — codes à underscore de nouveau éditables

- **Correctif (retour utilisateur : « Enregistrer n'a aucun effet » sur
  « Bulletin de salaire »)** : le charset du `code` de type n'autorisait pas
  l'underscore, alors que des types **seedés** en portent (`bulletin_salaire`,
  `piece_identite`, migrations 006) — l'éditeur gardait le bouton Enregistrer
  **disabled** (contrôle client `CODE_PATTERN`) et le serveur répondait 422
  (`TYPE_CODE_PATTERN`). Les deux validations acceptent désormais `_` en
  charset (alnum ASCII + tiret + underscore, 1ᵉʳ caractère alphanumérique,
  64 max — hors chemin de stockage, déjà toléré par le sanitize).
- **Console Firefox** : l'attribut `pattern` HTML `[A-Za-z0-9-]` ne compilait
  pas avec le flag `v` (tiret littéral non échappé) → « Unable to check
  <input pattern> » ; corrigé en `[A-Za-z0-9_\-]` (compile en v-mode).
- Backend : `is_valid_type_code` + pattern affiché (miroir OpenAPI) mis à jour
  ensemble, 4 tests Rust ajoutés (codes seedés, charset historique, refus
  inchangés, cohérence pattern/implémentation) — `cargo test` vert (30 suites).
- Fichiers : `backend/src/routes/document_types.rs`,
  `frontend/src/components/AdminView.jsx`.

## [0.29.1] - 14 décembre 2026

### ⚡ Livraison du front 0.29.0 + fixes de review

- **Livraison effective du front manqué au merge 0.29.0** : les deux commits
  front (`DocumentsTable.jsx`, `MetaChips.jsx`, `styles/index.css`) n'avaient pas
  été poussés avant le merge initial — seuls les docs étaient arrivés. La branche
  locale les référençait encore : réintégrés via `fix/type-meta-minors`. Le
  bundle servi est désormais la mini-fiche TYPE & MÉTADONNÉES décrite en 0.29.0.
- **Fixes review minors** (review APPROVED du 14/12) :
  - commentaire JSX de la cellule TYPE à jour (l'indicateur IA est l'icône
    Sparkles, plus le « dot discret ») ;
  - icône IA rendue à sa taille réelle 12px — `.hub-icon` (1rem) prime sur les
    attributs SVG : override porté par `.ged-ia-spark .hub-icon`, prop `size`
    inerte retirée du JSX ;
  - ellipsis réellement effectif sur le libellé de type — conteneur inline-flex
    + enfant texte anonyme ne tronque pas : passage à un label interne
    `.ged-type-chip-label` porteur des règles ellipsis (media query split
    simplifiée en conséquence).

## [0.29.0] - 14 décembre 2026

### ⚡ Liste documents — TYPE & MÉTADONNÉES en mini-fiche (fin des pills rondes)

- **Cellule TYPE** : étiquette carrée `ged-type-chip` (fond `--hub-color-primary-soft`,
  texte `--hub-color-primary-strong`, rayon `--radius-hub-sm` — alignée sur les
  pills de filtres carrées du 13/12) ; « Sans type » en neutre (`surface-muted`/
  `muted`) ; l'indicateur IA remplace le dot rond par l'icône Sparkles lucide
  (wrapper `span` porteur du tooltip natif, même condition `aiSuggested`).
- **Cellule MÉTADONNÉES** : `MetaChips` réécrit en mini-fiche clé/valeur —
  libellé en capitales au-dessus, **valeur désormais visible dans la liste**
  (avant : label seul, valeur au survol uniquement) ; `MAX_VISIBLE = 1` +
  « +N » carré bordé (span cliquable, passage du garde de ligne → viewer
  inchangé) ; « — » muted si aucune métadonnée exploitable ; tooltip portal
  (survol + focus clavier, Escape, clamp viewport) et animation `.ged-chip-in`
  (opacity/transform) conservés ; media queries split view adaptées
  (ellipsis 160px, 90px en viewer compact).
- **CSS** (`frontend/src/styles/index.css`) : nouveaux blocs
  `ged-type-chip/--none`, `ged-ia-spark`, `ged-meta-fields/field/key/value/`,
  `ged-meta-more`, `ged-meta-empty`, `ged-meta-tip` — tokens `--hub-*`
  exclusivement (dark mode automatique) ; classes mortes retirées
  (`.ged-meta-chip*`, `.ged-ia-dot`).
- Fichiers : `frontend/src/components/DocumentsTable.jsx`,
  `frontend/src/components/MetaChips.jsx`, `frontend/src/styles/index.css`.
  Design + plan : `docs/superpowers/2026-12-14-type-meta-*`. Build Vite +
  `lint:classes` verts ; review fresh-context APPROVED (3 minors déférés).

## [0.28.3] - 13 décembre 2026

### 🎨 UI — pills de filtres, ligne « en retard », menu « … »

- **Menu « … » coupé (correctif)** : le popover d'actions passe en position
  fixe viewport (même pattern que le menu contextuel clic droit) — il était
  clippé par le conteneur de table `overflow-x: auto` (menu tronqué +
  ascenseur parasite) ; ouverture vers le bas, bascule au-dessus du bouton
  si le bas de viewport est court, clamp horizontal 8px.
- **Pills de filtres** : rayon plein-round → `--radius-hub-sm` (4px,
  retour utilisateur sur les pilules) ; fond, texte et tailles inchangés.
- **Ligne « en retard »** : le badge pill rouge est retiré — la ligne entière
  porte l'alerte via `.ged-row-overdue` (fond `--hub-color-danger-soft`,
  bascule dark automatique, reste visible au survol) ; « J-X » et « Bientôt
  purgeable » conservés ; le regroupement « En retard » de l'onglet
  Échéances reste la navigation.

## [0.28.2] - 13 décembre 2026

### 📝 Doc publique — allocation de ports Hub

- README, `.env.example` et `docs/API.md` : les ports hérités du sweep INITIALISE v2
  (46903/46956/46957) cèdent la place à la convention réelle — ports alloués par le Hub
  au premier `make sync-env` (pool API 9000–9499, frontend 4200–4699, pas de 2 :
  `FRONTEND_HTTPS_PORT = FRONTEND_PORT + 1`) ; exemples `.env.example` recalés sur
  9000/4200/4201 ; exemples cURL d'`API.md` paramétrés sur `$API_PORT`.
- Les fallbacks `docker-compose.yml` restent inchangés (inertes tant que le `.env`
  définit les valeurs — `sync-env` ne réalloue que si absentes).

## [0.28.1] - 12 décembre 2026

### 🌐 Préparation publication open source

- **Neutralisation secteur** : le libellé du domaine `medicosocial` devient « Social »
  (UI : `AdminView`, `BadgeFilter`) — codes internes `rh` / `medicosocial` / `both`
  inchangés, cloisonnement fail-closed strictement identique ; README, CHANGELOG,
  commentaires backend/tests et docs de plans alignés sur la même dénomination.
- **Anonymisation doc publique** : exemple d'URL Hub client → `hub.example.com`
  (`docs/BACKUP_RESTORE.md`) ; chemins de développement locaux
  retirés des plans (`docs/superpowers/plans/`).
- **Licence** : ajout `LICENSE` (MIT, aligné sur les en-têtes SPDX du code) et
  `SECURITY.md` (signalement privé, périmètre, bonnes pratiques de déploiement).
- **Hygiène dépôt** : `.gitignore` complète (`.superpowers/`, `data/`, `exports/`) ;
  README : référence interne `HUBsocle/…` retirée, version de socle corrigée (`2.45.1`).
- Fixtures de test : texte « Rapport de visite a domicile » neutralisé
  (« Rapport de visite ») — données seedées et assertions inchangées.

## [0.28.0] - 4 décembre 2026

### 🧱 Socle 2.45.1 (resync crate hub-client 0.2.0)

- **Pin socle** : `APP_SOCLE_TARGET` 2.41.0 → 2.45.1, `APP_HUB_CLIENT_VERSION` 0.1.0 →
  0.2.0 (`.env` + `.env.example`) — exposé au runtime (`socle_version`).
- **Re-vendor hub-client 0.2.0** depuis `HUBsocle/rust/hub-client` : fin du deadlock
  M2M post-approbation (403 « SA désactivé » : credentials conservées, cooldown
  exponentiel cap 300 s, rétablissement ≤ 5 min après approbation) — boucle de
  re-sonde M2M au boot (parité `hub_reconnection_loop`), re-poussée de l'état déclaré
  (`depends.yaml` + `is_shared`) après rétablissement, `M2M::is_m2m_unavailable()`
  (health `hub_connected` véridique), `M2mError::Shutdown` (arrêt immédiat au
  shutdown) — parité socle Python 2.44.0.
- Adaptation locale préservée : défaut `HUB_TRANSFERT_SLUG=file-transfert` (posé à la
  génération) ; commentaires anonymisés par le socle adoptés tels quels.
- **Suivi M2M (hors campagne)** : ged-am appelle doc-ia (en migration parallèle) —
  sonde d'appel réel doc-ia à rejouer après relance des deux apps sur 2.45.1.
- cargo test : 100 % vert (toutes suites, 0 failed).

## [0.27.0] - 3 décembre 2026

### ⚡ Modale de dépôt : refonte split-view (2 colonnes, habillage exemple)

- **Vue side-by-side** : colonne gauche (dropzone compacte + file d'attente), colonne
  droite (identité, type, titre, dates, notes) — `.ged-upload-grid` 1.05fr/1fr, modale
  élargie à 960px (`.ged-upload-modal`), responsive 1 colonne < 780px
- **Header** : badge icône + sous-titre limites (« Importation unitaire ou par lot
  (jusqu'à 1000 fichiers • 50 Mo max/fichier) ») + bouton ✕ ancré à droite (disabled
  pendant l'envoi)
- **Cartes fichier** (remplacent les lignes v0.26) : icône extension carrée par famille
  (PDF/DOC/XLS/image/neutre, tokens soft), nom ellipsis, méta « volume • tag » — tag
  « Type spécifique » + liseré primaire si override explicite, « Lot : {libellé} » si
  type global actif, « Non typé » sinon (miroir `type_ids` inchangé) ; select compact
  avec option « Défaut ({libellé}) » ; retrait hover danger
- **File d'attente toujours visible** : pilule compteur + volume total + « Tout vider »
  (ghost, hover danger, disabled file vide) + état vide « Aucun document dans la file »
- **Identité liée** : tooltip « ? » focusable (remplace les 2 paragraphes verbeux) +
  badge d'état sur la ligne de label (« Document général » neutre / kind en succès)
- **Type (par défaut)** : helper « Appliqué aux fichiers non typés » sur la ligne de label ;
  bouton d'envoi « Déposer (N) » (aligné maquette validée)
- **Dates** : chips « Aujourd'hui » / « +1 an » déplacées dans la ligne de label (inputs
  natifs type=date conservés — choix utilisateur) ; libellé « Échéance »
- **Pied** : résumé « Prêt : N document(s) » + badge « Dépôt général » / « Lié à {nom} »
- CSS tokens uniquement (nouvelles classes `ged-upload-*`, classes v0.26 mortes
  supprimées après grep) ; logique métier, hook d'upload, sous-lots et doublons
  intouchés ; revue de branche fresh-context (1 Important fixé : ancre ✕)

## [0.26.0] - 3 décembre 2026

### ⚡ Modale de dépôt : file d'attente lisible + raccourcis de dates

- **Badges par fichier dans la file d'attente** (design 2026-12-02-modale-depot-ergonomie) :
  badge d'extension par famille (PDF, DOC/DOCX/ODT/RTF, XLS/XLSX/CSV/ODS, images, inconnu =
  neutre) + badge « Non typé » quand aucun type effectif ne s'applique au fichier — miroir
  exact de la règle d'envoi `type_ids` (override par fichier, sinon type global) ; les
  dotfiles (`.DS_Store`, `.env`) n'affichent aucun badge (point initial ≠ extension,
  convention `path.extname`). Helpers purs dans `lib/format.js` (`extensionFamily`,
  `extensionLabel`) couverts par assertions node
- **En-tête de file d'attente** : compteur « N fichiers · volume total » (formatBytes fr-FR)
  + bouton « Tout vider » (vide la liste ET les overrides de type, immuable, désactivé
  pendant l'envoi)
- **Raccourcis de dates** : « Aujourd'hui » sur Date de début ; « +1 an » sur Échéance
  (base = date de début si renseignée, sinon aujourd'hui ; clamp 29/02 → 28/02 via
  `plusOneYearISO` dans `lib/format.js`) ; boutons hors des `<label>` (a11y : `htmlFor` +
  `id`), désactivés pendant l'envoi
- **CSS tokens uniquement** : variants `--hub-color-*-soft` (dark mode automatique), classes
  `ged-file-badge--{pdf,doc,xls,image}`, `ged-upload-queue-head`, `ged-upload-file-line`,
  `ged-date-shortcuts` ; hook d'upload et contrat FormData inchangés (front only, revue de
  branche : miroir `type_ids` vérifié identique à la ligne d'envoi)

## [0.25.0] - 2 décembre 2026

### ⚡ Follow-ups reviews : réactivation des fiches + IA sur documents scannés

- **Réactivation des fiches désactivées** (gap produit v0.24) : lookup `?actif=false` →
  inactives uniquement ; Admin → Personnes : toggle « Afficher les inactives » (badge gris,
  éditer/supprimer conservés) + bouton **Activer** (réactivation directe, payload complet
  retranscrit via le rechargement notes-safe) ; attach sur fiche désactivée → 422 « Fiche
  désactivée » (upload et PUT)
- **IA sur documents scannés** (OCR raté/vide) : le job `identity` ne saute plus
  silencieusement — le **candidat doc-ia est tenté** (le service lit le fichier lui-même,
  mêmes garde-fous/gate, best-effort total) ; wording du 409 analyze conditionnel sur les
  DEUX branches (désactivé **et** indisponible : « rattachement local planifié si applicable »
  quand le job identity est enfilé)
- **Suggestions IA cohérentes** : purge au DELETE d'une fiche (plus de match orphelin),
  rafraîchissement des copies nom/prénom au renommage (plus de carte à l'ancien nom)
- **Sécurité/robustesse** : bypass service account dans `check_threshold` (miroir
  `allowed_domains`) ; suppression de fiche transactionnelle (plus de fenêtre TOCTOU) ;
  `DefaultBodyLimit` explicite sur `write_manager`
- **UX front** : isPending par ligne (plus de gel global), soumission Entrée dans le dialog
  d'édition, chip Documents avec état d'erreur, ordre nom/prénom aligné, `hub-icon` sur les
  icônes d'action, docstring useThresholds à jour, invalidation `['persons-lookup']` +
  reset du formulaire inline
- **Complète la v0.24.0** : ramène la vague finale manquante au merge (Déponer gouverné par
  le seuil `documents_upload`, `GET /api/thresholds` ouvert au viewer, trace des écritures de
  seuils + invalidation `['person']`)
- Tests : garde-fous candidat (vide, >80, status≠done), pin « 1re extraction », pin 401,
  keyset×ext_id 3 pages, réactivation/scanned/suggestions épinglés ; libellés « inactives
  uniquement (liste de réactivation) » fidèles au contrat

## [0.24.0] - 2 décembre 2026

### ⚡ Fiche personne (consultation) + seuils de rôles configurables

- **Onglet « Personnes »** (premier niveau, tout utilisateur authentifié) : recherche
  d'identités (lookup) → résultats (nom, pill client/salarié, dossier) → **clic = fiche**
- **Fiche personne** (variante bandeau + tableau) : identité (initiales, pill, dossier, statut)
  + chips méta (documents = total exact via `/api/documents/stats?ext_id=`, dernier dépôt,
  notes si autorisé) + documents rattachés filtrés **serveur** par `ext_id` (keyset,
  pagination, habilitations domaine appliquées) + filtre local + « Déposer pour cette
  personne » (upload pré-rempli, prop `identity` réutilisant le mécanisme `parentDocument`)
- **Seuils de rôles runtime configurables** (migration 018 `role_thresholds` key-value seedée) :
  `persons_lookup` (défaut user), `documents_upload` (défaut user), `documents_edit` (défaut
  manager), `persons_crud` (défaut manager) — gates dynamiques sans cache (effet immédiat),
  403 byte-exact répliqué in-handler au-dessus de `route_layer` VIEWER
- **API admin** : `GET/PUT /api/admin/thresholds` (ADMIN, validation rôle, 404/422) +
  `GET /api/thresholds` (VIEWER, lecture pour le front) + `info!` sur chaque écriture de seuil
  (sub, clé, valeur)
- **Nouvel endpoint** `GET /api/persons/{id}` (seuil lookup) : notes **omises du payload** si
  l'appelant est sous le seuil `persons_crud` (clé absente ≠ null)
- **Garde fail-closed renforcée** : déposant non-bypass aux habilitations vides → 403 « Domaine
  non habilité » même sans type (avant streaming)
- **Front** : onglet Admin « Paramètres » (4 seuils éditables, appliqués immédiatement),
  chip « Fiche » dans les résultats de recherche d'identité (PersonSearchField, rétro-compat),
  bouton Déposer de DocumentsView gouverné par le seuil `documents_upload` (canWrite manager
  conservé pour les actions de ligne), création inline gated `persons_crud`
- **Fix data-loss** : PersonsAdmin recharge `GET /api/persons/{id}` avant toute édition ou
  désactivation (PUT = remplacement complet, les lignes lookup n'exposent pas `notes`) avec
  garde anti-annulation pendant le rechargement ; invalidations `['person']` ajoutées
- Tests : keyset×ext_id traversant 3 pages (trou comblé), seuils (défauts, effet immédiat,
  403 byte-exact, admin validation, DELETE fixe), fiche (notes sous seuil, gate dynamique) ;
  validé en atelier sur clone DB (seuils live, fiche viewer/admin, dépôt sans habilitation)

## [0.23.0] - 2 décembre 2026

### ⚡ Identités clients/salariés locales + rattachement IA hybride — sortie de proxy-metier

- **Sortie de la dépendance PhiliaNG** : suppression des modules `proxy_metier`/`person_cache`
  et de l'entrée `proxy-metier` de `depends.yaml` — plus aucun 503 réseau pour rattacher un
  document, la résolution d'identité est 100 % locale
- **Migration 017** : table `persons` restaurée (kind, nom, prénom, dossier_ref, notes, actif),
  `person_cache` supprimée, CHECK élargies (`ai_suggestions_kind_check` → `identity`,
  `ai_events_event_check` → `identity_auto`, `jobs_job_type_check` → `identity`) ; PAS de DEFAULT
  sur `documents.ext_source` (la CHECK tout-ou-rien l'interdit) — `ext_source='local'` porté par
  le code sur toutes les nouvelles écritures
- **CRUD `/api/persons`** (POST/PUT/DELETE + lookup local, MANAGER) : contrat de réponse lookup
  inchangé `{degraded, results}` camelCase (clés Philia à null) + champ `dossierRef` ;
  renommage → propagation aux snapshots `ext_nom/ext_prenom` des documents rattachés + job sync
  Meili ; suppression dure refusée 409 si documents rattachés
- **Job worker `identity`** (knob `GED_IDENTITY_MATCH`, défaut ON, indépendant de
  `GED_AI_ENABLED`) : scan local exact normalisé du texte extrait (NFKD + filtrage combining
  marks, word-boundary, « prénom nom » et « nom prénom ») — 1 match → auto-rattachement (garde
  anti-course `ext_id IS NULL`) + event `identity_auto` + sync ; homonymes → suggestion
  `{matches}` ; aucun match → candidat doc-ia best-effort → suggestion `{candidate}` de
  création ; job sauté si identité déjà posée ; enfilé à la 1re extraction et par la
  ré-analyse manuelle (avant la garde 409 IA — le corpus existant est traitable à la demande)
- **API suggestions** : `GET /api/documents/{id}/suggestions` (USER) et
  `DELETE /api/documents/{id}/suggestions/{kind}` (MANAGER) ; purge `identity` au rattachement
  PUT et à l'auto-rattachement (jamais de carte fantôme)
- **Frontend** : PersonSearchField local (badge dégradé/cache retiré, `dossierRef` affiché,
  création inline « Créer « q » » depuis le champ identité), carte suggestion IA dans le
  panneau méta (choix homonymes / Créer et rattacher / Ignorer), onglet Admin « Personnes »
  (recherche, édition, désactivation avec confirmation, suppression gardée 409)
- Filtrage des candidats respectant `document_types.applies_to` ; knob documenté dans
  `.env.example` ; `docs/API.md` réécrite (lookup local, CRUD persons, suggestions, job)
- Tests : 271 verts — nouvelles suites `test_persons_local`, `test_identity_job`,
  `test_persons_suggestions_api` ; sorties `test_proxy_metier`/`test_person_cache`/
  `test_persons_lookup` (sémantique supprimée) ; validé en atelier sur clone DB
  (auto-attach, homonymes, purge, propagation de renommage, 409)

## [0.22.2] - 1er décembre 2026

### ⚡ Badge IA en direct réduit aux 3 points animés

- Pastille de traitement du worker (phase `extract` en colonne Type, phase
  `meta` en tête des étiquettes Métadonnées via `leading` de MetaChips) :
  libellé visible retiré (retour utilisateur 01/12 — les en-têtes de
  colonnes portent déjà l'info) ; le texte subsiste en `title` (survol) et
  `aria-label` (lecteurs d'écran) sur l'élément `role="status"`.
- CSS `frontend/src/styles/index.css` : suppression de `.ged-ai-work-label`
  (inutilisé), `font-size`/`font-weight` retirés (plus de texte), padding
  2px 8px. Effet de bord : colonnes Type/Métadonnées plus étroites →
  moins de débordement horizontal de la table en liste.

## [0.22.1] - 1er décembre 2026

### ⚡ Config MCP opencode : serveur hub activé (format actuel)

- `opencode.json` migré vers le format `mcp.servers.*` (aligné méta-repo) et
  serveur MCP `hub` ACTIVÉ (`disabled: false`, auparavant `enabled: false`) —
  les sessions opencode sur ged-am retrouvent le pilotage Hub (~63 outils
  `hub_*` : apps, audit, backup, messagerie…). Vérifié fonctionnel en session.

## [0.22.0] - 1er décembre 2026

### ⚡ Métadonnées par défaut par type de document + bouton « Réinitialiser »

- Base de 4-6 champs par type seedée via migration idempotente
  `016_default_meta_schemas.sql` : `UPDATE document_types SET meta_schema =
  $json$…$json$::jsonb WHERE code = '<code>' AND meta_schema IS NULL`
  (dollar-quoting : apostrophes françaises des libellés) — ne touche JAMAIS
  un schéma non-NULL (config admin préservée, y compris le clear délibéré
  en `[]`, voir ci-dessous).
- Nouveau module `backend/src/meta_defaults.rs` : `DEFAULT_META_SCHEMAS`
  (source de vérité runtime du reset) + `default_for_code()` ; test
  anti-dérive `migration_matches_defaults` (containment byte à byte
  const → migration + cardinalité : exactement un énoncé par code) et
  `defaults_are_valid_schemas` (shape miroir de `validate_meta_schema`).
- Endpoint admin `POST /api/document-types/{id}/reset-meta` (sous-router
  ADMIN, miroir PUT/DELETE) : lookup actif → 404 « Type introuvable » ;
  code sans base définie → 404 « Aucune base par défaut pour ce type » ;
  UPDATE RETURNING re-vérifié `actif = true` (race désactivation → 404).
- `type_json` enrichi de `has_default_meta` : le bouton « Réinitialiser les
  champs par défaut » (TypeForm + ConfirmDialog, erreur d'échec affichée
  dans le dialogue) n'apparaît que pour les types seedés.
- Clear délibéré → `[]` au lieu de `null` (submit TypeForm) : la colonne
  reste non-NULL et la migration ne réamorce pas au reboot. `[]` ≡ NULL
  vérifié sur tous les consommateurs (`ai.rs extract_meta` via `as_array()`,
  DocumentEditDialog / DocumentMetaPanel / MetaChips via `Array.isArray`,
  `validate_meta_schema` accepte le tableau vide).
- Vérifications : migrations 001→016 jouées sur PostgreSQL éphémère
  (amorçage 14 types × 4-6 champs, idempotence, préservation custom/clear) ;
  suite Rust verte ; revue de code « With fixes » → 1 Important fixé (erreur
  de reset affichée). Boot réel (endpoint/UI) au prochain déploiement : la
  016 s'appliquera aux types encore vides.

## [0.21.3] - 1er décembre 2026

### ⚡ Suite de tests doc-ia réparée : 255 verts / 0 rouge

- 7 tests doc-ia rouges depuis la bascule v0.4 (moteur IA local retiré) :
  `test_worker` `meta_job_*` ×4, `test_ai_classify`
  (`worker_hook_first_extraction_only`, `meta_titre_custom_not_overwritten`),
  `test_docia_client` (`post_analysis_202_returns_id`).
- Causes (diagnostic, RIEN côté production — correctifs 100 % tests) :
  - `mount_ai` (test_worker) ne montait JAMAIS la découverte doc-ia et
    posait `GED_AI_URL` (config morte) → zéro appel IA ;
  - les mocks visaient `POST /v1/chat/completions` (moteur IA local
    retiré) → portage vers la shape doc-ia (POST `/api/v1/analyses` 202 +
    GET `analyses/{id}` done) pour 5 tests ; pinning `max_tokens` 50/300
    (chat-completions) remplacé par le contrat d'appels (2 analyses) ;
  - `docia_calls` comptait POST **et** GET de polling — compte désormais
    les analyses (POST) uniquement ;
  - fixture `meta_titre_custom_not_overwritten` : `date_debut` posée en
    dur par `insert_doc` → la garde « jamais une date existante »
    bloquait toute écriture ; la fixture vide désormais le champ ;
  - wiremock 0.6.5 enregistre `http://localhost{path}` pour toute requête
    forme-origin : l'assertion d'URL absolue de
    `post_analysis_202_returns_id` était insatisfiable → assertion sur le
    chemin + contrat (arrivée mock, 202 {id}, headers M2M).

## [0.21.2] - 1er décembre 2026

### ⚡ IA en direct : le badge d'étape tombe à la fin du job + colonne Métadonnées

- **Cause racine** (retour 01/12, prouvé par logs worker + base + logs
  nginx) : le front déduisait « en cours » de l'ABSENCE de résultat
  (`!aiMetaSuggested && !metadata`) ; un job IA terminé SANS écriture
  (timeout doc-ia, rien à suggérer, IA désactivée, extraction ignorée)
  laissait le badge « Métadonnées en cours… » jusqu'au garde-fou de 5 min.
- `GET /api/documents/ai-progress?ids=a,b,c` → **`active`** : ids surveillés
  ayant un job IA (`extract`/`classify`/`meta`) en vol — signal positif de
  FIN. `sync` exclu (retry Meili ≠ travail IA) ; champ toujours présent
  (`[]`, même sans `ids`) ; ids inconnus/malformés ignorés (jamais de 400) ;
  borné à 500 ids (`PROGRESS_IDS_MAX`). Tests
  `ai_progress_ids_renvoie_les_actifs` + `ai_progress_ids_absent_ou_inconnus`
  (TDD rouge→vert, DB réelle).
- Front : `lib/aiLive` ne lit plus les signaux de résultat — la phase n'existe
  QUE sur un id `active` (`undefined` = tick du set pas encore reçu →
  supposé actif, badge immédiat au dépôt). `useAiProgress({ idsKey })` :
  queryKey `['ai-progress', idsKey]` + `?ids=` (set surveillé trié) ;
  `active` → `Set` pour `computeProcessing`/`pruneWatched`.
  Bonus : « Relancer les métadonnées IA » sur un document déjà enrichi
  affiche enfin le badge (avant : `hasMeta` → repos immédiat).
- **Placement (choix Visual Companion)** : « Extraction du texte… » REMPLACE
  « Sans type » dans la colonne Type ; « Métadonnées en cours… » vit dans la
  colonne Métadonnées, en tête des étiquettes (prop `leading` de `MetaChips` —
  les étiquettes déjà posées restent visibles pendant une relance). Badge
  tronçable en split view (`.ged-ai-work` max-width 100 % + libellé
  ellipsis, `title`).
- Design : `docs/superpowers/specs/2026-12-01-ia-live-badge-design.md`.
- Dette constatée (non traitée ici, identique sur 0.21.1) : 7 tests doc-ia
  rouges en `cargo test` (`test_worker` meta ×4,
  `test_ai_classify` `worker_hook_first_extraction_only` +
  `meta_titre_custom_not_overwritten`, `test_docia_client`
  `post_analysis_202_returns_id`) — fixtures antérieures à la bascule
  doc-ia v0.4 (2 appels classification + méta au 1er passage).

## [0.21.1] - 1er décembre 2026

### ⚡ Ticker ai-progress : signature anti-collision microseconde (minor #4)

- `GET /api/documents/ai-progress` ajoute `jobs_at_max` / `docs_at_max`
  (COUNT des lignes partageant le timestamp max) : deux écritures
  distinctes commitées dans la même µs incrémentent le compte → la
  signature du front change toujours → aucun changement raté (le seul cas
  résiduel : la même ligne réécrite deux fois dans la même µs = une seule
  écriture logique). Comptes indexés (014/015), coût O(1) par tick.
- Front : signature `useAiProgress` étendue aux nouveaux champs (fallbacks
  compatibles si backend < 0.21.1).
- Commentaires à jour (détection IA manuelle v0.20, liste des routes de
  lecture du sous-router documents).
- Tests : assertions `*_at_max` dans `test_ai_progress.rs` (TDD rouge→vert
  sur DB réelle).

## [0.21.0] - 1er décembre 2026

### ⚡ Temps réel global sur la JED (ticker `ai-progress`) — plus jamais de rechargement

- **Route `GET /api/documents/ai-progress`** (lecture, USER+, test cargo
  TDD) : 3 scalaires minuscules — `in_flight` (jobs
  `pending`/`running`), `MAX(updated_at)` de `jobs` et de `documents`.
  Aucune donnée document (garde G2 intact) ; 401 sans token.
- **Migrations** `014_documents_updated_at_idx.sql` +
  `015_jobs_updated_at_idx.sql` : index `updated_at` des DEUX tables
  sondées — MAX indexé, pas de seq scan à chaque tick (revue finale #1,
  croissance non bornée des jobs `error`/`pending` jamais purgés) ;
  existence des index pinnée par test (`pg_indexes`, revue #2).
- **Hook front `useAiProgress`** (nouveau, monté dans `DocumentsView`) :
  sondage adaptatif — **1 s tant qu'un job est en vol** (ou dépôt/analyse
  de session surveillée), **3 s au repos**, pause onglet masqué (TanStack).
  Signature `in_flight|last_job_change|last_doc_change` comparée en
  `useRef` → invalidation `['documents']` + `['document']` dès qu'elle
  bouge → liste, recherche et détails se re-rendent seuls, **sans jamais
  recharger la page**, quelle que soit l'origine du changement (pipeline
  IA, édition humaine, autre utilisateur, re-traitement).
- Suppression du `refetchInterval` ciblé v1 (2 s, dépôts de session) :
  subsumé par le ticker. `watched`/`processingMap` conservés pour le
  badge d'étape (phase extract/meta, deadline 5 min) — étendus aux
  analyses manuelles par la v0.20.
- Filet : `backend/tests/test_ai_progress.rs` (DB réelle jetable — 401 /
  base vide / document / job running→done / index) ; ~266 tests cargo
  réels ; cycle atelier + 4/4 checks UI « sans rechargement » validés.

## [0.20.0] - 1er décembre 2026

### ⚡ Détection IA manuelle (bouton « Détecter par l'IA » des actions)

- **API** : `POST /api/documents/{id}/analyze` (manager+, miroir reindex —
  cloisonnement domaine inclus) : document **sans type** → job `classify`
  (classification doc-ia, puis métadonnées + réindexation en cascade) ;
  document **déjà typé** → job `meta` seulement (remplissage additif des
  champs vides, jamais de re-classification — garde v1 : le type humain/IA
  reste inviolable). Garde service IA : désactivé ou doc-ia absent de la
  découverte M2M → `409` immédiat (résolution locale en cache, jamais 500).
- **Worker** : nouveau job `classify` (migration 013 — CHECK `jobs.job_type`
  élargi additivement, pattern 009) ; type posé → cascade `meta` + `sync`
  (le `type_code` indexé Meili est rafraîchi), best-effort total sans retry
  (une relance manuelle reste toujours possible). Document typé entre-temps
  (course avec un PUT humain) → job terminé sans enrichissement ni écrasement.
- **UI** : entrée « Détecter par l'IA » / « Relancer les métadonnées IA »
  dans le menu « … » et le menu contextuel clic droit (gated manager+,
  icône Sparkles, liste + mode compact du viewer) ; mutation dédiée dans
  `useDocumentActions` ; suivi « IA en direct » (badge d'étape extract/meta +
  polling 2 s) armé au SUCCÈS de la planification seulement — un 409
  (IA off/down) reste un message d'erreur, jamais un badge mensonger.
- **Docs** : `/analyze` documenté (docs/API.md).
- **Tests** : `test_ai_analyze.rs` (8 tests — modes selon l'état, gardes
  403/404/409, courses PUT humain / doc-ia down) ; réparation au passage de
  la fixture `classify_traces_suggested_event` (test_ai_admin), obsolète
  depuis la bascule doc-ia v0.4 (stored_path suivi à la lettre). NB :
  `test_ai_classify` reste rouge sur main (échecs pré-existants indépendants
  de cette release, cf. registre des todos).
## [0.19.0] - 30 novembre 2026

### ⚡ Refonte ergonomique des 3 vues (modale d'édition, tableau documents, types)

- **Modale d'édition** en `hub-modal--lg` (720 px) à 2 colonnes responsive
  (« Document » / « Dates & cycle de vie », retour 1 colonne < 640 px) :
  sections titrées, pastille « +1 an » compacte à côté de la date de purge.
  Logique et dirty-tracking du PUT inchangés (rétention conditionnelle,
  identité par paires ext_kind/ext_id, `initialSection="metadata"` conservé).
- **Tableau documents** : les étiquettes de métadonnées (MetaChips) quittent
  la colonne Type pour une colonne « Métadonnées » dédiée (≤ 3 + « +N »,
  infobulle valeur conservée) ; indicateur IA réduit à un point de 7 px
  (suppression des icônes Bot/Sparkles, provenance IA détaillée dans le
  panneau du viewer). **Mode compact automatique en visualisation PDF**
  (split ≥ 821 px) : `table-layout: fixed` + troncatures ellipsis, 1 étiquette
  + « +N », colonnes Statut/Rétention/Indexation masquées, badges d'alerte
  d'échéance retirés et **toutes les actions regroupées dans le menu « … »**
  — zéro scroll horizontal ; colonnes et boutons complets hors viewer et en
  empilement < 820 px (`minmax(0, 1fr)`).
- **Types de documents** : gestion d'ordre retirée de l'UI (colonne et champ
  formulaire), tri alphabétique par libellé partout
  (`ORDER BY actif DESC, lower(libelle) ASC, code ASC`) ; nouvelle colonne
  **« Champs IA »** cliquable (compteur `meta_schema`, ouvre l'édition du
  type directement sur la section champs suggérés, y compris « 0 champ »).
  Le PUT d'un type renvoie toujours `sort_order` tel quel (le backend fait
  `unwrap_or(0)` : omettre le champ réécrirait 0 silencieusement).
- Tests d'ordre réécrits (tri alpha du seed + `sort_order` inversé
  volontairement ignoré), `docs/API.md` à jour ; spec et plan
  `docs/superpowers/` versionnés.

## [0.18.0] - 30 novembre 2026

### ⚡ Bascule du moteur IA vers doc-ia (service partagé du parc)

- **Plus de conteneur Ollama local** : le worker envoie chaque nouveau
  document au service **doc-ia** du parc via M2M (discovery Hub) — POST
  analyse (fichier + profil : catégories filtrées par domaine, champs du
  `meta_schema`) puis polling asynchrone (patience totale
  `GED_AI_TIMEOUT_MS`, défaut 60 s). Le service fait lui-même
  extraction/OCR/vision (modèle vision côté doc-ia 0.4.0).
- **Gardes inchangées** : le code renvoyé est revalidé dans le catalogue
  (défense en profondeur), UPDATE gardé par `type_id IS NULL` ; titre
  humain jamais écrasé (`titre = filename`), dates seulement si vides,
  clés du schéma seulement si absentes ; le modèle ne fait jamais
  autorité, toute validation reste humaine (flags + events inchangés).
- **RGPD** : réponse doc-ia stockée SANS le texte extrait (nouvelle table
  `ai_suggestions`, migration 012, CASCADE au hard-delete du sweep) ;
  rétention recalculée après toute écriture IA (miroir typage manuel).
- **Supervision** : `/api/admin/ai/status` sonde désormais `GET
  /api/v1/models` du service (modèle actif/installés, Ollama joignable) ;
  `/api/admin/ai/stats` inchangé (`ai_events`, vrais taux).
- **Dépendance déclarée** au Hub (`depends.yaml` : file-transfert,
  proxy-metier, doc-ia) — alimente le dashboard dépendances.
- **Nettoyage du moteur local** : conteneur `ai` + volume `ollama_data`
  supprimés du compose (plus de profil `ai`, plus de `make ai-pull`) ;
  client Ollama/vision retiré du backend ; settings réduits à
  `GED_AI_ENABLED` (défaut 0) + `GED_AI_TIMEOUT_MS` (défaut 60000).
- **Best-effort absolu** : doc-ia down / timeout / analyse en erreur ou
  `skipped` → document sans type ni suggestions, ingestion/OCR/recherche/
  purge 100 % nominales (jamais d'échec d'ingestion).
- **Prérequis** : doc-ia 0.4.0+ déployé et enregistré au Hub.

## [0.17.0] - 30 novembre 2026

### ⚡ IA en direct sur la liste des documents (badge d'étape + étiquettes de métadonnées)

- **Badge pulsant d'étape** dans la colonne Type pendant le traitement du
  worker (« Extraction du texte… » → type posé avec icône Bot → « Métadonnées
  en cours… ») pour les documents déposés dans la session ; disparition à la
  finalisation (`aiMetaSuggested`/`metadata` non vide) ou après 5 min
  (garde-fou IA désactivée/erreur). Animations limitées à `opacity` /
  `transform` (charte perf).
- **Étiquettes de métadonnées** sous le badge de type (nouveau composant
  `MetaChips`) : ≤ 3 chips bleu IA (libellé du `meta_schema`, fallback clé
  brute hors schéma), étincelle sur les clés écrites par l'IA (`aiMetaKeys`),
  pastille `+N` ouvrant le viewer (panneau métadonnées complet via le clic
  ligne). Apparition animée (`ged-chip-in`).
- **Infobulle « champ : valeur »** portée au body (`createPortal`, position
  fixed mesurée après montage, clamp viewport + bascule au-dessus) — visible
  au survol ET au focus (chips `tabIndex=0`, `aria-label`, Échap) ;
  insensible au wrapper `overflow-x: auto` du tableau et au split view étroit
  (`.ged-viewer-split`).
- **Polling ciblé** : `refetchInterval` (forme fonction) ~2 s sur la query
  documents tant qu'un document déposé dans la session (ids « surveillés »
  issus de la réponse d'upload) attend son type ou ses métadonnées — helpers
  purs `frontend/src/lib/aiLive.js` (`aiPhase`/`computeProcessing`/
  `pruneWatched`/`registerUploaded`, smoke `frontend/scripts/smoke-ailive.mjs`) ;
  auto-stop à la finalisation, prune des ids finalisés/expirés/hors page.
- **Limitation v1 actée (revue)** : pas de live IA en mode recherche Meili —
  les hits n'embarquent pas `metadata`/`aiMetaSuggested`/`aiMetaKeys`
  (garde G2 backend) : court-circuit `searchMode` (ni badge ni polling).
  V1.1 tracée : assouplir G2 sélectivement dans
  `SEARCH_ATTRIBUTES_TO_RETRIEVE`.
- Attribution vérace : icône Bot + title « proposé par l'IA » uniquement si
  `aiSuggested` (dépôt typé manuellement ≠ provenance IA).
- Frontend uniquement (`DocumentsView`/`DocumentsTable`/`MetaChips`,
  styles tokens `--hub-*`, classes `ged-*`) ; zéro modification
  backend/nginx/cache ; queryKeys TanStack inchangés ; `DocumentsTable`
  nouvelle prop `processing` (Map id→phase, défaut vide — DeadlinesView
  inchangée). Filet : smoke aiLive + `lint-classes` + cycle atelier
  (7/7 checks UI validés).

## [0.16.1] - 30 novembre 2026

### ⚡ Statut IA admin : URL réelle du conteneur affichée

- `GET /api/admin/ai/status` expose désormais `url` (GED_AI_URL réellement
  sondée, trimée) dans les trois branches de réponse (désactivé, conteneur
  down, opérationnel) — jusqu'ici le panneau admin affichait le placeholder
  littéral `{GED_AI_URL}` codé en dur faute d'URL dans la réponse.
- Panneau Admin → IA : l'URL affichée vient de la réponse du backend,
  fallback `GED_AI_URL` si la clé est absente (déploiement défilant).
- Tests : assertion `url` dans les 3 tests de statut (up / down / disabled).

## [0.16.0] - 30 novembre 2026

### ⚡ Panneau métadonnées viewer (badges IA par champ) + métadonnées cherchables

- **Panneau lecture seule** sous la prévisualisation du viewer : fiche
  (titre/dates) + champs `metadata` dans l'ordre du `meta_schema` du
  type (libellés du schéma, fallback clé brute hors schéma), états vides
  distincts (typé sans schéma / sans type / aucune valeur). Bouton
  « Modifier » (manager) rouvrant le dialogue d'édition existant ancré
  « métadonnées ». Données via `GET /api/documents/{id}` (jamais les
  hits Meili) ; invalidation `['document']` du dialogue → refresh
  automatique du panneau après sauvegarde.
- **Suivi d'origine IA par champ** : colonne `documents.ai_meta_keys`
  (migrations 010 + 011). `extract_meta` marque chaque clé écrite DANS
  le même UPDATE gardé (atomicité gratuite) ; un PUT humain évique
  EXACTEMENT les clés modifiées (titre/dates par champ, metadata par
  diff clé à clé, vidage → toutes les anciennes clés). **Pas de
  backfill** (revue finale : l'upload est un troisième écrivain —
  aucune valeur du corpus pré-010 n'est prouvée IA ; anti-goal
  « jamais de badge IA sur une valeur humaine »). Badge « ✦ IA » =
  fond primaire doux ; absence de badge = valeur humaine (code
  couleur, design 2026-11-30 §12).
- **Indexation Meili des métadonnées** (recherche globale) : `metadata`
  poussé dans le doc indexé + `searchableAttributes` += « metadata »
  (Meili aplatit les objets imbriqués — aucun couplage au schéma des
  types) ; `metadata` JAMAIS renvoyée dans les hits (garde G2
  inchangée). Sync Meili sur édition humaine titre/dates/metadata
  (job `sync` seul — pas de réextraction). Repli SQL dégradé inchangé
  (q ne cherche pas metadata — miroir text_content).
- Tests : 238 verts (pins settings/payload/hits, éviction ciblée,
  vidage→réaddition, metadata identique, sync PUT, migrations
  010/011) ; validé en atelier sur clone DB réel (migrations rejouées
  + corpus, settings Meili live, bundle frontend).

## [0.15.0] - 30 novembre 2026

### ⚡ IA vision sans OCR — classification et métadonnées sur les scans

- Un document **sans texte extractible** (scan sans couche texte —
  extraction vide, `Text("")`) est désormais **classifié par l'image
  seule** et enrichi par le job `meta` (titre/dates/clés du `meta_schema`)
  — la garde « texte vide » de `classify_document`/`extract_meta` ne
  bloque plus quand l'image 1ʳᵉ page est disponible (prompt adapté :
  « Aucun texte extractible — à partir de l'image »).
- Sans texte **ni** image (rasterisation impossible), l'IA s'abstient
  (best-effort inchangé) ; le garde `titre = filename`, la re-validation
  catalogue et toutes les protections 0.14.0 s'appliquent à l'identique.
- Statut de recherche inchangé (« Non texte » = pas de plein-texte Meili).
- Tests : 3 tests directs (classify vision sans texte, abstention sans
  texte ni image, meta vision sans texte) + 1 end-to-end poppler/
  tesseract réels (scan → classé → titré → daté).

## [0.14.0] - 30 novembre 2026

### ⚡ Correction des documents, IA v2 (vision + métadonnées), liste compacte

- **Rattachement identité modifiable** (PUT `/api/documents/{id}` :
  `ext_kind`/`ext_id` en dual_option pair — détachement/changement avec
  résolution serveur fail-closed miroir upload, cohérence type/kind
  re-validée sur le kind effectif, réindexation Meili sur tout changement
  d'identité) : un bulletin mal classé se corrige désormais en deux clics
  sans re-déposer.
- **IA v2** : classification **vision** (`qwen2.5vl:7b` par défaut — image
  de la 1ʳᵉ page via pdftoppm borné 30 s ; fallback texte seul uniquement
  sur rejet 4xx ; timeout sans retry) + nouveau job **`meta`** (titre /
  dates / clés `meta_schema` suggérés à la PREMIÈRE extraction uniquement,
  jamais sur réindexation ; écritures gardées : titre humain jamais
  écrasé, dates si vides, clés absentes ; flag `ai_meta_suggested` +
  recompute RGPD + sync Meili). Migration 009 additive
  (`documents.ai_meta_suggested`, `document_types.meta_schema`, CHECK
  `jobs.job_type` +`'meta'`) ; défauts `GED_AI_MODEL=qwen2.5vl:7b`,
  `GED_AI_MAX_TEXT_BYTES=8000` (settings + compose alignés).
- **Titre optionnel au dépôt** mono-fichier (backend déjà accepté, champ
  UI ajouté).
- **Liste compacte** : clic sur la ligne = visualiser (clavier Enter/
  Espace, garde anti-clic-action), actions réduites à Télécharger +
  Modifier + menu « … » (popover sans lib, Échap/clic-extérieur), colonnes
  9 → 7 (taille + déposé fusionnés dans le sous-titre) — plus d'ascenseur
  horizontal.
- **Menu contextuel clic droit** : « Modifier le type » (retype rapide
  PUT immédiat, erreurs affichées dans le menu) et « Modifier les
  métadonnées » (dialogue ancré sur la section) + champs suggérés par type
  (`meta_schema` éditable dans l'Admin, préremplissage de l'éditeur).
- Tests : +24 backend (rattachement dual_option/fail-closed/cohérence,
  vision payload + fallbacks, job meta et ses gardes, meta_schema,
  flag IA meta) ; pins shapes étendus proprement.

## [0.13.1] - 29 novembre 2026

### 🩹 Retrait du titre et de l'identité user du header de page

- Depuis l'arrivée du Header global socle (0.12.0), le titre « GED »
  s'affichait en double et l'identité user (sub + rôle) n'apportait
  rien — retirés ; le Header global fait foi.
- Le header de page et la navigation d'onglets sont conservés ;
  `user` retiré du destructuring useAuth (devenu inutilisé).
  Vérifié : vite build OK, chaînes « · manager » / « · consultation »
  absentes du bundle, onglets présents.
## [0.13.0] - 29 novembre 2026

### 📥 Dépôt en masse — doublons ignorés, 1000 fichiers

- **Les doublons de contenu ne bloquent plus** : un fichier au contenu
  identique à un document existant (SHA-256, périmètre GLOBAL, vivants
  uniquement) est **ignoré** — le reste du dépôt part normalement. Intra-lot :
  le premier est gardé, les suivants ignorés. L'ancien 409 bloquant disparaît.
- **Réponse 201 en enveloppe** `{"items": [...], "skipped": [...]}` : chaque
  fichier ignoré est rapporté (filename, reason `duplicate_existing` /
  `duplicate_in_batch`, id + titre du doublon **uniquement si visible dans
  les habilitations du déposant** — revue cloisonnement).
- **Limite par défaut 10 → 1000 fichiers** par dépôt
  (`GED_MAX_FILES_PER_UPLOAD`, env explicite toujours respectée) ; le
  traitement reste une file asynchrone (worker).
- **Front** : découpage automatique en sous-lots ≤ 100 fichiers / ≤ 500 Mo,
  envoi séquentiel avec progression (« Lot 2/10 »), avertissement listant
  chaque doublon avec bouton **« Visualiser »** (ouvre le document existant
  dans le viewer embarqué pour comparaison).
- Mode VERSION (avenant avec `parent_document_id`) : exempt de dédoublonnage
  (un contenu identique au parent est un acte archivistique volontaire).
- Aucune migration. Suite 203/203 DB réelle, revue finale indépendante
  (C1 front + I1 cloisonnement corrigés avant merge).

## [0.12.0] - 29 novembre 2026

### ✨ Shell socle complet — Header version/dark mode/déconnexion

- `App.jsx` : Header socle (`components/Header.jsx`) en premier enfant de
  `.hub-shell` — badge version, statut Hub, dark mode persisté
  (`data-theme` + localStorage), Connexion/Déconnexion ; MessageArchive
  en flottant. Vues GED (dashboard, documents, échéances, admin) et header
  de page inline inchangés.
- `styles/index.css` : barre du header global ciblée
  `.hub-shell > header:not(.hub-container)` — le header de page inline
  (`<header className="hub-container">`, rendu via fragment) est aussi
  enfant direct de `.hub-shell` et doit rester intact ; `.loading`.
  Tokens `--hub-*` uniquement.
- `main.jsx` inchangé (contrat CSS `styles.css` déjà importé).
- Parité HUBapp_TEMPLATE_base (routes/root.jsx). Vérifié : npm ci + vite
  build OK (1657 modules).
## [0.11.0] - 29 novembre 2026

### 🧱 Socle 2.41.0 (fork template Rust)

- **Pin socle** : `APP_SOCLE_TARGET` 2.38.0 → 2.41.0 (`.env.example` + `.env`,
  clé socle uniquement) — déclaré au runtime via `/api/health/detailed`
  (`socle_version`). Le mécanisme fork est inchangé : crate `hub-client`
  vendored (backend/hub-client), snapshot socle/ resynchronisé.
- **Parité crate vérifiée** : la crate vendored 0.1.0 est fonctionnellement
  en sync avec HUBsocle/rust HEAD (tmp unique inter-conteneurs + register
  idempotent déjà vendored par fff7321/c5ad9d7) ; seuls des commentaires
  (neutralisation OSS 338180c) et le défaut local `HUB_TRANSFERT_SLUG`
  (file-transfert) diffèrent — écrasement non effectué, adaptations locales
  préservées.
- Aucun changement de code : pas de rebuild d'image requis (env de
  conteneurs mise à jour via compose).

## [0.10.0] - 29 novembre 2026

### 🤖 Tableau de bord IA admin

- **Onglet « IA » dans l'Admin** (garde ADMIN, 4e position) — vue
  consultative 100 % HUBCSS :
  - **Statut du service IA** : conteneur Ollama up/down + latence (sonde
    best-effort de l'api sous 2 s, jamais 500), modèles chargés (nom, VRAM,
    expiration keep-alive) et disponibles, modèle de classification actif ;
    `GED_AI_ENABLED=0` → réponse immédiate sans sonde ;
  - **Classification** : documents en attente de validation, suggestions
    posées, corrigées, **vrai taux d'acceptation**, qualité par type
    (badges ≥ 80 % vert / sinon orange).
- **Migration 008 `ai_events`** (additive, CASCADE sur suppression) :
  historique des événements — `suggested` (worker à la classification
  réussie), `accepted` / `corrected` / `cleared` (première modification
  humaine du type via PUT ; le type_code tracé est l'ANCIEN pour
  accepted/cleared, le NOUVEAU pour corrected). Écriture best-effort
  (jamais bloquante). Sauvegarde/restauration Hub automatique (découverte
  information_schema).
- **Endpoints ADMIN** `GET /api/admin/ai/status` et `GET /api/admin/ai/stats`
  (garde ADMIN front/back) : tous les comptes portent sur les documents
  vivants uniquement (`deleted_at IS NULL`) ; erreur SQL → 500
  `detail_response` (convention endpoints DB — revue I1 : jamais de zéros
  fabriqués) ; le « jamais 500 » reste réservé à la sonde Ollama.
- Front : pas de polling automatique (chargement à l'ouverture + bouton
  Actualiser) ; `package-lock` resynchronisé sur 0.9.0 (dérive pré-
  existante). Validé : suite 196/196 DB réelle, cycle Docker (migration
  008 au boot), revue finale indépendante (0 critical après correctif I1).

## [0.9.0] - 29 novembre 2026

### 🗂️ GED générique — types optionnels et aperçu images

- **Type de document optionnel** : un dépôt sans type est possible (badge
  « Sans type », filtre dédié liste + recherche, édition vidable) — les
  documents sans type restent visibles par tous (aucun cloisonnement).
- **Type par fichier en multi-dépôt** : un type global « appliqué à tous » +
  override par fichier via `type_ids` (JSON aligné sur l'ordre des fichiers) ;
  rétro-compatible `type_id` unique (un seul appel HTTP conservé : atomicité
  + dédoublonnage SHA-256 intra-lot).
- **Catalogue élargi** (+10 types : Facture, Devis, Attestation, Bulletin de
  salaire, Certificat, Pièce d'identité, RIB, Courrier, Assurance, Autre) —
  toujours éditable dans l'Admin ; migration 006 additive (FK nullable).
- **Aperçu images** dans le viewer embarqué (PNG/JPEG/WebP/GIF), zoom
  partagé avec le PDF, aucune animation.
- **Retrait des mentions sectorielles** : l'app s'intitule « GED ».
- Sémantique API détaillée : `sans_type`, PUT `type_id: null` (vidage),
  visibilité « sans type = both », rétention des docs non typés (jamais
  purgés automatiquement).

### 🤖 Classification IA v1 — conteneur dédié (Ollama)

- **Conteneur `ai` dédié** (Ollama 0.40.19, GPU NVIDIA réservé, réseau
  interne, aucun port publié, modèles persistés en volume) — OPT-IN par
  profil compose (`COMPOSE_PROFILES=ai` + `GED_AI_ENABLED=1` +
  `make ai-pull`) : sans activation, comportement strictement identique.
- **Classification à la première extraction** des dépôts sans type :
  catalogue filtré par cohérence d'identité (`ext_kind`, miroir
  `check_coherence`), réponse revalidée côté worker (le modèle ne fait
  jamais autorité), UPDATE gardé anti-course (`AND type_id IS NULL`).
- **Type posé automatiquement + flag `ai_suggested`** (badge avec icône
  dans la liste) : la première modification humaine du type (changement
  ou vidage via PUT) fait tomber le flag ; les documents déjà typés ne
  sont jamais re-classés (garde `text_content IS NULL`).
- **RGPD identique au typage manuel** : `retention_until` recalculé par
  `recompute_for_document` avant la synchro Meili.
- **Best-effort absolu** : IA en panne/timeout/réponse malformée → `warn!`
  + document sans type, ingestion et recherche jamais bloquées (miroir
  sémantique Meili dégradé). `OLLAMA_KEEP_ALIVE=30m` (modèle chaud),
  timeout `GED_AI_TIMEOUT_MS=10000`, extrait `GED_AI_MAX_TEXT_BYTES=4000`.
- Migration 007 (`documents.ai_suggested`), champ API `aiSuggested`,
  settings `GED_AI_*`, cible `make ai-pull`, README « Classification IA
  (v1) ». Validé en réel : GPU RTX 3090 (`cap_drop: ALL` suffisant),
  classification 224 tok/s à chaud, panne IA sans impact.

## [0.8.0] - 28 novembre 2026

### 📄 Viewer PDF embarqué + surlignage de recherche

- **PdfViewer pdf.js côté client** (`frontend/src/components/PdfViewer.jsx`) :
  action « Visualiser » sur les PDF de la liste (`DocumentsTable`), rendu
  page à page (canvas), zoom, navigation, chargement authentifié via
  `authFetch` (Bearer → blob), cleanup `AbortController` + `destroy` au
  démontage et au changement de document.
- **Snippets Meilisearch** dans les résultats : `_formatted` (highlight
  `<mark>` + crop 30 mots) recopié en `hit.snippet` par le backend
  (`attach_snippet`, transport épinglé par tests), rendu littéral côté front
  (split sur les balises, jamais `dangerouslySetInnerHTML`).
- **Surlignage des occurrences** du terme recherché dans le viewer :
  normalisation NFD/sans diacritiques + `indexOf`, overlays canvas, cache
  texte par document, cap 200 pages.
- **nginx : location `.mjs`** placée AVANT la regex assets (worker pdf.js
  servi en `application/javascript`, tier immutable — asset haché) ;
  parité appliquée à `nginx-ssl.conf` (HTTPS).

### 🐞 Correctifs (retours utilisateur 28/11/2026)

- **Tableau de bord : total documents à 0 permanent** — la carte lisait
  `total` sur la liste, champ disparu du contrat keyset (vague 2, spec
  §3.2). Nouvelle route `GET /api/documents/stats` : compteur SQL dédié,
  mêmes filtres que la liste (`build_documents_filters` partagé),
  cloisonnement fail-closed identique (`Some([])` → 0 sans requête) ;
  test d'intégration dédié (`stats_counts_documents_by_status`), doc
  `docs/API.md` (« Compter les documents »). La liste ne ré-embarque PAS
  de total (contrat intact, épinglé par test).
- **Recherche : faux positifs typo** (« marie » matchait « matière » :
  défaut Meili 1 typo dès 5 caractères + préfixe du dernier mot →
  `matiè` à distance 1) — `typoTolerance.minWordSizeForTypos.oneTypo`
  5 → 7 dans `meili.rs::ensure_settings` (vérifié sur index jetable :
  vrai « Marie » toujours trouvé, « matière » toujours atteignable).
- **Viewer : message 404 explicite** quand le fichier est absent du
  volume (« Fichier introuvable sur le serveur — le document doit être
  re-déposé ») au lieu du générique « Chargement impossible (erreur
  404) ». Cause terrain : `GED_STORAGE_DIR` pointait sur un répertoire
  volatile vidé — les déploiements doivent viser un chemin persistant.

---

## [0.7.1] - 27 novembre 2026

### 🖥️ Affichage des notifications Hub (feuille CSS du socle)

- **Import `@poulidor/hub-socle/styles.css` dans `frontend/src/main.jsx`** :
  application du contrat CSS socle ≥ 2.39.0 (REFERENCE-APP-FINE.md §5.7) —
  les classes émises par les composants JSX du paquet (`message-banner*`,
  `login-prompt`, `data-*`) ne figurent pas dans le build HUBCSS.
- Symptôme : le `MessageBanner` (panneau des notifications Hub reçu via
  SSE) était monté dans `App.jsx` mais rendu sans style — notifications
  invisibles pour l'utilisateur. L'import est placé après les liens
  design-system (`index.html`) et avant le CSS applicatif
  (`styles/index.css`) pour respecter la cascade.

---

## [0.7.0] - 24 novembre 2026

### 🔐 Boot multi-instances sans churn d'identité M2M

- **Volume partagé `hub_shared_state`** : nouveau volume nommé monté sur
  `/app/storage` dans les services `api` ET `worker` — credentials M2M et
  lock registry du hub-client désormais partagés entre les instances
  (fin des resyncs croisés 401/register au boot multi-réplicas). Les
  uploads GED restent sur le bind `${GED_STORAGE_DIR}:/app/uploads`
  (inchangé).
- **Crate hub-client mise à jour** (re-vendor du socle 2.40.0, parité
  octet-pour-octet) : écritures atomiques (credentials + cache JWKS,
  tmp+rename, mode 0600 avant rename, tmp unique inter-conteneurs),
  resync sous flock avec adoption du fichier partagé (anti-ré-émission
  croisée), register idempotent via le header
  `X-Hub-Register-Idempotent: 1` + gestion de la réponse
  `secret_rotated: false` (aucune rotation côté Hub quand l'identité est
  déjà la bonne). Self-healing existant (409 → recover, regenerate-secret,
  404 purge) inchangé en filet.
- **Env optionnelle `HUB_CLIENT_STORAGE_DIR`** : surcharge du répertoire
  registry (défaut `/app/storage` inchangé). Apps mono-instance non
  affectées.
- **Config app migrée côté app** : les 13 champsGED historiquement
  injectés dans la crate vendue (`ged_*`, `meili_*`) vivent désormais
  dans `GedSettings` app-side (parité crate/socle restaurée).

## [0.6.1] - 24 novembre 2026

### ⚡ Suivi vague 2 — auto-scaling de la concurrence + polish reviews

- **Auto-scaling in-process (ACTIF PAR DÉFAUT)** : la concurrence d'extraction
  du worker suit la backlog pending — repos = `GED_WORKER_CONCURRENCY_MIN`
  (défaut 1), pic = `ceil(pending/batch)` borné `GED_WORKER_CONCURRENCY_MAX`
  (défaut 4, borné 1..=8) : un dépôt massif déclenche la concurrence
  maximale sans intervention, le calme rend CPU/RAM. UNE requête `count(*)`
  par cycle sur l'index partiel `idx_jobs_state` ; erreur DB → concurrence
  au repos (jamais de pic fantôme). `GED_WORKER_AUTOSCALE=0` rend la
  concurrence fixe (`GED_WORKER_CONCURRENCY`, comportement 0.6.0).
- **Les 6 minors déférés de la vague 2 appliqués** : drop-guard sur le lock
  advisory du sweep (une panic ne laisse plus le lock résiduel sur la
  connexion poolée — purge RGPD protégée ; test de libération sur PG réel) ;
  rustdoc `claim_job` (jamais en production à côté du claim batch — lease
  NULL) ; parenthésage explicite des branches OR du WHERE de claim ; pin
  shape keyset sur chaque page du fenêtrage ; garde anti-doublon `pushCursor`
  (front) ; `#![allow(dead_code)]` du harness (sortie de test propre).
- **Issue socle/Hub documentée** (`docs/issues/2026-11-24-m2m-boot-race.md`)
  : course d'identité M2M au boot multi-instances — mécanisme, logs
  verbatim, 4 pistes de correction arbitrées, reproduction, critères
  d'acceptation (comportement convergent, non bloquant).
- Tests : 160 passed / 0 failed / 1 ignored (bench volontaire) — +1 test
  drop-guard, +2 tests auto-scaling (courbe + flag) ; front build +
  lint-classes OK.
- **Déploiement** : `docker compose up -d` suffit (l'auto-scaling est actif
  par défaut) ; `--scale worker=N` reste disponible pour les pics extrêmes.

---

## [0.6.0] - 23 novembre 2026

### ⚡ Vague 2 « montée en charge » — pool OCR dédié + pagination keyset

- **BREAKING — pagination keyset sur `GET /api/documents`** : réponse
  `{items, next_cursor, has_more}` (plus de `total` ni `page`) ; param `page`
  retiré (ignoré si envoyé par un ancien client) ; `cursor` vide = première
  page (traité comme absent), illisible non vide → 422 « Curseur invalide » ;
  cursor = hex 16 caractères epoch-micros + id (52 car., format interne
  documenté). `page_size` défaut 20 / cap 100 inchangés. Le COUNT coûteux
  (et son bug « count avalé → total=0 ») disparaît ; fenêtrage tuple
  `(created_at, id) < cursor`, tiebreaker `id` (ni trou ni recouvrement à
  `created_at` identique). **Front migré** (mode liste : précédent/suivant +
  « fin de liste ») ; **mode `/search` inchangé** (Meili natif + repli SQL
  offset, shape `{items, total, page, page_size, facets, degraded}`).
- **Worker dédié scalable** : nouveau service compose `worker` (même image,
  `GED_WORKER_ONLY=1`, RAM 2G, sans ports ni healthcheck, `container_name`
  omis pour permettre le scale) — l'api n'ingère plus (`GED_WORKER_ENABLED=0`,
  reste 512M). Scaling : `docker compose up -d --scale worker=N`.
- **Baux de jobs (lease)** : `jobs.claimed_by` + `jobs.lease_until`
  (migration 005 idempotente) ; le claim pose un bail
  (`GED_WORKER_LEASE_SECONDS`, défaut 900, borné 60..=3600) et reprend les
  orphelins `running` à lease **expiré ou NULL** (upgrade 0.5.x) — le reset
  orphelin global au boot est supprimé. Dépassement de lease = double
  traitement possible mais idempotent (extraction réécrit le même texte,
  sync re-push la même ligne Meili).
- **Sweep RGPD sous advisory lock** (`pg_try_advisory_lock(hashtext(
  'ged-am:sweep'))`, session-scoped sur connexion dédiée, detach+close si
  unlock non confirmé) : une seule purge à la fois en N instances.
  `GED_WORKER_INSTANCE_ID` (défaut HOSTNAME → uuid4) identifie le claimant.
- **Index** `idx_documents_keyset ON documents (created_at DESC, id DESC)
  WHERE deleted_at IS NULL` — supprime aussi le sort complet actuel de la
  liste (aucun index sur `created_at` avant).
- **Filtres partagés** : `build_documents_filters`/`bind_filters` extraites —
  liste keyset et repli `/search` produisent le même WHERE/binds (fail-closed
  habilitations inchangé).
- **Docs** : README (knobs `GED_WORKER_ONLY`/`GED_WORKER_LEASE_SECONDS`/
  `GED_WORKER_INSTANCE_ID`, section « Scaling ingestion », note lease
  idempotent), `.env.example`, `docs/API.md` (contrat keyset + breaking
  encadré + recette de navigation cURL).
- Tests : 157 passed / 0 failed / 1 ignored (bench volontaire) — 7 nouveaux
  tests worker (lease/advisory/boot), 9 tests keyset, suites de liste migrées
  au contrat keyset ; front build + `make lint-classes` (0 classe fantôme).

---

## [0.5.1] - 23 novembre 2026

### ⚡ Outillage — `make lint-classes` fonctionnel (rattrapage template)

- La cible `make lint-classes` référençait `npm run lint:classes`, absent du
  `package.json` de l'app (et `frontend/scripts/lint-classes.mjs` jamais copié
  à l'instanciation depuis HUBapp_TEMPLATE_base) — la cible échouait depuis
  l'origine (constat lors de la vague 1).
- Rattrapage ciblé (miroir du template courant) : `frontend/scripts/
  lint-classes.mjs` (zéro dépendance externe ; contrat HUBCSS/CASCADE :
  classes JSX absentes du build seed `design-system/current/global.css` +
  CSS applicatif, et resets universels hors `@layer`) + entrée npm
  `lint:classes`.
- Premier passage : 294 classes connues · 21 fichiers scannés · 60 utilisées —
  ✅ aucune classe fantôme.
- Pas de changement runtime (outillage dev uniquement) — pas de rebuild
  d'image requis.

---

## [0.5.0] - 23 novembre 2026

### ⚡ Vague 1 « ouverture » — BUG-01 type_code, ingestion batch, supervision deps

- **BUG-01 corrigé (bloquant l'ouverture aux utilisateurs)** : le `code` d'un type
  de document alimente le chemin de stockage (`{kind}/{ext_id}/{type_code}/…`) ;
  sans validation, un code hostile (« contrat spécial », `../escape`, `CDI/CDD`,
  65+ chars) était créable puis cassait ses uploads en 422 « Chemin hors du
  répertoire de stockage » (PathEscape), détecté tard côté utilisateur.
  POST/PUT refusent désormais tout code hors `^[A-Za-z0-9][A-Za-z0-9-]{0,63}$`
  (422 shape pydantic v2 `string_pattern_mismatch` ; miroir exact
  `is_safe_component` storage.rs) ; front TypeForm (pattern + hint + bouton
  désactivé) ; format documenté docs/API.md. Les codes legacy non conformes
  (sans documents) restent listés mais sont bloqués au re-save jusqu'à
  renommage.
- **Batch-claimer ingestion** (dépôts initiaux massifs) : le worker claim un
  BATCH de jobs par cycle (`GED_WORKER_BATCH_SIZE`, défaut 8, borné 1..=100) et
  les traite avec une concurrence bornée (`GED_WORKER_CONCURRENCY`, défaut 2,
  borné 1..=8) sous sémaphore tokio (tesseract CPU-bound, container 512M).
  SKIP LOCKED, sélection `created_at` (re-tri côté Rust : `RETURNING` ne
  garantit pas l'ordre) et backoff `attempts*10 s` inchangés ; panics isolées
  par task, la boucle ne crash jamais. Knobs lus côté app (hub-client vendu,
  pas de divergence socle), parse défensif (`parse_usize_env`). Bench local
  (300 PDFs réels) : 48,3 → 196,5 jobs/s de traitement (×4,1), hors gain de
  latence du poll court. `run_once` (1 job) conservé pour le harness de tests.
- **Fix no-op compose** : les variables `GED_*` du `.env` (`GED_WORKER_POLL_MS`,
  `GED_OCR_*`, `GED_TEXT_MAX_BYTES`, …) n'atteignaient JAMAIS le container —
  les 9 sont câblées dans `api.environment` (`${VAR:-défaut}`) ; `.env.example`
  + README documentés (knobs batch/concurrence, note d'effectivité après
  `docker compose up -d`).
- **Supervision `/api/health/deps`** (route app-side — socle intact) : sonde
  PostgreSQL (`SELECT 1`) + Meilisearch (`GET /health`), timeout 2 s chacune,
  répond TOUJOURS 200 avec `status: degraded` dès qu'une dépendance est `down`
  — une panne de l'index n'est plus masquée par le repli SQL dégradé côté
  utilisateur. Public (convention socle `/api/health*`, exigence du healthcheck
  container) ; shape `{status, app, timestamp, checks:{postgres, meilisearch}}`
  avec `latency_ms` par sonde ; `make health-deps` ; docs/API.md + README
  (section Supervision, cron / uptime-kuma).
- **Outillage** : bench `#[ignore]` `bench_ingestion_throughput` (baseline
  vague 2, pool OCR N workers) ; ⚠️ constat préexistant hors périmètre : la
  cible `lint-classes` du Makefile référence `npm run lint:classes`, absent du
  `package.json` du template.
- Tests : 138 passed / 0 failed / 1 ignored (bench volontaire) — 18 suites, DB
  réelle jetable ; front build OK (1650 modules).

---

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

# Changelog - GED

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

### ⚡ GED v2 — conformité checklist (cloisonnement RH/Social, OCR, Meilisearch, versioning, RGPD)

Fond v1 (branche feat/ged-v1) : fiches clients/salariés, types paramétrables,
upload streamé anti-OOM, stockage externe confiné, échéances, partages
FileTransfert (M2M). V2 ci-dessous.

- **Cloisonnement RH / Social fail-closed** : table `user_domains`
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
