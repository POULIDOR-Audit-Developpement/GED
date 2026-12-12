# Politique de sécurité — GED

## Signaler une vulnérabilité

**Ne pas ouvrir d'issue publique.** Utilisez le signalement privé de
vulnérabilités GitHub (onglet *Security* → *Report a vulnerability*),
en incluant :

1. Une description claire du problème.
2. Les versions concernées (champ `VERSION`) ou les plages de commits.
3. Les étapes de reproduction ou une preuve de concept.
4. Une atténuation suggérée, le cas échéant.

- Accusé de réception visé : **72 h** ; évaluation : **7 jours**.
- Divulgation coordonnée : le rapporteur est crédité après correction, sauf
  demande contraire.

## Périmètre

- **Backend** : Rust (axum + sqlx + `hub-client` embarqué) — authentification
  JWT via le Hub, cloisonnement des domaines (`user_domains`, fail-closed),
  partages externes (`ft_shares`), registre de purges RGPD.
- **Frontend** : React (Vite) — configuration runtime injectée par entrypoint.
- **Déploiement** : Docker Compose, nginx (option HTTPS), scripts `scripts/`.

Hors périmètre : les instances auto-hébergées modifiées et l'infrastructure
du Hub lui-même (voir la politique du dépôt POULIDOR).

## Bonnes pratiques de déploiement

- Ne versionnez jamais `.env`, `ssl/server.*`, `backend/m2m_share.yaml` ni les
  données (`uploads/`, `postgres_data/`, `backups/`) — le `.gitignore` les
  couvre déjà, gardez-le ainsi.
- Changez `POSTGRES_PASSWORD` et `MEILI_MASTER_KEY` (`openssl rand -hex 32`)
  avant toute mise en production.
- Activez HTTPS (`HTTPS_ENABLED=true`, `make ssl`) si l'app est exposée hors
  réseau local ; les appels backend ↔ Hub restent en HTTP interne Docker.
- L'application s'attend à être enregistrée auprès d'un Hub POULIDOR qui
  valide les JWT (RS256, JWKS) — ne l'exposez pas sans Hub de référence.
