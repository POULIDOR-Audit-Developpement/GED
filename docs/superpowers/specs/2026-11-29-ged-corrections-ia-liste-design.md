# Design — GED : correction des documents (rattachement modifiable), IA v2 (7B vision + métadonnées), titre au dépôt, liste compacte, menu contextuel et métadonnées par type

Date : 2026-11-29 · Branche : `feat/ged-corrections-ia` · Statut : **approuvé** (utilisateur — choix d'approches, maquette liste, arbitrages de review)

## Intention et pourquoi

Quatre retours d'usage du jour, tous des verrous rencontrés en conditions réelles :

1. **Document mal classé incorigible.** Un bulletin de salaire déposé sans identité
   liée (document général) est classé « Facture » par l'IA. Impossible de le
   corriger : « Bulletin de salaire » est un type `applies_to='salarie'`, et la
   règle de cohérence (dépôt, PUT **et** catalogue IA) interdit un type réservé
   sur un document général — le type n'apparaît même pas dans la liste
   d'édition. Et l'identité liée n'est pas modifiable après dépôt (design du
   2026-11-22 : « le rattachement se gère au dépôt ou par versioning »).
2. **L'IA fait de mauvais choix.** Classification par `qwen2.5:3b-instruct`
   (1,9 Go, texte seul, 4 000 octets d'OCR). Or `qwen2.5vl:7b` (6,0 Go, vision)
   est **déjà téléchargé** dans le conteneur — la v2 prévue par le design IA du
   matin (additive : nouveau modèle + nouveau job) doit être câblée.
3. **Nom précis impossible au dépôt.** Le backend accepte déjà `titre` à
   l'upload (défaut = nom du fichier) mais le dialogue ne le propose pas.
4. **Liste illisible.** 9 colonnes et jusqu'à 8 boutons d'action par ligne →
   ascenseur horizontal permanent, actions tronquées. L'utilisateur veut des
   actions compactes et le **clic sur la ligne** pour visualiser.
5. **Métadonnées pénibles à saisir.** Demande explicite : un **menu contextuel
   clic droit** sur les lignes (modifier le type / les métadonnées en deux
   clics) et des **champs suggérés selon le type** (ex. Bulletin de salaire →
   mois, net à payer ; Facture → fournisseur, montant).

Décisions utilisateur (render pages du 2026-11-29) : **A** « Rendre l'identité
modifiable » (pas l'assouplissement de la cohérence) ; **C** « Câbler le 7B
vision + métadonnées » ; **titre au dépôt : oui** ; **liste compacte** (maquette
approuvée) ; **menu contextuel clic droit avec champs suggérés par type**. 
Arbitrages de review tranchés : job `meta` aux **nouveaux dépôts uniquement** ;
flag « proposé par l'IA » tombant **quand le champ change vraiment** ; fallback
texte seul **uniquement sur échec d'image** (timeout = arrêt).

## Goals

- **A** — Identité liée **modifiable après dépôt** : rattacher, changer,
  détacher depuis « Modifier le document ». La règle de cohérence
  types↔identités reste **intacte** ; la résolution identité reste **fail-closed
  serveur** (proxy-metier), identique à l'upload.
- **C** — Classification sur **qwen2.5vl:7b** (vision) + **nouveau job `meta`**
  d'extraction de métadonnées (titre suggéré, dates) appliqué selon la sémantique
  v1 : **auto + flag, jamais bloquant**.
- **Titre optionnel au dépôt** (mono-fichier).
- **Liste compacte** : clic sur la ligne = visualiser, actions réduites à
  2 boutons primaires + menu « … », plus d'ascenseur horizontal en desktop.
- **Menu contextuel clic droit** sur les lignes (type / métadonnées en tête)
  et **champs de métadonnées suggérés par type**, préremplis dans l'éditeur
  et remplissables par l'IA.

## Non-goals / anti-goals

- **Pas d'assouplissement de `check_coherence`** (option B écartée) : un type
  réservé exige toujours l'identité du bon kind — pas de bulletins sans
  salarié rattaché.
- Pas de renommage physique des fichiers déjà stockés (voir Approches).
- Pas de re-classification manuelle du corpus existant (v1.1, inchangé).
- L'IA ne fait **jamais** autorité ni jamais échouer l'ingestion (miroir v1).
- Pas de hover-reveal d'actions (perf/stabilité, tactile) ; pas de lib de menus.
- Pas de modification du schéma `jobs` (nouveau type `meta` dans la colonne
  kind existante, conformément au design v1 : « v2 additive »).

## Contraintes

- Backend Rust (axum + sqlx + PostgreSQL), migrations auto au boot, additive et
  idempotentes.
- Front React JSX + socle `@poulidor/hub-socle` + HUBCSS (tokens `--hub-*`,
  zéro valeur en dur, pas d'animation instable) ; conventions `.hub-*` existantes.
- IA best-effort : `GED_AI_ENABLED=0` → aucun changement de comportement ;
  panne/timeout IA → documents inchangés, ingestion nominale.
- Tests sans GPU/Ollama : wiremock (pattern v1, `GED_AI_URL` par test).
- RGPD : `recompute_for_document` reste déclenché après tout changement de
  type ; purge inchangée.
- Rasterisation PDF : la chaîne OCR existante (poppler/tesseract) fournit déjà
  la conversion page→image — pas de nouvelle dépendance.

## Approches (décisions + rejetées)

1. **Correction des mal-classés = A (identité modifiable)**, retenue.
   Rejetée B « assouplir la cohérence » : acceptable techniquement mais crée
   des documents « Bulletin de salaire » sans personne — données personnelles
   flottantes, incohérence du modèle métier.
2. **Rattachement modifiable sans toucher au disque.** Retenu : le PUT modifie
   les colonnes `ext_*` et laisse `stored_path` tel quel (le download lit
   `stored_path` en base — source de vérité ; l'arbo `general/none/...`
   historique reste valide). Rejeté : renommer le fichier + réécrire
   `stored_path` (risque FS pour zéro gain fonctionnel).
3. **IA = v2 complète (7B vision + job `meta`)**, retenue conformément au
   design v1 qui pré-payait l'additivité. Rejeté : rester sur le 3B (cause
   directe des erreurs) ; rejeté : câbler le 7B sans vision (le 7B est un
   modèle vision, l'apport layout est décisif facture vs bulletin).
4. **Titre au dépôt = champ mono-fichier uniquement.** Rejeté : titre global
   de lot (imposer le même titre à N fichiers n'a pas de sens).
5. **Liste = menu kebab « … »** après 2 boutons primaires. Rejetés :
   8 icônes nues sans chrome (toujours ~260 px, moins découvrable) ;
   hover-reveal (instable, tactile) ; déplacer les actions en début de ligne
   (plus gros churn visuel pour le même gain).
6. **Clic droit = menu complet + `meta_schema` par type.** Retenu : le clic
   droit ouvre le même menu que « … » avec deux entrées rapides en tête
   (« Modifier le type », « Modifier les métadonnées ») ;
   `document_types.meta_schema` (JSONB) liste les champs suggérés par type.
   Rejeté : menu minimal sans schémas — la demande explicite est « en fonction
   du type il faut ajouter des métadonnées ». « Modifier le type » = popover
   rapide (types permis, PUT immédiat) ; « Modifier les métadonnées » = dialogue
   d'édition ancré sur la section métadonnées.

## Le decided-how

### A — Rattachement identité modifiable (PUT)

- **Aucune migration** : `ext_source/ext_kind/ext_id/ext_nom/ext_prenom`
  existent (003), CHECK tout-ou-rien respecté en écrivant les 5 colonnes
  ensemble (détachement = 5 × NULL).
- **Backend** — `DocumentUpdate` (`documents.rs:1906`) étendu :
  `ext_kind`/`ext_id` en sémantique `dual_option` (absents = inchangés ;
  `null/null` = détacher → document général ; les deux = rattacher/changer).
  Résolution serveur **miroir de l'upload** (l.979-1023) : `resolve_by_id`
  proxy-metier → cache local → 422 fail-closed (« Identité inconnue / non
  vérifiable ») ; le client ne transmet jamais `ext_nom/ext_prenom` — snapshot
  rafraîchi par le serveur à chaque changement.
- **Cohérence** : `check_coherence` re-validée sur le kind **effectif après
  changement**. Si le PUT change l'identité sans `type_id` et que le type
  existant devient incohérent → **422 explicite** (« Type incohérent avec la
  nouvelle identité — changez aussi le type »). Le front enverra les deux
  ensemble dans le cas nominal (rattacher puis retyper).
- **Effets de bord** : `recompute_for_document` (existant) + réindex Meili —
  **à étendre** : le hook actuel ne réindexe que sur changement de type
  (`documents.rs:2220`) ; un PUT qui ne change QUE l'identité doit aussi
  réindexer (`ext_id`/`ext_kind` sont indexés).
- **Front `DocumentEditDialog`** : le bloc « Identité liée » lecture seule
  (l.222-251) devient le couple `PersonSearchField` + carte identité + bouton
  « Détacher » (miroir `DocumentUpload.jsx:368-419`). Le select de type se
  **refiltre en direct sur le nouveau kind** (état local `identity`, miroir
  `changeIdentity` l.151-168) ; warning de cohérence pré-PUT inchangé dans son
  principe. Le hint « non modifiable ici » disparaît.
- **Tests** : rattacher un général → type réservé OK dans le même PUT ;
  détacher avec type réservé restant → 422 ; identité inconnue → 422
  fail-closed ; snapshot `ext_nom` rafraîchi ; identité absente du PUT →
  inchangée (pin existant conservé) ; détacher avec type `both` → OK.

### C — IA v2 : classification 7B vision + job `meta`

- **Settings** : `GED_AI_MODEL` par défaut → `qwen2.5vl:7b` (déjà sur disque ;
  ajustable sans rebuild) ; `GED_AI_MAX_TEXT_BYTES` défaut 4000 → **8000** ;
  `GED_AI_TIMEOUT_MS` inchangé (l'instance de prod est déjà à 60000).
- **Classification (worker, `process_extract`)** : même point d'insertion et
  mêmes gardes que la v1 (première extraction, doc sans type, catalogue filtré
  `ext_kind`, revalidation serveur, garde anti-course). Nouveau : la requête
  chat joint **l'image de la 1ʳᵉ page** (rasterisation basse résolution ~100
  DPI via la chaîne poppler existante) quand le document est un PDF. Images
  non-PDF : le fichier est déjà une image → envoyée telle quelle (base64, API
  OpenAI-compatible d'Ollama). **Fallback texte seul UNIQUEMENT sur échec
  d'image** (rasterisation impossible, 4xx rejet d'image — couvre les
  déploiements restés sur un modèle texte seul) ; **timeout → warn + arrêt**
  (miroir v1 : pas de double attente quand le GPU est saturé). Jamais d'échec
  de job.
- **Nouveau job `meta`** (même colonne `job_type`, nouvelle valeur) enqueued
  **uniquement à la première extraction** (garde v1 stricte : les jobs
  `extract` de réindexation PUT/admin ne déclenchent JAMAIS `meta` — aucun
  passage rétroactif sur le corpus existant), quand la classification a
  **réussi** OU que le document était **déjà typé** à cette première extraction.
  Classification échouée → pas de `meta` (une seule tentative par ingestion).
  Le job s'occupe des métadonnées :
  - prompt : extrait texte (+ image 1ʳᵉ page) + les **champs suggérés du type**
    (`meta_schema`, section E) → réponse **JSON strict**
    `{"titre_suggere": string|null, "date_debut": "YYYY-MM-DD"|null,
    "date_fin": "YYYY-MM-DD"|null, "meta": {clé: valeur|null, …}}` — `meta`
    ne porte QUE les clés du schéma du type (absent si le type n'en a pas) ;
  - application **auto + flag** (sémantique v1) :
    - `titre` posé **seulement** s'il vaut encore le défaut (= filename) —
      jamais un titre humain ;
    - `date_debut`/`date_fin` posées **seulement** si vides ;
    - clés `meta` du schéma fusionnées dans `documents.metadata` **seulement
      pour les clés absentes** (jamais d'écrasement d'une valeur humaine) ;
    - `UPDATE ... WHERE id=$1 AND <garde>` anti-course sur chaque champ ;
    - nouvelle colonne `documents.ai_meta_suggested BOOLEAN NOT NULL DEFAULT
      FALSE` (**migration 009** — la 008 est prise par `ai_events` — additive) ;
      le CHECK de `jobs.job_type` est élargi additivement à `'meta'` ;
    - le flag tombe quand le champ concerné **change vraiment** : côté front,
      titre/dates passent en dirty-tracking (miroir `retentionUntil` — seuls
      les champs réellement modifiés partent au PUT) ; côté serveur, sémantique
      `dual_option` inchangée (présent = voulu) ; un PUT de `metadata`
      différent de la valeur stockée fait aussi tomber le flag (miroir
      `ai_suggested`) ;
  - puis `recompute_for_document` + enqueue `sync` (Meili indexe titre/dates).
  - Échec IA (timeout, 5xx, JSON invalide) → `warn!`, job terminé normalement,
    **aucune écriture** (miroir v1).
- **API** : `ai_meta_suggested` exposé dans les réponses documents ; PUT titre
  ou dates → flag tombé ; PUT sans ces champs → inchangé.
- **Front** : pas de nouveau badge bruyant — `title="Titre et dates proposés
  par l'IA — modifiez pour valider"` sur le titre quand `ai_meta_suggested`.
  Le panneau Admin IA : rien à changer (le modèle actif est déjà lu).
- **Tests wiremock** : meta happy (titre/dates posés + flag + sync enqueued) ;
  titre humain déjà posé → non touché ; dates déjà posées → non touchées ;
  timeout/JSON invalide → aucune écriture ; classification avec image (assert
  du corps capturé) ; fallback sans image ; PUT titre → flag tombé.

### Titre optionnel au dépôt

- `DocumentUpload` : champ « Titre » optionnel, **affiché et envoyé seulement
  quand la sélection contient exactement 1 fichier** (FormData `titre`) ;
  aucun changement backend (l.1079-1083 accepte déjà, défaut = filename).

### E — Menu contextuel clic droit + champs suggérés par type

- **Migration 009 (même fichier que `ai_meta_suggested`)** :
  `ALTER TABLE document_types ADD COLUMN IF NOT EXISTS meta_schema JSONB;`
  (NULL = pas de champs suggérés). Format : tableau
  `[{"key": "mois", "label": "Mois", "kind": "text|number|date"}, …]`.
- **Admin (`TypeForm`)** : éditeur simple des champs suggérés — lignes
  `clé | libellé | genre` ajoutées/retirées (détails d'UX au builder) ;
  POST/PUT les persistent avec le reste du type.
- **Éditeur de métadonnées (`DocumentEditDialog`)** : au montage, les lignes
  sont préremplies **dans l'ordre du schéma du type** (placeholder = libellé),
  suivies des paires personnalisées existantes (jamais perdues) ; l'ajout
  libre reste possible.
- **Menu contextuel** : `contextmenu` sur une ligne de `DocumentsTable` →
  même contenu que le menu « … » **plus deux entrées en tête** :
  « Modifier le type » (popover rapide : types permis pour le kind effectif ;
  clic = PUT `type_id` immédiat + invalidations — le flag IA tombe) et
  « Modifier les métadonnées » (ouvre le dialogue d'édition, focus sur la
  section métadonnées). Menu natif empêché uniquement sur les lignes ; le
  bouton « … » reste l'alternative clavier/tactile.
- **Tests** : schéma prérempli + paires personnalisées conservées ; PUT rapide
  de type (cohérence revalidée, flag tombé) ; menu contextuel (entrées,
  permissions `canWrite`, fallback « … »).

### Liste compacte (`DocumentsTable`)

- **Clic sur la ligne = visualiser** (`onView` si `isViewableDocument`, sinon
  `onOpen` pour les vues qui la passent — DeadlinesView). Accessible : la
  ligne est focusable (`tabIndex=0`, `role="button"` sémantique via Enter/
  Space) ; `stopPropagation` sur la cellule Actions et tout élément interactif
  (checkboxes, bouton réessayer) pour ne pas déclencher l'ouverture.
- **Suppression du bouton œil « Visualiser »** (redondant avec le clic ligne) ;
  `onOpen` garde son sens propre (« Voir dans les documents ») et devient le
  fallback du clic ligne.
- **Actions compactes** : primaires inline = **Télécharger** + **Modifier**
  (canWrite) ; tout le reste dans un **menu « … »** (Versions, Archiver/
  Désarchiver, Envoyer via FileTransfert, Supprimer en danger) : popover sans
  lib (état local, fermeture clic-extérieur/Échap, `aria-label`/`aria-expanded`),
  boutons `hub-button--sm`, tokens HUBCSS. Le bouton « Réessayer » d'indexation
  reste dans la colonne Indexation.
- **Colonnes 9 → 7** : « Taille » et « Déposé » fusionnées dans le sous-titre
  de la cellule Document (« par J. Dupont · 1,2 Mo · 12/11/2026 ») ; Échéance,
  Rétention, Statut, Indexation conservées. Objectif : zéro ascenseur
  horizontal à 1280 px.
- **Clic droit sur une ligne** : menu contextuel (section E) — mêmes entrées
  que le menu « … » + raccourcis type / métadonnées.
- `DeadlinesView` réutilise la table : comportement identique vérifié.

## Laissé au builder

- Détails des popovers kebab et clic droit (position, largeur, ordre final des
  entrées, focus management minimal, placement près du curseur) dans les
  conventions `.hub-*`.
- Éditeur admin des champs suggérés (lignes `clé | libellé | genre`) : markup
  et validation (clé ≤ 64 caractères, genre dans `text|number|date`).
- Comparaison JSONB « metadata changée » côté serveur pour la chute du flag
  `ai_meta_suggested` (égalité exacte suffisante).
- Prompt exact du job `meta` (français, JSON strict) et structs serde ; DPI
  exact de la rasterisation ; limite de taille d'image envoyée.
- Découpage exact des tasks (A / C / titre / liste) et séquencement des tests.
- Vérification finale : cycle `verify-feature` + checklist manuelle (mal-classé
  corrigé en 2 clics ; badge/title IA ; titre au dépôt ; liste sans ascenseur ;
  clic ligne ; menu « … »).
