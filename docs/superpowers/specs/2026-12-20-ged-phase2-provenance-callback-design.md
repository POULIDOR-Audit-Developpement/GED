# Design — Phase 2 : provenance de dépôt + callback des résultats IA vers l'app déposante

Date : 2026-12-20 · Dépôts : ged-am (Rust) + inv-si (Python) · Statut : en attente de builder check puis d'approbation

## Intent et pourquoi

INV_SI (et demain d'autres apps du parc) dépose des documents dans ged-am via
M2M (tokens service account). Aujourd'hui : aucune trace d'app déposante
(`uploaded_by` = client_id brut du SA, illisible), et **aucun retour** des
résultats IA (type proposé, métadonnées suggérées, identité rattachée restent
dans ged-am). Or ged-am 0.30.0 (phase 1) traite désormais chaque dépôt :
l'app déposante a besoin de savoir ce que l'IA en a déduit.

Deux objectifs :

1. **Provenance** : savoir quelle app a déposé un document (`documents.source_app`).
2. **Callback** : notifier l'app déposante des résultats IA en fin de chaîne,
   avec **livraison garantie** (outbox du hub-client, 10 retries backoff 30·2ⁿ).

## Principe architecte (décision utilisateur 2026-12-20)

**La GED reste GÉNÉRIQUE.** Un seul contrat de callback
(`POST /api/m2m/ged-results`, payload standard, slug cible = `source_app`) —
**aucune spécialisation par app côté ged-am**, jamais. Chaque app déposante
gère SA PROPRE réception et SA PROPRE personnalisation des résultats (endpoint
récepteur, rapprochement métier, affichage). Sinon : dette logicielle énorme
côté GED. Ce principe prime sur toute évolution future de ce contrat.

## Décisions déjà prises (conversation 2026-12-17)

- **D1 — provenance = header `X-App-Slug`** (précédent parc : ged-am →
  file-transfert, spec ft_shares §7). Sans toucher au Hub. `uploaded_by`
  (client_id) reste la trace incontestable. La claim « propriétaire » côté Hub
  (`sa_owner.py`) est un follow-up possible, hors périmètre.
- **D2 — callback automatique** dès que la provenance est connue (doc déposé
  avec `X-App-Slug`) : succès **ou** échec IA, l'app déposante sait.
- **D3 — périmètre des deux côtés** : ged-am (Rust) + inv-si (Python : header
  + endpoint de réception qui réceptionne et journalise ; la réexploitation
  métier des résultats reste du ressort d'inv-si).

## Faits établis (recon 2026-12-17)

- INV_SI = SA `sa_3341b7962ebef4e2f20dc5da69f13daa` (« SA - inv-si » côté Hub ;
  ses 13 documents portent `metadata {"source": "inv-si"}` produit par son
  `ged_client.py`). Autres SA déposants : ged-am elle-même
  (`sa_1dda5ff1103646512eb35690a2b5c198`) et gestion-mobile (`sa_3b50a895…`).
- Le token SA ne porte aucune claim d'app appelante (`sub` = client_id,
  `apps` = ~25 slugs en rôle `service`) — d'où la convention header.
- inv-si : FastAPI/socle, guards SA prêts (`require_service_account()`,
  `hub_auth.py:691-706`), `IS_SHARED=true` (découvrable), **aucun endpoint de
  réception** (à créer). Il lie déjà ses documents locaux à la GED via
  `ged_document_id` sur 4 tables (migration 029) — le callback sera
  rapprochable facilement.
- ged-am : outbox prête (`state.outbox.enqueue(target_url, method, headers,
  payload, target_slug, auth_context, max_retries)`, `outbox.rs:554-603`) ;
  résolution slug → URL par découverte (`state.m2m.get_service_by_slug` +
  fallback `discover_force`, miroir `ft_shares.rs:98-120`) ; auth M2M
  régénérée à la livraison (`auth_context {"type":"m2m","slug":…}`).

## Approches considérées

**D1 (provenance)** : (a) RETENU header `X-App-Slug` ; (b) ÉCARTÉ mapping
local `client_id → slug` (config ged-am — diverge de la convention Hub,
maintenance manuelle) ; (c) ÉCARTÉ claim propriétaire côté Hub (le plus propre
structurellement mais release du Hub + impacte tous les tokens SA du parc).

**D2 (déclenchement)** : (a) RETENU automatique si provenance connue ;
(b) ÉCARTÉ opt-in explicite par champ (l'app qui dépose via M2M attend un
retour de toute façon — un champ de plus sans valeur).

## Design

### ged-am (Rust)

1. **Migration 022** : `ALTER TABLE documents ADD COLUMN source_app
   VARCHAR(100) NULL` ; élargir le CHECK `ai_events_event_check` avec
   `ai_notified` (miroir 019/021). `NULL` = dépôt humain ou app sans header.
2. **Upload `POST /api/documents`** : lire le header `X-App-Slug`
   (`HeaderMap`) — validation : non vide, ≤ 100 car., charset
   `[a-z0-9-]` → sinon 422 « Header X-App-Slug invalide ». Absent → NULL.
   INSERT ($21) ; `SELECT_DOCUMENT` + `DocumentRow.source_app` +
   `document_item_json` → `"sourceApp"`.
   *Trust* : le header est une convention parc (pas une preuve
   cryptographique) — `uploaded_by` (client_id du SA réel) reste la trace
   incontestable ; documenté dans API.md.
3. **Enfilage du job `notify`** (miroir du `sync`, zéro nouvelle table) :
   - **GARDE « première extraction »** : le notify ne part que si
     `text_content` était NULL avant extraction — un réindex manager sur un
     document déjà extrait **ne re-notifie pas** (l'app déposante a déjà reçu
     le callback d'ingestion ; principe « jamais d'enrichissement
     rétroactif », phase 1). La branche pivot-échec est bien une première
     extraction (texte jamais extrait) → notifie.
   - **par le job `meta` à sa complétion** (succès OU échec — `ai.rs`, après
     `complete_job`/records) ;
   - **par `process_extract` dans les branches SANS meta** (échec de
     classification sans type, opt-out, IA désactivée, mime skipped, échec
     d'extraction pivot sans classification réussie) ;
   - **jamais** si `source_app` IS NULL, ni si `source_app == app_slug`
     (auto-dépôt ged-am : aucun endpoint récepteur chez soi — garde
     builder check Q2) ;
   - INSERT loggé best-effort comme le sync.
   *Pourquoi pas un notify enfilé par extract en parallèle de meta* : le
   polling doc-ia dure jusqu'à la patience (60-180 s) — le callback partirait
   avec des résultats partiels. Le job `identity` (scan local < 1 s, enfilé en
   même temps que meta part) est de facto terminé quand meta complète ; le
   payload porte l'identité telle que connue à l'envoi.
4. **Job `notify` (`process_notify`, dispatch worker.rs)** :
   - Garde : `source_app` NULL → job terminé sans rien.
   - Lecture document (LEFT JOIN type) : titre, filename, type
     (id/code/libellé, ai_suggested), metadata, ai_meta_keys,
     ai_meta_suggested, ext_kind/ext_id/ext_nom/ext_prenom, search_status.
   - `status` : `"done"` (type présent), `"failed"` (pas de type + dernier
     event IA ∈ {meta_failed, classify_failed}), `"skipped"` (opt-out ou IA
     désactivée), `"no_ai"` (mime sans extraction / cas sans traitement IA).
   - Résolution cible : `get_service_by_slug(source_app)` + fallback
     `discover_force` → introuvable → `fail_job(retryable=true)` (backoff,
     3 tentatives comme extract). Trouvé → **enqueue outbox garanti** :
     `POST {base}/api/m2m/ged-results`, payload JSON (ci-dessous),
     `target_slug = source_app`, `auth_context {"type":"m2m","slug":source_app}`,
     `max_retries = 10` → `record_event("ai_notified")` → `complete_job`.
   - L'outbox gère ensuite les retries de livraison (le callback est garanti
     dès l'enqueue ; l'event `ai_notified` trace le point de bascule).
5. **Payload callback** (JSON, documenté dans API.md) :

```json
{
  "ged_document_id": "uuid",
  "titre": "…", "filename": "…",
  "source_app": "inv-si",
  "status": "done|failed|skipped|no_ai",
  "type": {"id": "…", "code": "…", "libelle": "…", "ai_suggested": true},
  "metadata": {…}, "ai_meta_keys": ["…"], "ai_meta_suggested": true,
  "identity": {"kind": "client", "id": "…", "nom": "…", "prenom": "…"},
  "search_status": "indexed", "created_at": "…", "processed_at": "…"
}
```

6. **Docs/API.md** : section « Dépôt par une app (M2M) » — header
   `X-App-Slug`, champ `ai_detect` (0.30.0), contrat du callback
   (`/api/m2m/ged-results`, payload, idempotence par `ged_document_id`,
   garantie outbox).

### inv-si (Python)

7. **`ged_client.py`** : header `X-App-Slug: inv-si` sur l'upload ged-am
   (1 ligne + test).
8. **Endpoint `POST /api/m2m/ged-results`** (`routes/m2m.py`) :
   `require_service_account()` ; body validé (pydantic : `ged_document_id`
   requis) ; **upsert idempotent par `ged_document_id`** (dernier gagne) dans
   une nouvelle table `ged_ai_results` (id, ged_document_id unique, status,
   payload JSONB, received_at) — migration SQL `030_ged_ai_results.sql`
   (miroir 029 : CREATE TABLE IF NOT EXISTS) + modèle SQLModel dans
   `models.py`. Réponse `{"received": true}`. Le rapprochement avec les
   4 tables `*_documents.ged_document_id` est trivial (colonne indexée) mais
   **resté volontairement hors périmètre** (réexploitation métier = inv-si).
9. **Tests inv-si** : 401 sans token SA ; 200 + upsert avec token SA ;
   422 payload invalide ; idempotence (2 POST même id → 1 ligne).

## Goals / Non-goals

- **Goals** : savoir qui a déposé ; l'app déposante reçoit les résultats IA
  (succès ou échec) avec garantie de livraison ; contrat inter-apps documenté
  et testé des deux côtés.
- **Non-goals** : claim propriétaire côté Hub (follow-up) ; circuit-breaker
  patience doc-ia (décision séparée) ; réexploitation métier inv-si ; callback
  vers des cibles non découvrables au Hub (pas d'URL arbitraire) ; GET M2M de
  relecture ged-am (le SA peut déjà lire via RoleGuard `apps[ged-am]=service`,
  constaté phase 1).

## Ce qui reste au builder (moi)

- Point exact d'insertion dans `process_job` + signatures (`process_notify`),
  position du job notify vs sweep purge des jobs (7 jours — notify done purgé
  comme les autres, aucune re-enqueue prévue).
- Système de validation inv-si (pydantic schema) + numéro de migration 030.
- Wording exacts, mapping des statuts (builder tranchera les cas limite
  « typé manuellement à l'upload » → `done` avec `ai_suggested=false`).
- ged-am : tests (sourceApp shape, 422 header, notify après meta, outbox
  appelée, discovery ratée → retry, opt-out → skipped, sans source_app → rien,
  réindex → pas de notify, auto-dépôt → pas de notify).

## Calls du concepteur (builder check 2026-12-20)

- **Q1 (réindex)** : callback sur PREMIÈRE extraction uniquement — garde
  `text_content IS NULL` avant extraction (intégrée au design §3).
- **Q2 (déposant sans récepteur)** : garde auto-slug (`source_app ==
  app_slug` → skip) + contrat documenté : « `X-App-Slug` n'est envoyé que par
  les apps qui implémentent `/api/m2m/ged-results` » (API.md). Une app qui
  adopte le header sans récepteur produit des dead-letters outbox (bornées :
  10 retries) — assumé, visible.
- **Q3 (posture endpoint inv-si)** : tout SA du parc est accepté
  (`require_service_account()`) — même niveau de confiance que le header
  D1 (parc interne, SA administrés par le même opérateur). Resserrement
  possible plus tard (allowlist client_id) sans rupture de contrat.
- **Q4 (backfill)** : la migration 022 **backfilles la provenance** des
  dépôts historiques fiables : `UPDATE documents SET source_app='inv-si'
  WHERE source_app IS NULL AND metadata->>'source' = 'inv-si'` (le
  `source: "smoke"` de gestion-mobile n'est pas un slug → ignoré).
  **PAS de callbacks rétroactifs** (principe phase 1 : jamais
  d'enrichissement rétroactif ; les jobs notify n'existent que sur
  ingestion).
- **Q5 (`sourceApp` dans l'UI)** : à l'utilisateur (tâche front ou pas).
