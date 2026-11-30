-- 013 — Job `classify` (bouton détection IA manuelle) : la classification
-- doc-ia devient déclenchable À LA DEMANDE depuis les actions d'un document
-- SANS type (menu « … » / clic droit, manager+ — endpoint
-- POST /api/documents/{id}/analyze). Le job enchaîne méta + sync côté
-- worker (miroir ingestion) ; les documents DÉJÀ typés passent par le job
-- `meta` existant (métadonnées seulement, jamais de re-classification —
-- garde v1 : les types posés par un humain restent inviolables).
-- Élargissement additif du CHECK job_type (pattern migration 009 —
-- PostgreSQL n'altère pas un CHECK en place).
ALTER TABLE jobs DROP CONSTRAINT IF EXISTS jobs_job_type_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_job_type_check CHECK (job_type IN ('extract','sync','meta','classify'));
