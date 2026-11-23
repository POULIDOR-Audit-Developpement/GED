-- ged-am : identités externes proxy-metier (Task 1, plan
-- 2026-11-22-ged-identities-ged-am) — migration ADDITIVE, idempotente
-- (IF NOT EXISTS / DROP CONSTRAINT IF EXISTS — conventions socle : une
-- migration en échec partiel est re-jouée au prochain boot).
--
-- - documents : colonnes ext_source/ext_kind/ext_id/ext_nom/ext_prenom
--   NULLables — un document est rattaché à une identité externe Philia
--   OU à une fiche interne person_id (jamais les deux : CHECK
--   documents_ext_complete tout-ou-rien, la référence externe doit être
--   complète) ; documents_ext_kind_check borne le kind à client|salarie ;
--   index partiel idx_documents_ext (résolutions par identité).
-- - person_cache : cache de résolution proxy-metier (lookup/resolve_by_id)
--   — une ligne par identité externe, PK (ext_source, ext_kind, ext_id).
--   (Aucune colonne d'expiration : cached_at sert au diagnostic, la
--   fraîcheur est gérée par les tâches consommatrices.)
-- (Les drops de rollback ne sont PAS ici — 004, hors périmètre Task 1.)

ALTER TABLE documents ADD COLUMN IF NOT EXISTS ext_source TEXT;
ALTER TABLE documents ADD COLUMN IF NOT EXISTS ext_kind TEXT;
ALTER TABLE documents ADD COLUMN IF NOT EXISTS ext_id TEXT;
ALTER TABLE documents ADD COLUMN IF NOT EXISTS ext_nom TEXT;
ALTER TABLE documents ADD COLUMN IF NOT EXISTS ext_prenom TEXT;
ALTER TABLE documents DROP CONSTRAINT IF EXISTS documents_ext_kind_check;
ALTER TABLE documents ADD CONSTRAINT documents_ext_kind_check CHECK (ext_kind IN ('client','salarie'));
ALTER TABLE documents DROP CONSTRAINT IF EXISTS documents_ext_complete;
ALTER TABLE documents ADD CONSTRAINT documents_ext_complete CHECK (
  (ext_source IS NULL AND ext_kind IS NULL AND ext_id IS NULL AND ext_nom IS NULL AND ext_prenom IS NULL)
  OR (ext_source IS NOT NULL AND ext_kind IS NOT NULL AND ext_id IS NOT NULL AND ext_nom IS NOT NULL));
CREATE INDEX IF NOT EXISTS idx_documents_ext ON documents (ext_source, ext_kind, ext_id) WHERE ext_id IS NOT NULL;
CREATE TABLE IF NOT EXISTS person_cache (
    ext_source TEXT NOT NULL DEFAULT 'philia',
    ext_kind TEXT NOT NULL CHECK (ext_kind IN ('client','salarie')),
    ext_id TEXT NOT NULL,
    nom TEXT NOT NULL,
    prenom TEXT,
    ville TEXT,
    date_naissance DATE,
    agency_id TEXT,
    cached_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (ext_source, ext_kind, ext_id)
);
