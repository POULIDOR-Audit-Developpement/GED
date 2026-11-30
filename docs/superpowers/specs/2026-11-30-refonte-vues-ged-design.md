# Design — Refonte ergonomie des 3 vues GED

Date : 30/11/2026 · App : ged-am · Branche : `feat/refonte-vues-ged`

## Intention et pourquoi

Trois écrans de la GED sont denses ou mal hiérarchisés :

1. **Modale « Modifier un document »** (`DocumentEditDialog.jsx`) : un long formulaire
   vertical (titre → identité → type → dates → statut/purge → métadonnées → notes),
   dense, beaucoup de scroll, bouton « Prolonger d'un an » envahissant.
2. **Tableau des documents** (`DocumentsTable.jsx`) : les chips métadonnées vivent
   *dans* la colonne Type → colonne saturée ; indicateurs IA envahissants (icône `Bot`
   sur le badge type, icône `Sparkles` sur chaque chip IA) ; en mode prévisualisation
   PDF (volet droit ~44 %), la colonne Actions se tasse et passe sur deux lignes.
3. **Types de documents** (`AdminView.jsx` → `TypesPanel`) : colonne « Ordre » sans
   utilité réelle, aucune visibilité du nombre de champs suggérés IA (`meta_schema`)
   que chaque type possède.

## Décisions de l'utilisateur (page de choix du 30/11/2026)

| Écran | Décision |
|---|---|
| Modale | **Option B** — modale large `hub-modal--lg` (720 px), 2 colonnes |
| Indicateur IA | **Option A** — point discret (dot), plus d'étincelles |
| Actions en mode viewer | **Option A** — colonnes dégradables + actions nowrap ; précision utilisateur : le menu « … » conserve les actions *additionnelles* |
| Compteur champs IA | **Option B** — compteur cliquable (ouvre l'édition du type) |

Approche écartée : onglets dans la modale (champs cachés → risque d'enregistrer sans
avoir tout vu).

## Goals / non-goals / anti-goals

**Goals**
- Modale plus compacte et lisible (2 colonnes + sections titrées).
- Colonne « Métadonnées » dédiée dans le tableau ; indicateur IA discret (dot) ;
  actions sur une ligne garantie en mode viewer.
- Types : colonne Ordre supprimée de l'UI, tri alphabétique par libellé partout,
  colonne « Champs IA » cliquable.

**Non-goals**
- Pas de refonte du PdfViewer, de la recherche à badges, ni du dépôt de documents.
- Pas de changement du dirty-tracking du PUT ni de la sémantique métadonnées.
- `sort_order` reste en base et dans l'API (aucune migration) ; on ne l'expose plus
  dans l'UI et on ne trie plus dessus.

**Anti-goals**
- Cacher des champs derrière des onglets.
- Rendre l'indicateur IA envahissant (icônes animées, badges criards).

## Contraintes

- Tokens HUBCSS uniquement (`--hub-*`, servis par `design-system/current/global.css`),
  dark mode automatique — aucun hex en dur, pas d'override dark manuel.
- Conventions classes existantes : `hub-*` (socle) et `ged-*` (`src/styles/index.css`) ;
  Lucide React pour les icônes (le dot IA sera un span CSS, pas une icône).
- Performance : aucune animation nouvelle ; masquage des colonnes en CSS pur, pas de
  runtime CSS-in-JS.
- Backend Rust (Axum) : modification du `ORDER BY` de `list_document_types`
  (`document_types.rs`) — pas de migration (meta_schema existe depuis la migration 009).
- Vérification finale : cycle `verify-feature` de l'app (make test-docker / health /
  restart-api…) + contrôle visuel light/dark.

## Approches (2 par écran, choisies le 30/11/2026)

1. **Modale** : A) sections titrées en colonne unique vs B) modale large 2 colonnes
   → **B** (tout visible, hauteur quasi divisée par deux).
2. **Indicateur IA** : A) dot discret + tooltip vs B) badge teinté « · IA »
   → **A** (quasi invisible, zéro bruit).
