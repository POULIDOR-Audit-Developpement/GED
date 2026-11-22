-- ged-am : migration GED v2 (plan 2026-11-22-ged-am-v2, Task 1) — contenu
-- EXACT de la spec v2 §4 : domaines métier + rétention (document_types),
-- extraction/rétention/metadata/versioning/4 statuts (documents), index
-- (dont GIN jsonb_path_ops), file de jobs du worker, habilitations par
-- domaine (cloisonnement RH / médico-social), journal des purges RGPD,
-- seed des domaines/durées par défaut. Appliquée au boot par
-- hub_client::database.apply_migrations (comme 001_).
-- Conventions socle : ids VARCHAR(36) (uuid4), TIMESTAMPTZ NOT NULL DEFAULT
-- NOW(), TZ=UTC.

-- document_types : domaine métier + durée de conservation
ALTER TABLE document_types ADD COLUMN domain TEXT NOT NULL DEFAULT 'both'
  CHECK (domain IN ('rh','medicosocial','both'));
ALTER TABLE document_types ADD COLUMN retention_years INT NULL
  CHECK (retention_years IS NULL OR retention_years BETWEEN 1 AND 100);
-- NULL = jamais purgée automatiquement (ex. diplômes : durée carrière)

-- documents : extraction, rétention, metadata, versioning, statuts
ALTER TABLE documents ADD COLUMN text_content TEXT NULL;
ALTER TABLE documents ADD COLUMN search_status TEXT NOT NULL DEFAULT 'pending'
  CHECK (search_status IN ('pending','indexed','failed','skipped'));
ALTER TABLE documents ADD COLUMN retention_until DATE NULL;
ALTER TABLE documents ADD COLUMN metadata JSONB NULL;
ALTER TABLE documents ADD COLUMN parent_document_id VARCHAR(36) NULL REFERENCES documents(id);
ALTER TABLE documents DROP CONSTRAINT IF EXISTS documents_status_check;
ALTER TABLE documents ADD CONSTRAINT documents_status_check
  CHECK (status IN ('brouillon','en_attente_signature','actif','archive'));

CREATE INDEX idx_documents_sha256 ON documents (sha256);
CREATE INDEX idx_documents_parent ON documents (parent_document_id)
  WHERE parent_document_id IS NOT NULL;
CREATE INDEX idx_documents_retention ON documents (retention_until)
  WHERE retention_until IS NOT NULL;
CREATE INDEX idx_documents_search_status ON documents (search_status)
  WHERE search_status IN ('pending','failed');
CREATE INDEX idx_documents_metadata ON documents USING GIN (metadata jsonb_path_ops)
  WHERE metadata IS NOT NULL;

-- file de jobs du worker
CREATE TABLE jobs (
  id VARCHAR(36) PRIMARY KEY,
  document_id VARCHAR(36) NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  job_type TEXT NOT NULL CHECK (job_type IN ('extract','sync')),
  state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending','running','done','error','skipped')),
  attempts INT NOT NULL DEFAULT 0,
  last_error TEXT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_jobs_state ON jobs (state, created_at) WHERE state IN ('pending','running');

-- habilitations par domaine (cloisonnement RH / médico-social)
CREATE TABLE user_domains (
  sub VARCHAR(100) NOT NULL,
  domain TEXT NOT NULL CHECK (domain IN ('rh','medicosocial')),
  PRIMARY KEY (sub, domain)
);

-- traçabilité des purges RGPD (la ligne documents disparaît, le log reste)
CREATE TABLE purge_log (
  id VARCHAR(36) PRIMARY KEY,
  document_id VARCHAR(36) NULL,
  titre TEXT NOT NULL,
  filename TEXT NOT NULL,
  person_id VARCHAR(36) NULL,
  sha256 CHAR(64) NULL,
  retention_until DATE NULL,
  purged_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
  details JSONB NULL
);

-- seed : domaines et durées par défaut (éditables admin)
UPDATE document_types SET domain='both',    retention_years=5    WHERE code='contrat';
UPDATE document_types SET domain='both',    retention_years=5    WHERE code='avenant';
UPDATE document_types SET domain='both',    retention_years=3    WHERE code='justificatif';
UPDATE document_types SET domain='rh',      retention_years=NULL WHERE code='diplome';
