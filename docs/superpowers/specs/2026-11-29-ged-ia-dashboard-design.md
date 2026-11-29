# Design — Tableau de bord IA admin (ged-am)

Date : 2026-11-29 · Branche : `feat/ged-ia-dashboard` · Statut : approuvé (utilisateur,
builder-check passé — ruling vivants-uniquement inscrit, preview HUBCSS validé) ·
Prérequis : IA v1 mergée (0.9.0, design 2026-11-29-ged-ia-classification)

## Intention et pourquoi

La classification IA v1 tourne en prod mais n'offre **aucune visibilité** :
le badge « suggéré » est le seul signe de vie. Le tableau de bord donne au
rôle admin la vue ops demandée : santé du conteneur `ai` et des modèles
(chargés/VRAM), activité de classification, et **vrai taux d'acceptation**
des suggestions — impossible aujourd'hui, car valider ou corriger une
suggestion fait seulement tomber `ai_suggested` sans garder l'histoire.

Deux arbitrages utilisateur : **onglet dans l'AdminView** (4e sous-onglet) et
**table `ai_events`** (le taux honnête + qualité du modèle par type pour
calibrer la v2 vision `qwen2.5vl:7b` déjà téléchargée).

## Goals

- `GET /api/admin/ai/status` (ADMIN) : sonde best-effort d'Ollama
  (`{GED_AI_URL}/api/ps` + `/api/tags`, timeout 2 s) — conteneur up/down,
  latence, modèles chargés (nom, VRAM, expiration keep-alive), modèles
  disponibles. Jamais 500 (miroir `health/deps` : 200 + `up:false`).
- `GET /api/admin/ai/stats` (ADMIN) : agrégats DB — docs en attente de
  validation (`ai_suggested=true`), événements `suggested/accepted/
  corrected/cleared`, taux d'acceptation, répartition par type.
- Migration 008 `ai_events` (additive, idempotente) + instrumentation
  best-effort : worker → `suggested` ; PUT sur doc `ai_suggested` →
  `accepted` / `corrected` / `cleared`.
- Onglet « IA » dans `AdminView` (statut + stats), 100 % HUBCSS, garde
  ADMIN cohérente front/back.

## Non-goals / anti-goals

- Aucune action du dashboard (pas de pull/restart/switch de modèle) :
  consultatif en v1 — les actions passent par le `.env` + `make ai-pull`.
- Pas d'exposition du conteneur `ai` au front (anti-goal v1 inchangé) :
  seul l'api backend sonne Ollama sur le réseau interne.
- Pas de graphiques temporels ni de rétention des événements au-delà de la
  table (les events suivent la durée de vie du document, CASCADE).
- `health/deps` (public) inchangé : la supervision IA est réservée au rôle
  admin (pas de fuite de config sur un endpoint public).
- Le classifieur v1 reste `qwen2.5:3b-instruct` (texte) ; le VL est pour la
  v2 — ce design ne le câble pas.

## Contraintes

- Backend : garde `RoleLevel::ADMIN` miroir `documents_admin_router`
  (documents.rs:2773-2779, `route_layer(Extension(require_role(ADMIN)))`) ;
  erreurs `detail_response` ; sous-routeur admin mergé dans `ged_router`.
- Sonde Ollama : client reqwest dédié (pattern `AiClient::from_settings`)
  timeout 2 s (`PROBE_TIMEOUT_MS` miroir health.rs:46), best-effort total.
- Front : `AdminView.jsx` (tabs l. 24-28 + rendu l. 588), data via
  `useApiQuery` (auth:true), 100 % HUBCSS (tokens `--hub-*`, classes
  `.hub-*`, Lucide `hub-icon`), `lint:classes` vert.
- Événements : écriture **best-effort** (échec INSERT → `warn!`, jamais
  bloquant — même sémantique que le reste de l'IA) ; `document_id` ON
  DELETE CASCADE.
- Seul le worker parle à Ollama pour classer ; l'api ne fait que sonder.

## Approches (décisions + rejetées)

1. **Emplacement = 4e sous-onglet de `AdminView`** (choix utilisateur).
   Rejeté : onglet top-level dédié — duplique le câblage de navigation
   (`App.jsx` TABS/visibleTabs) et gonfle la barre pour une vue
   consultative réservée aux admins.
2. **Taux d'acceptation = table `ai_events`** (choix utilisateur).
   Rejeté : dérivation live sans historique — mensongère (impossible de
   distinguer « suggestion validée » de « typage manuel direct » : les deux
   font tomber le flag) ; et pas de qualité par type pour calibrer la v2.
3. **Sonde = l'api backend** (constat d'architecture, pas un choix) :
   le front ne peut pas atteindre `ai` (réseau interne, zéro port publié —
   anti-goal v1). Rejeté : sonde côté front.
