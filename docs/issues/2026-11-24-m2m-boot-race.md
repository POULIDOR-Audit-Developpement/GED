# Issue — Course d'identité M2M au boot multi-instances (ged-am ≥ 0.6.0)

> Document de diagnostic destiné à une IA/équipe chargée de la correction
> (côté **socle hub-client** et/ou **Hub central**). Autonome : tout le
> contexte utile est ici. Rien de cela ne bloque ged-am — l'app converge et
> reste fonctionnelle — mais le churn d'identité au boot est bruyant et
> évitable.

## 1. Contexte

- **App** : ged-am 0.6.0 — backend Rust/axum embarquant le socle
  `hub-client` (crate vendue dans `backend/hub-client/`, parité stricte avec
  le socle Python `hub_client.py`).
- **Déploiement** : docker compose, **3 instances** de la même app depuis la
  vague 2 :
  - `api` (serve HTTP, worker d'ingestion désactivé),
  - `worker-1`, `worker-2` (ingestion/OCR, `GED_WORKER_ONLY=1`, scalable
    `--scale worker=N`).
- Chaque instance embarque le même registry socle :
  - credentials locales dans `storage/.hub_credentials`
    (`client_id\nclient_secret\nversion`, 0600) + lock fichier
    `.hub_register.lock` (flock) — **par instance** : api et workers n'ont
    AUCUN volume partagé pour ce chemin,
  - register self-healing : sur 401 « Secret invalide » → `auto_resync`
    (cooldown 30 s, retry backoff, max 3) → `POST /api/apps/register`
    ré-émet des credentials pour le slug,
  - mint M2M : `POST /api/auth/token` (client_credentials).

## 2. Symptômes observés (logs réels, boot 0.6.0 `--scale worker=2`)

Chronologie au boot simultané des 3 instances (tous conteneurs démarrent à
±1 s) :

```
21:23:41  api      WARN  Erreur 401 - Secret invalide (tentative 1/3)
21:23:41  api      WARN  Secret invalide détecté, resynchronisation automatique…
21:23:41  worker-1 WARN  Erreur 401 - Secret invalide (tentative 1/3)
21:23:41  worker-1 INFO  POST /api/apps/register (self-healing, slug: ged-am)
21:23:41  worker-1 INFO  ✅ Credentials récupérés via register (resync #1)
21:23:41  api      INFO  ✅ Credentials récupérés via register (resync #1)
21:23:42  api      WARN  Erreur 401 - Secret invalide (tentative 2/3)
21:23:42  api      WARN  Resync ignoré (dernier il y a 1s, cooldown 30s)
21:23:42  api      ERROR ❌ Resync échoué
21:23:42  api      ERROR ❌ Impossible d'obtenir un token M2M
21:25:00  api      WARN  Erreur 401 - Secret invalide (tentative 1/3)
21:25:00  api      INFO  POST /api/apps/register (self-healing)
21:25:00  api      INFO  ✅ Credentials récupérés via register (resync #2)
-- puis calme définitif (api : 2 resyncs au total, workers : 1 chacun)
```

- État final : `/api/health/detailed` → `status: healthy`,
  `hub.connected: true`, `can_authenticate: true`, 5 services découverts,
  outbox 0 pending. **Convergence garantie par le self-healing, aucun
  impact fonctionnel observé.**
- Coût : ~5 cycles 401/register au boot pour 3 instances ; bruit d'ERROR
  alarmant dans les logs ; churn d'identité (chaque register ré-émet un
  secret → invalide les 2 autres instances jusqu'à leur resync).

## 3. Mécanisme (diagnostic)

1. Les 3 instances bootent ensemble et appellent le registry socle
   indépendamment (pas de volume partagé `.hub_credentials`).
2. Le premier `register` (ou self-heal sur 401) fait ré-émettre un **secret
   neuf** pour le slug `ged-am` par le Hub.
3. Les **2 autres instances** détiennent alors un secret périmé : leur mint
   M2M suivant renvoie 401 « Secret invalide » → resync self-healing →
   ré-émission → invalide à nouveau la 3ᵉ…
4. Le mécanisme converge (cooldown 30 s + max 3 tentatives + resync
   suivant réussi) mais chaque instance doit passer par un cycle 401
   supplémentaire, dans un ordre arbitraire : d'où 1 à 2 resyncs par
   instance au boot, dont un `ERROR` quand le cooldown retarde le 2ᵉ
   resync (tentative 2/3).
5. En régime stable le système est calme : le churn est **purement un
   phénomène de boot simultané** (chaque `docker compose up -d --scale
   worker=N` le rejoue ; un redémarrage d'UNE instance ne déclenche qu'un
   seul resync, sans invalider les autres — le register du Hub ré-émet alors
   pour elle et les autres subissent un 401/resync au prochain mint).

## 4. Contraintes pour la correction

- `hub-client` est **vendu** dans chaque app (aucune divergence unilatérale
  app-side) : la correction doit vivre dans le **socle** (hub-client
  Rust + portage Python parité) et/ou le **Hub central**.
- Multi-langage : le socle existe en Python (legacy/apps existantes) et
  Rust (apps fines) — toute correction doit être symétrique ou compatible.
- N'importe quelle app peut tourner en N instances (le cas d'usage est
  voulu : scaling d'ingestion ged-am).
- Compatibilité ascendante : les apps déjà déployées avec credentials
  locales doivent continuer à converger (le self-healing actuel DOIT rester
  le filet).

## 5. Pistes de correction (à arbitrer)

| # | Piste | Portée | Effet attendu |
|---|---|---|---|
| A | **Volume credentials partagé** entre instances de la même app (compose : monter un volume commun `hub-credentials:/app/storage`) + le flock existant sérialise déjà les écrivains | compose/socle (doc) | Un seul fichier de credentials pour N instances → plus de ré-émission concurrente ; le self-healing existant devient sain en multi-instances. Effort minime, aucune API modifiée. Vérifier l'isolation entre APPS différentes (un volume par app). |
| B | **Register idempotent côté Hub** : re-register d'une app connue avec credentials VALIDES ne ré-émet pas de secret nouveau (le secret actuel reste accepté) ; ré-émission uniquement sur rotate explicite / 403 | Hub | La course au boot devient inoffensive (N registers identiques → même secret). Attention : change le contrat de sécurité du register (ré-émission = rotation anti-fuite aujourd'hui). |
| C | **Rotation douce** : `regenerate-secret` accepte l'ancien secret + le nouveau pendant une fenêtre de grâce (ex. 5 min) ; les autres instances resyncent sans 401 durable | Hub | Compromis B : rotation conservée, course masquée. |
| D | **Tokens SA longs** (durée ≥ uptime typique) : le mint initial par instance suffit ; le register ne sert qu'au premier jour | Hub + socle | Réduit radicalement les mint/register en régime stable (déjà partiellement le cas : token SA en cache 28 min). |

Recommandation de départ : **A** (immédiat, zéro API) + **B ou C** en dur
socle/Hub pour les déploiements sans volume partagé.

## 6. Reproduction

```bash
cd APPS/ged-am          # ≥ 0.6.0
docker compose up -d --scale worker=2
sleep 60
docker compose logs api worker | grep -E "Secret invalide|resync|register \(self"
# attendu aujourd'hui : ~5 cycles 401/register convergents
# objectif après correction : 0 cycle de ré-émission croisée au boot
```

## 7. Critères d'acceptation

1. Boot simultané N instances (N ≥ 2) : **aucun** 401 « Secret invalide »
   croisé (ou borné au seul premier mint d'une instance fraîche).
2. Aucun `ERROR` « Resync échoué » au boot.
3. Une app existante en mono-instance se met à jour sans migration
   manuelle des credentials.
4. Le self-healing actuel reste fonctionnel (filet) pour les cas
   légitimes de rotation.
