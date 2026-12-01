# Design — Signal de fin de job IA et badge dans la colonne Métadonnées

Date : 2026-12-01 · Branche : `fix/ia-live-badge` · Statut : **approuvé**
(approche + placement choisis sur maquette Visual Companion, 01/12/2026).

## Intention & pourquoi

Retour utilisateur (01/12/2026) : « le tag "Métadonnées en cours…" apparaît mais ne
disparaît pas, et il est placé bizarrement ». Diagnostic prouvé (logs worker + base +
logs nginx) :

1. **Badge bloqué** — le front déduit « en cours » de l'*absence* de résultat
   (`!type_id` / `!aiMetaSuggested && !metadata`, `lib/aiLive.js`). Or le backend
   ne pose un flag que lorsqu'il **écrit** (`ai_meta_suggested = TRUE` dans
   `extract_meta`). Dès qu'un job IA termine **sans rien écrire** (timeout doc-ia
   — cas d'un scan en timeout (`6d1b4e5f`, 01:06:06), rien à suggérer, IA
   désactivée, extraction ignorée), aucun signal n'atteint le front → badge
   jusqu'au garde-fou de 5 min.
2. **Placement** — le badge est rendu sous le type, dans la colonne étroite
   **Type** (`.ged-type-cell`), alors que la refonte vues a donné aux métadonnées
   leur propre colonne (vide juste à côté).

Non-bug constaté : pour `Bulletins-de-paie-2026-03`, le direct a fonctionné (titre
écrit 01:08:44, liste rafraîchie 01:08:45, badge tombé). Les 3 min d'attente étaient
la **file du worker** (2 jobs `classify` lents devant, dont un en timeout).

## Goals / Non-goals / Anti-goals

- **Goals** : badge tombé ≤ 1 tick après la fin du job IA, écriture ou non ;
  badge « Métadonnées en cours… » dans la colonne Métadonnées ; « Relancer les
  métadonnées » sur un document déjà enrichi affiche bien le badge (avant :
  `hasMeta` → repos immédiat, aucun retour visuel).
- **Non-goals** : latence de la file du worker (concurrency doc-ia, autre sujet) ;
  détail d'étape fin (OCR vs classification) ; état AI-live en recherche Meili
  (limitation v1 inchangée).
- **Anti-goals** : migration SQL ; sémantique de `ai_meta_suggested` (reste
  « écrit par l'IA », consommée par le PUT pour `ai_meta_keys`) ; animation non
  opacity/transform ; hex en dur.

## Approches envisagées (signal de fin)

| Approche | Principe | Retenu |
|---|---|---|
| **A · Ticker précis** | `GET /api/documents/ai-progress?ids=a,b,c` → `active` = ids surveillés ayant un job IA (`extract`/`classify`/`meta`) en vol. Le front n'affiche le badge QUE sur un id actif. | **Oui** |
| B · Heuristique front seul | `in_flight === 0` (file vide) → tout surveillé au repos. Zéro backend. | Non : en multi-utilisateur / dépôt en masse, un job échoué garde son badge tant que la file est occupée (≤ 5 min). |
| C · Colonne `ai_state` sur `documents` | Le worker écrit pending/done/error. | Non : migration + 5 points d'écriture + shape backup/restore, pour le même résultat. |

Pourquoi A : précis dans tous les cas, borné par le set surveillé (≤ 500 ids,
`PROGRESS_IDS_MAX`), aucune donnée document exposée (garde G2 intacte), ~15 lignes
Rust + 1 test. `sync` (push Meili) est **exclu** : une panne Meili avec
retry/backoff ne doit pas maintenir le badge après la fin du travail IA.

## Approches envisagées (placement)

| Option | Rendu | Retenu |
|---|---|---|
| **1 · Colonne Métadonnées** | « Métadonnées en cours… » en tête des étiquettes (prop `leading` de `MetaChips`, là où elles vont apparaître) ; « Extraction du texte… » **remplace** « Sans type » dans Type. | **Oui** |
| 2 · Compact dans Type | 3 points seuls à côté du badge type, libellé au survol. | Non : libellé invisible sans survol. |
| 3 · Pastille en fin de sous-titre | 3 points en fin de ligne secondaire (Document). | Non : trop discret, confondable avec le dot IA du type. |

Pourquoi 1 : cohérent avec la refonte (les métadonnées ont leur colonne) ; le
badge occupe exactement la place que les étiquettes prendront ; les étiquettes déjà
posées restent visibles pendant une relance.

## Décisions de construction (builder)

- Phase = f(watched, deadline, **actif**, `type_id`) — les signaux de résultat
  (`aiMetaSuggested`, `metadata`) ne pilotent plus la phase.
- `activeIds === undefined` (tick du set pas encore reçu : nouvelle clé de query au
  premier dépôt / après un prune) → ids supposés actifs : badge immédiat, vérité au
  tick suivant. Garde-fou `AI_WATCH_MS` (5 min) conservé (ticker en erreur).
- Clé de query `['ai-progress', idsKey]` (ids triés, joints par `,`) ; `?ids=`
  absent quand rien n'est surveillé. `active` **toujours présent** (`[]`).
- Ids malformés/inconnus : matchent aucune ligne, jamais de 400.
- Badge tronçable (`.ged-ai-work` max-width 100 % + `.ged-ai-work-label` ellipsis,
  `title` = libellé complet) : colonnes étroites en split view.

## Vérification

- TDD backend : `ai_progress_ids_renvoie_les_actifs` (rouge → vert),
  `ai_progress_ids_absent_ou_inconnus` ; suite `cargo test` complète.
- Front : `npm run build` + `lint:classes` ; cycle Docker (`make build && make up`)
  + contrôle visuel : badge en colonne Métadonnées, disparition à la fin du job.
