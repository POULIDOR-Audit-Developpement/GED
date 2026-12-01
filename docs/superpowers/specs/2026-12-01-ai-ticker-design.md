# Design — Ticker `ai-progress` : temps réel global (v2 de « IA en direct »)

Date : 2026-12-01 · Branche : `feat/ai-ticker-progres` · Statut : **proposé**
Extension du design 2026-11-30-ia-en-direct (approche A « ticker léger » choisie
via Visual Companion le 2026-12-01, avec contrainte de tempo adaptative).

## Intention & pourquoi

Le direct v1 ne couvre que les dépôts faits dans l'onglet courant (état mémoire
`watched` perdu au rechargement ; les changements produits ailleurs —
re-traitement d'un job, dépôts d'autres utilisateurs, bascules moteur —
n'apparaissent qu'au rechargement manuel). On veut que **le type et les
métadonnées de n'importe quel document** se mettent à jour à l'écran, sans
jamais recharger.

## Décision (utilisateur)

Approche **ticker léger** + tempo **adaptative** : « si cela est terminé en 1 s
il ne faut pas attendre 3 s du ticker » — la cadence suit l'activité, tout
passe par un hook React (pas de canal serveur).

## Design

### Backend (Rust, lecture seule)

- Nouvelle route `GET /api/documents/ai-progress` (auth USER+) :
  ```json
  { "in_flight": 2, "last_job_change": "2026-12-01T…", "last_doc_change": "2026-12-01T…" }
  ```
  - `in_flight` = `COUNT(*) jobs WHERE state IN ('pending','running')`
  - `last_job_change` = `MAX(updated_at)` de `jobs`
  - `last_doc_change` = `MAX(updated_at)` de `documents`
  - Quelques octets, aucune donnée document (rien qui contrevienne au garde G2).
- Migration `011_documents_updated_at_idx.sql` :
  `CREATE INDEX IF NOT EXISTS idx_documents_updated_at ON documents (updated_at)`
  (MAX() indexé — sinon seq scan à chaque tick).
- Le front compare la signature `in_flight|last_job_change|last_doc_change` :
  toute écriture IA **ou humaine** sur les documents la fait bouger → les
  queries se rafraîchissent seules.

### Front (hook React)

- Nouveau hook `useAiProgress` (`frontend/src/hooks/useAiProgress.js`) :
  `useApiQuery` sur le ticker + effet qui compare la signature (via `useRef`)
  et invalide `['documents']` + `['document']` quand elle change.
- Cadence ADAPTATIVE via `refetchInterval` (forme fonction) :
  - **1000 ms** tant que `in_flight > 0` OU des dépôts de session sont
    surveillés (fini en 1 s → affiché en ~1,3 s) ;
  - **3000 ms** au repos ;
  - pause automatique onglet masqué (comportement TanStack par défaut).
- Écritures IA lues via `QueryClient.invalidateQueries` → les vues (liste,
  recherche, détail) se re-rendent par leurs mécanismes habituels ; aucune
  manipulation directe du cache.

### Simplification assumée (mon arbitrage)

Le `refetchInterval` (2 s) sur la query documents de `DocumentsView` est
**supprimé** : le ticker subsume le rafraîchissement (1 s en vol ≥ 2 s fixe).
Le `watched`/`processingMap` **reste** : il pilote l'affichage du badge
d'étape (phase extract/meta, deadline 5 min) — lui seul sait qu'un dépôt de la
session est en cours. Deux mécanismes → un seul (ticker) pour la fraîcheur,
le badge reste un état dérivé.

## Constraints (héritées v1)

Tokens `--hub-*` uniquement · classes `ged-` · queryKeys inchangés · pas de
canal serveur (SSE écarté) · animations opacity/transform · auth USER+ sur la
route · le ticker ne doit JAMAIS invalider en boucle (signature comparée en
`useRef`, invalidation unique par changement réel).

## Non-goals

SSE/WebSocket (écarté, v1.1 déjà tracée pour G2) · latence < 1 s (faisable
seulement en push) · temps réel en recherche Meili (toujours borné par G2 :
pas de metadata dans les hits) · outbox/notifications Hub.

## Vérifications prévues

- Backend : test cargo de la route (shape + compteurs) — TDD rouge→vert.
- Front : build + lint-classes ; smoke aiLive inchangé.
- Cycle `verify-feature` complet (backend touché : `make test-docker`,
  `make build`, `make up`, health, logs-api, logs worker).
- Check manuel final : déposer un doc dans la JED prod → badge → type →
  étiquettes **sans aucun rechargement** ; re-traiter un ancien doc → la ligne
  se met à jour seule en ≤ ~3 s.
