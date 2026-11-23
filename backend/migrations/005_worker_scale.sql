-- ged-am : montée en charge worker (vague 2, spec 2026-11-23 §2.1) —
-- migration ADDITIVE, idempotente (IF NOT EXISTS — conventions socle :
-- une migration en échec partiel est re-jouée au prochain boot ; course
-- au boot simultané api+worker ou N workers bénigne).
--
-- - jobs.claimed_by : id d'instance claimante (GED_WORKER_INSTANCE_ID,
--   défaut hostname du container) — jamais purgé (diagnostic), ignoré par
--   le reste du code ;
-- - jobs.lease_until : fin de bail posée à chaque claim — un job 'running'
--   à bail expiré (ou sans bail : orphelin 0.5.x) est re-claimable par
--   n'importe quelle instance (remplace le reset orphelin global au boot).
--   PAS d'index dédié : le scan `state='running' AND lease_until < NOW()`
--   ne porte que quelques dizaines de lignes (N instances × batch_size),
--   idx_jobs_state suffit ;
-- - idx_documents_keyset : (created_at DESC, id DESC) partiel — sert le
--   chantier 5 (pagination keyset) et supprime le sort complet actuel de
--   la liste (aucun index sur created_at avant 005).

ALTER TABLE jobs ADD COLUMN IF NOT EXISTS claimed_by TEXT;
ALTER TABLE jobs ADD COLUMN IF NOT EXISTS lease_until TIMESTAMPTZ;
CREATE INDEX IF NOT EXISTS idx_documents_keyset
  ON documents (created_at DESC, id DESC) WHERE deleted_at IS NULL;