3. **Actions en mode viewer** : A) colonnes dégradables + actions nowrap vs B) tout
   dans le menu « … » → **A**, et le menu « … » conserve les actions additionnelles
   (versions, archiver, FileTransfert, supprimer) — comportement actuel conservé.
4. **Compteur champs IA** : A) badge lecture seule vs B) compteur cliquable
   → **B** (ouvre l'édition du type sur la section champs suggérés).

Approche écartée : onglets dans la modale (champs cachés, risque d'enregistrer sans
tout voir).

## Design détaillé

### 1. DocumentEditDialog — modale large 2 colonnes

- Passer la modale en `hub-modal--lg` (720 px, variante existante).
- Corps en grille 2 colonnes (retour 1 colonne sous 640 px, comme la modale actuelle) :
  - **Colonne gauche « Document »** : Titre* ; Identité liée (PersonSearchField ou
    carte identité + « Détacher ») ; Type de document (select filtré par kind,
    « Sans type » en 1ʳᵉ option) — logique actuelle inchangée.
  - **Colonne droite « Dates & cycle de vie »** : Date début + Échéance (grille
    2 colonnes) ; Statut ; Fin de conservation (purge RGPD) + bouton compact
    « +1 an » (`hub-button--sm`, `title="Prolonger d'un an"`) collé à l'input date —
    même `plusOneYearISO()` et même dirty-tracking `retentionDirty`.
  - **Pleine largeur dessous** : section « Métadonnées » (éditeur paires clé/valeur
    actuel, préremplissage `meta_schema` inchangé) ; section « Notes » ; puis les
    sections conditionnelles actuelles (chaîne de versions, partages FileTransfert),
    pleine largeur.
- Sections titrées (petits titres type `hub-label` ou classe locale `ged-sec-title` —
  au builder de suivre les conventions) avec séparateur léger.
- Footer inchangé : Annuler / Enregistrer (dirty-tracked, disabled sans titre).
- `initialSection="metadata"` (clic depuis le panneau viewer) : le ref + scroll/focus
  vers la section Métadonnées reste fonctionnel dans le nouveau layout.
- Sous 640 px : retour en colonne unique (comportement responsive actuel des modales).

### 2. DocumentsTable — colonne Métadonnées + dot IA + actions nowrap

- **Nouvelle colonne « Métadonnées »** : `MetaChips` déménage de la cellule Type vers
  sa propre cellule. Ordre des colonnes : Document | Type | Métadonnées | Échéance |
  Rétention | Statut | Indexation | Actions. Règle d'affichage inchangée (≤ 3 chips,
  puis « +N » ; tooltip portal conservé).
- **Indicateur IA discret** :
  - Icône `Bot` du badge type supprimée. À la place, un dot CSS (≈ 7 px,
    `background: var(--hub-color-primary)`, `border-radius: var(--radius-hub-full)`,
    `title="Type suggéré par l'IA"`) affiché à côté du badge quand `doc.aiSuggested`.
  - Icône `Sparkles` (size 10) supprimée des chips (`aiMetaKeys`) : les chips ne
    portent plus aucune icône. La traçabilité IA reste visible dans le panneau viewer
    (`DocumentMetaPanel` garde son badge « ✦ IA »).
  - Badges « En retard » / « J-x » / « Bientôt purgeable » inchangés.
- **Actions sur une ligne en mode viewer** :
  - Colonne Actions : `white-space: nowrap` + largeur fixe — Download, Pencil et le
    menu « … » ne passent jamais à la ligne.
  - Quand le viewer est ouvert (`.ged-viewer-split` actif), les colonnes secondaires
    **Rétention** et **Indexation** se masquent (CSS scoping dans `index.css`, ex.
    `.ged-viewer-split .ged-col-retention { display: none }` — mécanisme exact au
    builder, tokens only). Ces infos restent visibles dans `DocumentMetaPanel`.
  - Le menu « … » conserve les actions additionnelles (versions/avenants, archiver,
    FileTransfert, supprimer) — précision explicite de l'utilisateur.
  - `DeadlinesView` réutilise `DocumentsTable` sans viewer : le scoping CSS sur
    `.ged-viewer-split` ne l'affecte pas (il n'est pas dans le split).

