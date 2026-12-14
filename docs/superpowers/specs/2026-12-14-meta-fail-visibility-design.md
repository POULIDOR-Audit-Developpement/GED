# Design — Remonter l'échec IA de la relance (meta_failed)

**Date** : 2026-12-14 · **Statut** : approuvé (design court validé par l'utilisateur)
**Type** : petit changement (backend + ticker + bandeau front)

## Intent

La relance des métadonnées IA échoue silencieusement : le job meta est
best-effort (`extract_meta` renvoie un bool ignoré par le worker, job toujours
« done »), le ticker `ai-progress` assume la fin de job « ÉCRIT OU NON »
(design 2026-12-01-ia-live-badge). L'utilisateur ne sait pas que la détection
a échoué (cas réel du 14/12 : panne Ollama doc-ia — champ vide sans
explication).

## Design

- **Migration 019** : `ai_events.event` accepte `meta_failed` (CHECK étendu,
  5 valeurs existantes conservées, miroir OpenAPI de la validation existante).
- **Worker (`ai.rs`)** : helper privé `record_meta_fail(pool, document_id)` —
  insert best-effort d'un event `meta_failed` aux 3 points d'échec IA de
  `extract_meta` : POST doc-ia impossible, poll None (patience épuisée),
  `status != done`. Les échecs non-IA (document disparu, sans fichier, sans
  type) ne produisent PAS d'event.
- **Ticker (`ai-progress`)** : nouveau champ `meta_failed` = ids surveillés
  dont le DERNIER event IA est `meta_failed` (DISTINCT ON). Effacé
  naturellement par une relance réussie (`suggested`/`corrected`/…) ou une
  action humaine — la persistance « dernier event » suffit.
- **Front** : `DocumentsView` dérive `metaFailedIds` (Set épuré des ids
  actifs — pas d'alerte pendant un job en vol ; `undefined` = tick pas reçu,
  pas d'alerte supposée) et le passe `PdfViewer → DocumentMetaPanel`, qui
  affiche un bandeau `hub-alert-warning` : « Détection IA indisponible —
  relancez les métadonnées plus tard. »

## Approches considérées

| Option | Verdict |
|---|---|
| A — Event `meta_failed` + ticker + bandeau | **Retenue** : persistant, requête simple, effet de bord naturel |
| B — Dédution par le ticker (job meta done récent sans écriture) | Écartée : ne distingue pas « panne » de « rien à suggérer » |
| C — fail_job quand doc-ia échoue | Écartée : casse le design « l'IA ne fait jamais échouer le worker » |

## Non-goals

Pas de retry automatique ; job meta best-effort inchangé ; pas de suppression
d'events ; pas de badge dans la liste (les badges live existent) ; pas de
mockup (bandeau d'alerte standard, hub-alert-warning).

## Vérification

Cargo test (régression), build + lint front, cycle verify-feature avec test
d'intégration du ticker (event inséré manuellement → curl) et smoke visuel.
