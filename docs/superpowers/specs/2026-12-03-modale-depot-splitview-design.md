# Design — Modale de dépôt : split-view side-by-side + habillage de l'exemple

Date : 2026-12-03 · Branche : `feat/depot-split-view` · Portée : front only
Précéd : 2026-12-02-modale-depot-ergonomie-design.md (v0.26.0, mergé).

## Intention & pourquoi

La v0.26.0 a ajouté badges/file d'attente/raccourcis sans toucher au layout. L'utilisateur
veut maintenant la modale « plus ressemblante à l'exemple » (maquette HTML fournie le
2026-12-02, validée par maquette interactive le 2026-12-03) : **vue 2 colonnes
side-by-side** + habillage complet. Réponses de validation : `scope=complet`,
`dates=natif`, `prefixe_lot=non`.

## Goals

1. **Split-view** : colonne gauche (dropzone compacte + file d'attente), colonne droite
   (identité, type, titre, dates, notes) ; responsive 1 colonne < 780 px.
2. **Header** : badge icône + titre + sous-titre limites (« Importation unitaire ou par
   lot (jusqu'à 1 000 fichiers • 50 Mo max/fichier) ») + bouton ✕.
3. **Cartes fichier** : icône extension carrée (familles tokens soft), nom (ellipsis),
   ligne méta (volume • tag), select type compact, retrait ; liseré gauche + tag
   « Type spécifique » quand override explicite ; tag « Lot : {type} » sinon typé ;
   « Non typé » sinon (règle v0.26.0 inchangée).
4. **File d'attente** toujours visible : pilule compteur + volume + « Tout vider »
   (hover danger) ; état vide « Aucun document dans la file ».
5. **Identité** : tooltip « ? » remplaçant les 2 paragraphes verbeux + badge d'état
   (« Document général » neutre / kind lié en succès) à côté du label.
6. **Type (par défaut)** : helper « Appliqué aux fichiers non typés » sur la ligne de label.
7. **Dates** : chips « Aujourd'hui » / « +1 an » DANS la ligne de label (inputs natifs
   `type=date` conservés — choix utilisateur).
8. **Pied** : résumé gauche « Prêt : N document(s) » + badge (« Dépôt général » / « Lié à
   {nom} ») ; Annuler + « Déposer (N) » à droite ; alerte doublons inchangée au-dessus.

## Non-goals / anti-goals

- Pas de « Préfixe de lot » (refusé — backend), pas de « Simulation rapide » (artefact
  de maquette), pas de toast succès (la fermeture + liste suffit ; doublons déjà en pied).
- Pas de dates jj/mm/aaaa masquées (natif conservé), pas de changement hook/contrat HTTP.
- Pas de scroll indépendant par colonne (un seul scroll `hub-modal-body`, stabilité).

## Approches

- **A. Layout seul** — écartée : l'utilisateur a choisi « complet ».
- **B. Habillage complet en tokens HUBCSS (retenue)** : mêmes tokens/variante que
  v0.26.0 (`--hub-color-*-soft`), classes locales `ged-upload-*`, `hub-modal` élargie via
  `.ged-upload-modal { max-width: 960px }` (motif `.hub-modal--lg` existant).
- Variante C (scroll colonnes indépendantes + dates masquées FR) — écartée : complexité
  UI et choix utilisateur (dates natives).

## Design retenu (B)

- **Largeur** : `.ged-upload-modal` pose `max-width: 960px` (desktop) ; < 640px la
  modale hub repasse plein écran (comportement hub-modal existant).
- **Grille** : `.ged-upload-grid` (1.05fr / 1fr ; < 780px → 1 colonne, bordure passe en
  bas) ; gauche teintée `surface-muted` 35 %, bordure droite.
- **Classes** (toutes `ged-upload-*`, tokens uniquement) : `ged-upload-modal`,
  `ged-upload-header-icon`, `ged-upload-subtitle`, `ged-upload-grid`, `ged-upload-col-files`,
  `ged-upload-col-meta`, `ged-upload-queue-pill`, `ged-upload-queue-clear`,
  `ged-upload-empty`, `ged-upload-file-card`(+`--override`), `ged-upload-file-ext`
  (+`--pdf|--doc|--xls|--image|--autre`), `ged-upload-file-name`, `ged-upload-file-meta`,
  `ged-upload-file-tag`(+`--custom`), `ged-upload-file-select`, `ged-upload-file-remove`,
  `ged-upload-label-row`, `ged-upload-tip`, `ged-upload-tip-content`, `ged-upload-helper`,
  `ged-upload-date-chip`, `ged-upload-footer-summary`. Les classes v0.26
  (`ged-file-badge--*` sur les cartes → remplacées par `ged-upload-file-ext--*`) ;
  `ged-upload-queue-head`/`ged-upload-file-line`/`ged-file-badge--*` deviennent
  obsolètes → supprimées si non référencées ailleurs (grep).
- **Tooltip** : CSS hover/focus-only (aucune animation), largeur 260px, `aria-label` sur
  le trigger, `tabindex="0"` pour focus clavier.
- **Tags de type** : override explicite (`fileTypes[key]` non vide) → « Type spécifique »
  (liseré + tag primaire) ; sinon type global actif → « Lot : {libellé} » ; sinon
  « Non typé ». Miroir `type_ids` strictement inchangé (v0.26.0).
- **Responsive** : < 780px grille 1 colonne (media query locale, miroir de l'exemple).

## Contraintes

- Tokens HUBCSS uniquement (pas d'hex), conventions `ged-`, pas d'emoji (Lucide),
  pas d'animation décorative (hover/transitions tokens uniquement), a11y conservée
  (labels htmlFor/id, aria-labels, `type="button"`).
- PersonSearchField, hook `useDocumentUpload`, FormData, sous-lots, doublons : intouchés.

## Ce qui reste à l'implémenteur

- Ordre JSX exact dans `DocumentUpload.jsx` (plan 2026-12-03-modale-depot-splitview.md).
- Suppression des classes v0.26 devenues mortes (grep avant suppression).
- Recette : build + lint + suite node, merge/release, vérifs prod (health + bundle).
