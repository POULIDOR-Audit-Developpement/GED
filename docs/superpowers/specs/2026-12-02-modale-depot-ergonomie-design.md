# Design — Modale de dépôt : 3 améliorations ergonomiques

Date : 2026-12-02 · Branche : `feat/depot-ergonomie` · Portée : front only (`DocumentUpload.jsx`)

## Intention & pourquoi

La modale de dépôt actuelle (v0.23.0) est jugée peu lisible : la liste de fichiers ne
montre ni le format ni l'état de typage, pas de vision d'ensemble du lot en attente,
et la saisie des dates demande des allers-retours au calendrier. Une maquette inspirante
(2 colonnes, préfixe de lot…) a servi d'exemple, mais seul un périmètre ciblé de 3 items
a été retenu et approuvé par l'utilisateur le 2026-12-02.

## Goals

1. **Badges par fichier** : extension visible en un coup d'œil (PDF/DOC/XLS/image/autre)
   + badge « Non typé » quand aucun type effectif ne s'applique au fichier.
2. **En-tête de file d'attente** : compteur de fichiers, volume total, action « Tout vider ».
3. **Raccourcis de dates** : « Aujourd'hui » sur Date de début, « +1 an » sur Échéance.

## Non-goals / anti-goals

- Pas de refonte du layout (2 colonnes), pas de « Préfixe de lot », pas de « Simulation
  rapide », pas de footer récap — la maquette complète reste hors périmètre.
- Pas de changement backend : noms stockés, FormData et contrats HTTP inchangés.
- Pas de nouvelle dépendance, pas d'animation décorative (perf/stabilité avant tout).

## Approches considérées

- **A. Refonte complète vers la maquette 2 colonnes** — écartée : l'utilisateur n'en veut
  qu'une partie ; gros churn UI et risque de conflit avec l'agent actif
  (`feat/fiche-personne`).
- **B. Améliorations ciblées dans la modale existante** — retenue : petit diff localisé
  dans `DocumentUpload.jsx` + CSS `ged-`, zéro changement de contrat API.
- Variante C (badges basés sur la lib MIME) écartée : familles par extension suffisent,
  lecture plus prévisible que l'analyse MIME.

## Design retenu (B)

### 1. Badges fichiers (liste actuelle, même disposition)

- Badge d'extension devant le nom, familles par extension :
  - `pdf` → PDF ; `doc` → DOC/DOCX/ODT/RTF ; `xls` → XLS/XLSX/CSV/ODS ;
    `image` → JPG/JPEG/PNG/WEBP/GIF ; `autre` → tout le reste.
- Styles : classes `ged-file-badge ged-file-badge--{famille}`, couleurs **tokens** du
  design system (variants `--hub-color-*-soft` pour le fond, `--hub-color-*` pour le
  texte) — aucun hex en dur, dark mode automatique.
- Badge « Non typé » (style neutre/muted, même gabarit) quand le type effectif du
  fichier est vide : `fileTypes[key] || typeId || null` est nul. Dès qu'un type
  s'applique (global ou par fichier), le badge disparaît — le select montre déjà le type.

### 2. En-tête de file d'attente

- Ligne au-dessus de la liste (affichée dès `files.length > 0`) :
  « File d'attente — **N** fichier(s) · **volume** » + bouton « Tout vider »
  (`hub-button-secondary hub-button--sm`).
- Volume total = somme des tailles, formatée Ko (< 1 Mo, arrondi) sinon Mo (1 décimale).
- « Tout vider » : `setFiles([])` + `setFileTypes({})` en un clic, sans boîte de
  confirmation (zone d'attente de staging : rien n'est encore déposé, re-ajout immédiat).

### 3. Raccourcis de dates

- « Aujourd'hui » sous le label *Date de début* : pose `date_debut` = jour local.
- « +1 an » sous le label *Date de fin (échéance)* : base = `date_debut` si renseignée,
  sinon aujourd'hui ; +1 an calendaire (même jour/mois l'année suivante, 29/02 → 28/02).
- Petits boutons `hub-button-secondary hub-button--sm`, désactivés pendant l'upload.

## Contraintes

- Tokens & conventions du template : classes `ged-` (convention app), pas de préfixe
  `hub-` nouveau, pas de styles inline massifs, pas d'emoji (Lucide si besoin).
- Immutabilité d'état (spread/filter, jamais de mutation) ; clés de liste stables
  (`${name}:${size}` inchangées).
- Aucune modif du hook `useDocumentUpload` ni du backend : champ `type_ids` et FormData
  exactement comme aujourd'hui.

## Ce qui reste à l'implémenteur

- Choix exact des tokens soft par famille (lire `styles` disponibles dans l'app).
- Emplacement CSS : fichier de styles `ged-` existant de l'app.
- Vérification : cycle `verify-feature` de l'app (rebuild front, logs, essai manuel de
  la modale en mode lot).
