-- 009 — IA v2 (design 2026-11-29-ged-corrections-ia-liste, Task 1) :
-- - documents.ai_meta_suggested : titre/dates/métadonnées posés par le job
--   `meta` (auto + flag, miroir `ai_suggested` de la 007) ; toute édition
--   humaine du champ concerné fait tomber le flag (documents.rs).
-- - document_types.meta_schema : champs de métadonnées SUGGÉRÉS par type
--   (tableau JSONB [{key, label, kind ∈ text|number|date}] ; NULL = aucun).
--   Préremplit l'éditeur de métadonnées et alimente le prompt du job `meta`.
-- - jobs.job_type : élargi additivement au nouveau job 'meta' (CHECK
--   reconstructé — PostgreSQL n'altère pas un CHECK en place).
ALTER TABLE documents ADD COLUMN IF NOT EXISTS ai_meta_suggested BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE document_types ADD COLUMN IF NOT EXISTS meta_schema JSONB;
ALTER TABLE jobs DROP CONSTRAINT IF EXISTS jobs_job_type_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_job_type_check CHECK (job_type IN ('extract','sync','meta'));
