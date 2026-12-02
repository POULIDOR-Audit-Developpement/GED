-- ged-am : seuils de rôles RUNTIME (design 2026-12-02-fiche-personne,
-- Task 1) — 4 gates dynamiques configurables par l'admin dans l'UI des
-- settings, sans redémarrage (lecture 1-ligne PK par requête gate).
--
-- Migration ADDITIVE idempotente (IF NOT EXISTS / ON CONFLICT DO NOTHING —
-- conventions socle) :
-- - `role_thresholds` : clé/valeur, `min_role` ∈ {viewer, user, manager,
--   admin} (validation côté API — 422 rôle inconnu ; une valeur inconnue
--   en base retombe sur le défaut + warn, jamais d'ouverture silencieuse) ;
-- - seed des 4 défauts DÉCIDÉS (design §1) : lookup=USER et dépôt=USER
--   (abaissés — consultation et dépôt ouverts aux utilisateurs habilités),
--   édition=MANAGER et CRUD persons=MANAGER (inchangés vs v0.23.0).
--   ON CONFLICT DO NOTHING : une valeur déjà ajustée par l'admin sur un
--   environnement existant n'est JAMAIS écrasée par la migration.
-- Les opérations hors périmètre (DELETE document, analyze, reindex,
-- partage FT, admin habilitations…) gardent leurs gates hub-client actuelles.

CREATE TABLE IF NOT EXISTS role_thresholds (
    key TEXT PRIMARY KEY,
    min_role TEXT NOT NULL
);

INSERT INTO role_thresholds (key, min_role) VALUES ('persons_lookup', 'user')
    ON CONFLICT (key) DO NOTHING;
INSERT INTO role_thresholds (key, min_role) VALUES ('documents_upload', 'user')
    ON CONFLICT (key) DO NOTHING;
INSERT INTO role_thresholds (key, min_role) VALUES ('documents_edit', 'manager')
    ON CONFLICT (key) DO NOTHING;
INSERT INTO role_thresholds (key, min_role) VALUES ('persons_crud', 'manager')
    ON CONFLICT (key) DO NOTHING;
