# Design — Affichage TYPE & MÉTADONNÉES de la liste documents

**Date** : 2026-12-14 · **Statut** : approuvé (choix utilisateur via mockup Visual Companion, option C)
**Type** : petit changement (UI front uniquement, zéro backend)

## Intent

La liste documents affichait les colonnes TYPE et MÉTADONNÉES en pills à bord rond
(`hub-badge--pill`, `.ged-meta-chip` à `border-radius: var(--radius-hub-full)`).
Retour utilisateur du 14/12 : « nous ne voulons plus des tags à bord rond » — et
précédent du 13/12 déjà dans ce sens (`.ged-filter-badge` passé aux coins carrés).
Objectif : un affichage plus sobre ET plus informatif — la **valeur** des
métadonnées devient visible dans la liste (aujourd'hui seul le label est montré,
la valeur n'apparaît qu'au survol ou dans le viewer).

## Approches considérées

| Option | Description | Verdict |
|---|---|---|
| A — Chips carrés + valeur | Évolution directe : mêmes chips, coins droits, valeur ajoutée | Écartée : bruit des fonds de chips conservé sur 15 lignes |
| B — Texte pur | Zéro fond, hiérarchie typographique seule | Écartée : perd la scannabilité de la colonne |
| **C — Étiquette type + mini-fiche clé/valeur** | Type en étiquette carrée ; 1er champ métadonnée en mini-fiche (libellé capitales au-dessus, valeur en dessous) + « +N » | **Retenue (choix utilisateur)** : la bonne info au premier regard |

## Design retenu (option C)

- **Cellule TYPE** : étiquette carrée `ged-type-chip` (fond `--hub-color-primary-soft`,
  texte `--hub-color-primary-strong`, `border-radius: var(--radius-hub-sm)`).
  « Sans type » en neutre (`--hub-color-surface-muted` / `--hub-color-muted`).
  Le point IA `ged-ia-dot` devient l'icône **Sparkles** lucide (déjà le motif
  « ✦ IA » du panneau viewer) avec le même tooltip natif.
- **Cellule MÉTADONNÉES** : mini-fiche `ged-meta-field` — clé en capitales
  (11px, muted, uppercase) au-dessus de la valeur (13px semibold, text) ;
  1 champ visible (`MAX_VISIBLE = 1`) puis « +N » carré bordé `ged-meta-more`,
  span cliquable inchangé (clic-ligne → viewer). Tooltip portal conservé
  (valeur tronquée + focus clavier). Ordre des champs inchangé (miroir
  `DocumentMetaPanel` : clés du `meta_schema` puis extras, valeurs vides filtrées).
- **Dark mode** : tokens `--hub-*` uniquement, aucune valeur de couleur en dur.
- **Cas tranchés (calls Jellycode)** : cellule métadonnées vide → « — » muted ;
  ellipsis sur la valeur (160px, 90px en split view) ; hauteur de ligne accrue
  assumée (conséquence du choix C) ; icône Sparkles dans un wrapper `span` porteur
  du `title` (tooltip natif garanti).

## Goals / Non-goals

- **Goals** : plus de pills rondes ; valeurs de métadonnées visibles ; cohérence
  avec `.ged-filter-badge` (coins carrés) ; tokens HUBCSS exclusivement.
- **Non-goals** : aucun changement de données/backend, du panneau
  `DocumentMetaPanel`, de l'édition, ni de l'ordre des champs ; pas de nouvelle
  animation (celle existante `.ged-chip-in` opacity/transform est conservée).

## Plan d'implémentation

Voir `docs/superpowers/plans/2026-12-14-type-meta-mini-fiche.md`.
Vérification : cycle `verify-feature` (skill app) après implémentation.
