-- ged-am : provenance de dépôt (app déposante) + traçabilité du callback IA
-- (design 2026-12-20-ged-phase2-provenance-callback).
--
-- 1) `documents.source_app` : slug de l'app déposante (header `X-App-Slug`
--    sur POST /api/documents, convention parc ft_shares §7). NULL = dépôt
--    humain ou app sans header. Trace incontestable conservée : `uploaded_by`
--    (= client_id du service account, jamais écrasé).
--    Backfill : les dépôts historiques d'inv-si portent
--    `metadata->>'source' = 'inv-si'` (produit par inv-si/services/ged_client.py)
--    — fiable ; les autres valeurs (ex. "smoke") ne sont pas des slugs → ignorées.
--    PAS de callback rétroactif : le backfill ne fait que renseigner la
--    provenance (principe phase 1 « jamais d'enrichissement rétroactif »).
--
-- 2) Event `ai_notified` : le callback des résultats IA vers l'app déposante
--    est tracé (job `notify` → outbox garantie) — miroir meta_failed/
--    classify_failed (019/021).

ALTER TABLE documents ADD COLUMN IF NOT EXISTS source_app VARCHAR(100);

UPDATE documents SET source_app = 'inv-si'
WHERE source_app IS NULL AND metadata->>'source' = 'inv-si';

ALTER TABLE ai_events DROP CONSTRAINT IF EXISTS ai_events_event_check;

ALTER TABLE ai_events ADD CONSTRAINT ai_events_event_check CHECK (
    event IN ('suggested', 'accepted', 'corrected', 'cleared',
              'identity_auto', 'meta_failed', 'meta_done', 'manual_edit',
              'classify_failed', 'ai_notified'));

-- jobs : accueillir le job 'notify' (callback résultats IA vers l'app
-- déposante — design 2026-12-20-ged-phase2, pattern migrations 009/013/017).
ALTER TABLE jobs DROP CONSTRAINT IF EXISTS jobs_job_type_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_job_type_check
  CHECK (job_type IN ('extract','sync','meta','classify','identity','notify'));