### 3. AdminView / TypesPanel — tri alpha + colonne « Champs IA »

- **Colonne « Ordre » supprimée** du tableau ; champ « Ordre d'affichage » retiré du
  `TypeForm`. `sort_order` reste en base et dans l'API (aucune migration) mais n'est
  plus affiché ni édité.
- **Tri alphabétique** : backend `list_document_types` → `ORDER BY actif DESC,
  lower(libelle) ASC` (fini `sort_order`). Voulu global : les selects de la modale,
  les badges filtres et la liste admin suivent l'alpha.
- **Nouvelle colonne « Champs IA »** : badge compteur = longueur de `meta_schema`
  (JSONB array, migration 009) → « N champs » (badge neutre `ged-badge-muted`,
  pluriel géré : « 1 champ » / « N champs »).
  **Toujours cliquable, y compris « 0 champs »** — jamais de « — » ni de bouton
  séparé « + ajouter » (résout l'incohérence « — » vs « 0 » relevée au builder check).
- **Compteur cliquable** (option B) : le badge est un bouton → ouvre `TypeForm` en
  édition du type, avec focus sur la section « Champs suggérés (métadonnées) »
  (mécanisme léger type focus/autofocus sur le premier champ du bloc).
- **Piège `sort_order` à l'édition** (relevé au builder check) :
  `update_document_type` fait `input.sort_order.unwrap_or(0)` → **absent = 0**,
  pas « inchangé ». Si le formulaire ne renvoyait plus le champ, chaque édition
  réinitialiserait silencieusement `sort_order` à 0 en base. **Décision (mon choix,
  front-only)** : le `TypeForm` renvoie `sort_order` tel quel (valeur stockée du
  type, inchangée) dans le PUT — zéro modif backend au-delà du `ORDER BY`, sémantique
  API inchangée. Un POST de création sans `sort_order` garde le défaut 0 (jamais
  affiché).

### 4. Backend (Rust)

- `document_types.rs` → `list_document_types` : `ORDER BY actif DESC, lower(libelle)
  ASC, code ASC` (remplace `actif DESC, sort_order ASC, code ASC` ; tiebreaker code).
- Mettre à jour ce qui verrouille l'ancien tri : `test_document_types.rs` et
  `docs/API.md` si l'ordre y est documenté.
- Le badge pulsant IA live (« Extraction du texte… ») reste en colonne Type : c'est
  un état de travail transitoire, pas l'indicateur IA visé par le dot.
- Aucune migration : `meta_schema` existe déjà (migration 009), `ai_meta_keys` (010)
  et `ai_meta_suggested` (009) inchangés.

## Ce qui reste au builder

- Markup exact des titres de section de la modale (réutiliser `hub-label` ou classe
  locale `ged-sec-title`) — suivre les conventions existantes.
- Mécanisme exact de masquage des colonnes viewer (classe sur `<table>` ou scoping
  `.ged-viewer-split`) — décision implémentation, tokens only, pas de JS runtime.
- Dot IA : span CSS local (`ged-ia-dot`) dans `index.css`, tooltip natif `title`.
- Focus « section champs suggérés » du TypeForm : approche la plus simple qui suit
  les conventions (pas besoin d'un mécanisme générique).
- Vérification : cycle `verify-feature` (make test-docker, health, restart-api,
  exercice API) + contrôle visuel light/dark des 3 écrans et du mode viewer.

## Taille du travail

Projet modeste : 4 composants front (`DocumentEditDialog`, `DocumentsTable`/`MetaChips`,
`AdminView`/`TypesPanel`), CSS `index.css`, 1 requête backend (ORDER BY). Pas de
migration DB. Une passe `verify-feature` en fin.
