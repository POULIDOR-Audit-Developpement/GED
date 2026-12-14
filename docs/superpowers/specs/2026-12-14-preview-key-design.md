# Design — Champ affiché en liste (preview_key)

**Date** : 2026-12-14 · **Statut** : approuvé (design court validé par l'utilisateur)
**Type** : petit changement (backend + front)

## Intent

L'admin choisit, dans la modale du type (« Modifier « Bulletin de salaire » »),
quel champ suggéré s'affiche comme mini-fiche dans la colonne MÉTADONNÉES de la
liste (prévisualisation) — ex. `nom_prenom` pour les bulletins de salaire
(l'identité du destinataire au premier regard) au lieu du premier champ du
schéma.

## Design

- **Migration 020** : `document_types.preview_key TEXT NULL` (additive,
  conventions socle).
- **Backend** : sémantique dual_option miroir `meta_schema` — absent =
  inchangé (PUT) / NULL (POST), null = effacer, valeur = setter. Validation
  422 : la clé doit appartenir au meta_schema **effectif** du type (celui
  envoyé, sinon l'actuel). GET/POST/PUT renvoient `preview_key`.
  `reset-meta` conserve la clé si elle reste dans la base par défaut, sinon
  la met à NULL.
- **Front TypeForm (AdminView)** : select « Champ affiché en liste » après
  les lignes de champs suggérés — « Auto (premier champ) » (valeur `''`,
  envoyé `null`) + une option par clé du schéma ; re-sync si une ligne est
  ajoutée/retirée.
- **MetaChips** : si le type porte un `preview_key` présent dans son schéma →
  la mini-fiche affiche CE champ, valeur « — » si vide (pas de substitution
  silencieuse) ; sinon retombée Auto (comportement actuel). Les autres champs
  restent comptés dans « +N ».

## Approches considérées

| Option | Verdict |
|---|---|
| Colonne `preview_key` sur le type (choix explicite) | **Retenue** |
| Champ « vedette » = flag sur l'item du meta_schema (`featured: true`) | Écartée : le reset-meta écraserait le choix avec la base, sémantique plus floue |
| Fallback auto quand la valeur est vide | Écartée (choix utilisateur) : prévisibilité > substitution silencieuse |

## Non-goals

Pas de multi-champs ; panneau viewer inchangé (tous les champs y restent) ;
pas de réordonnancement du schéma ; pas d'animation.

## Vérification

Tests d'intégration DB (harness test_document_types : POST/PUT/reset),
build + lint front, cycle verify-feature (migration au boot, smoke avec
`nom_prenom` sur bulletin_salaire).