4. **Sémantique des events = comparaison au type suggéré** : à la mise à
   jour d'un doc `ai_suggested=true` via PUT avec `type_id` fourni :
   `type_id == row.type_id` → `accepted` ; autre type → `corrected` ;
   `null` → `cleared`. Rejeté : tracer TOUT changement de type (bruit — un
   doc jamais suggéré n'a rien à faire dans les stats IA).

## Le decided-how

- **Migration 008** `008_ai_events.sql` (additive, idempotente) :

```sql
CREATE TABLE IF NOT EXISTS ai_events (
    id VARCHAR(36) PRIMARY KEY,
    document_id VARCHAR(36) NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    event TEXT NOT NULL CHECK (event IN ('suggested', 'accepted', 'corrected', 'cleared')),
    type_code TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_ai_events_document ON ai_events(document_id);
CREATE INDEX IF NOT EXISTS idx_ai_events_created ON ai_events(created_at DESC);
```

- **Worker** (`ai.rs::classify_document`, après l'UPDATE réussi
  `rows_affected == 1`, à côté de `recompute_for_document`) : INSERT
  `ai_events(id, document_id, event, type_code) VALUES (uuid, $doc,
  'suggested', $code)` — échec → `warn!` non bloquant.
- **PUT** (`update_document`, documents.rs:2066-2068) : quand
  `input.type_id.is_some() && row.ai_suggested` → après l'UPDATE réussi,
  INSERT l'event : `accepted` si `new_type_id == row.type_id`,
  `corrected` si type différent, `cleared` si `new_type_id` null ;
  `type_code` = code du type concerné (suggéré pour accepted, nouveau pour
  corrected, ancien pour cleared). Best-effort (`warn!`).
- **Endpoint statut** : `GET /api/admin/ai/status` dans un routeur admin
  (`require_role(ADMIN)`, miroir `documents_admin_router`). Handler :
  `{"enabled": bool, "model": String, "container": {"up": bool,
  "latency_ms": u64|null}, "loaded": [{"name": String, "size_vram_bytes":
  u64, "expires_in_seconds": u64|null}], "available": [{"name": String,
  "size_bytes": u64}]}` — sonde `GET /api/ps` puis `GET /api/tags` sous
  timeout 2 s ; injoignable → `container.up=false`, listes vides, 200
  quand même. `enabled=false` → réponse immédiate sans sonde (économie).
- **Endpoint stats** : `GET /api/admin/ai/stats` (même routeur) :
  `{"documents": {"pending": i64, "untyped": i64, "total": i64},
  "events": {"suggested": i64, "accepted": i64, "corrected": i64,
  "cleared": i64, "acceptance_rate": f64|null}, "by_type": [{"type_code":
  String, "suggested": i64, "accepted": i64, "corrected": i64}]}` —
  `pending` = `COUNT(*) WHERE ai_suggested AND deleted_at IS NULL` ;
  `acceptance_rate` = accepted/(accepted+corrected) (null si aucun) ;
  `by_type` = GROUP BY `type_code` sur les events (suggested/accepted/
  corrected). *(Ruling builder : tous les agrégats — events, taux,
  by_type, untyped, total — ne comptent que les documents VIVANTS
  (`deleted_at IS NULL`, JOIN documents) — périmètre homogène avec
  `pending` et les listes ; les events d'un doc soft-deleté sortent des
  KPI et disparaissent au hard-delete RGPD via CASCADE.)*
- **Front** : `ADMIN_TABS` + onglet `'ai'` (« IA », icône Lucide `Bot`) ;
  panneau Statut (cartes `hub-card` + `hub-badge` up/down, rafraîchi au
  clic et à l'entrée de l'onglet) ; panneau Classification (Stats HUBCSS :
  en attente / taux d'acceptation / corrigés ; table par type `.data-*`).
  Pas de polling automatique (charge à l'ouverture + bouton Actualiser) —
  performance et stabilité.

## Laissé au builder

- Placement exact des INSERT events (ordres SQL, uuids) et messages
  `warn!` ; classes HUBCSS précises des panneaux (miroir `SearchPurgePanel`)
  ; icône de l'onglet ; tests wiremock du status endpoint (ps/tags mockés,
  injoignable, disabled) + tests events (suggested au worker, accepted/
  corrected/cleared au PUT — 3 sous-cas) + stats agrégats + garde 403
  (user non-admin sur les 2 endpoints) ; `verify-feature` final + GPU réel
  (le dashboard doit montrer les DEUX modèles chargés après un warm-up).
