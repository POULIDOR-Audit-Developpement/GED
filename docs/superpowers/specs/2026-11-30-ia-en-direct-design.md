# Design — Traitement IA en direct sur la liste des documents

Date : 2026-11-30 · Branche : `feat/ia-en-direct-upload` · Statut : **proposé**
Maquette validée via Visual Companion (choix utilisateur du 2026-11-30).

## Intention & pourquoi

Quand on dépose un document sur la JED, le worker (OCR → classification IA du type →
extraction des métadonnées → indexation) travaille en tâche de fond, de quelques
secondes à quelques minutes, sans aucun retour visuel. On veut **voir en direct** :

1. le moment où l'IA **fixe le type** du document (badge type + icône Bot existants) ;
2. les **métadonnées extraites**, qui apparaissent comme des petites étiquettes sur la
   ligne : **nom du champ visible, valeur au survol** (infobulle) ;
3. **quelle ligne l'IA est en train de traiter** : signe de chargement sur la ligne.

## Choix validés (Visual Companion)

| Choix | Décision |
|---|---|
| Placement des étiquettes | **Sous le badge de type** (colonne Type) — tout le travail IA regroupé au même endroit, pas de 8ᵉ colonne |
| Style des étiquettes | **Bleu « IA »** : fond `--hub-color-primary-soft`, texte `--hub-color-primary` (cohérent avec le badge `ged-ai-badge` existant) |
| Signe de chargement | **Badge pulsant** dans la colonne Type : 3 points animés (opacité uniquement) + libellé d'étape |
| Temps réel | **Polling ciblé** : la liste se rafraîchit (~2 s) tant qu'un document déposé dans la session attend l'IA, puis s'arrête |
| Infobulle | **Stylée (CSS)** : apparition instantanée, « champ — valeur » |

## Contrainte forte (note utilisateur)

> « Il ne faut pas que les tags saturent l'espace sur la ligne, il faut que cela reste
> compact et surtout que cela s'adapte correctement quand nous cliquons sur la ligne
> pour la visualiser — actuellement la liste en prévisualisation se retrouve écrasée
> sur la gauche. »

En split view (`.ged-viewer-split`, liste à ~1fr face au viewer min 340px/44 %),
le tableau est étroit. Les étiquettes doivent donc :

- **max 3 étiquettes visibles** sur une ligne, puis une pastille `+N` ;
- wrap sur **2 lignes maximum** dans la cellule, jamais de débordement de colonne ;
- libellés tronqués (`text-overflow: ellipsis`, largeur max par étiquette) ;
- l'infobulle ne doit pas être coupée par le bord de la fenêtre (clamp horizontal) ;
- `+N` cliquable → ouvre la prévisualisation du document (le panneau
  `DocumentMetaPanel` du viewer montre déjà tous les champs en détail).

## Approches envisagées (temps réel)

1. **Polling ciblé (retenu)** — `refetchInterval` sur les queries `['documents', …]`
   tant qu'un set d'ids « surveillés » contient un document non finalisé. Zéro
   modification backend, charge quasi nulle (arrêt automatique). Limite : pas du vrai
   push, latence ≤ 2 s, pas de détail d'étape fin (OCR vs classification).
2. SSE applicatif axum (écarté pour v1) — vrai push + étapes fines, mais nouveau
   endpoint Rust + LISTEN/NOTIFY + maintenance du canal (reconnexion, proxy /hub).
3. Notifications Hub `user_message` (écartée) — poussée événementielle mais ne
   rafraîchit pas une ligne de tableau ; hors sujet pour du « live » sur la liste.

## Détection d'état (côté front, sans backend)

Ids surveillés = documents **déposés dans la session courante** (réponse d'upload,
champ `items`) — jamais les anciens. Un id surveillé est « en cours » tant que :

- `type_id == null` → badge « Extraction du texte… » (couvre OCR + classification) ;
- `type_id != null` && `!aiMetaSuggested` → badge « Métadonnées en cours… » ;
- finalisé quand `aiMetaSuggested` (ou `aiSuggested`), ou champ `metadata` non vide ;
- **garde-fou** : surveillance abandonnée après 5 min par document (IA désactivée ou
  en erreur → la ligne retombe au repos, plus aucun tour de polling).

Pendant la surveillance : `refetchInterval: 2000` sur la query liste (+ recherche
Meili si active) ; dès que le set actif est vide → polling coupé.

## Étiquettes (contenu)

- Source : `doc.metadata` (JSONB clé→valeur) + libellés humains via
  `meta_schema` du type (query `['document-types']` déjà chargée) ; clé inconnue du
  schéma → clé brute.
- Une étincelle (icône Sparkles) sur les étiquettes dont la clé ∈ `aiMetaKeys`
  (remplies par l'IA) — reprend la convention existante du panneau métadonnées.
- Apparition : fade+slide 250 ms (opacity/transform) quand une clé apparaît.

## Goals / Non-goals / Anti-goals

- **Goals** : live visible sur la vue **liste** après dépôt, compact, split view
  propre, dark mode automatique (tokens), zéro backend.
- **Non-goals** : SSE, étapes fines du worker, changement du pipeline Rust, timeline
  historique (les `ai_events` restent pour l'admin), **live IA en mode recherche
  Meili** (limitation v1 actée en revue finale #2 : les hits n'embarquent ni
  `metadata` ni `aiMetaSuggested`/`aiMetaKeys` — garde G2 du backend — donc ni
  étiquettes ni badge ni polling en recherche ; la ligne n'y peut jamais
  finaliser. V1.1 backend : assouplir G2 sélectivement pour servir ces champs
  dans `SEARCH_ATTRIBUTES_TO_RETRIEVE`).
- **Anti-goals** : ligne multiligne illimitée, shimmer plein-ligne, spinner lourd,
  hex en dur, animations non opacity/transform.

## Reste au builder (pointeurs)

- `frontend/src/components/DocumentsTable.jsx` — cellule Type : badge pulsant +
  `MetaChips` (props : doc, types) ; classe ligne `is-ai-working`.
- `frontend/src/components/MetaChips.jsx` (nouveau) — étiquettes + `+N` + infobulle
  clampée ; classes `ged-meta-chip*`.
- `frontend/src/components/DocumentsView.jsx` — set d'ids surveillés (state),
  `refetchInterval` conditionnel sur les 2 queries, passe `watchedIds` à la table.
- `frontend/src/hooks/useDocumentUpload.js` (+ `DocumentUpload.jsx`) — retourner les
  ids des items créés, alimente le set surveillé.
- `frontend/src/styles/index.css` — `.ged-ai-work-badge*`, `.ged-meta-chip*`,
  keyframes `blink` (opacité) / `chip-in` (opacity+transform), tokens uniquement.
- Type badge : icône `Bot` existante conservée ; badge « Sans type » remplacé par le
  badge pulsant pendant le traitement.
