-- ged-am : identités clients/salariés LOCALES (design
-- 2026-12-02-ged-identites-locales, Task 1) — sortie de proxy-metier.
-- Migration MIXTE (restauration + nettoyage), idempotente (IF NOT EXISTS /
-- IF EXISTS — conventions socle : une migration en échec partiel est
-- re-jouée au prochain boot). Zéro donnée à porter : le cache person_cache
-- était vide et 0 document était rattaché (design §3).
--
-- - `persons` restaurée (schéma v0.3, cf. migration 001 initiale + drop
--   004) : fiches créées et gérées DANS la GED. Aucune unicité nom/prénom
--   (homonymes possibles, comme en v0.1-0.3) — la désambiguïsation passe
--   par `dossier_ref`. Ids VARCHAR(36) uuid4 : ils deviennent les
--   `documents.ext_id` (socle ext_* inchangé — l'ABSENCE VOLONTAIRE du
--   DEFAULT 'local' sur `documents.ext_source` est expliquée sous la table,
--   le « nouvelles écritures : ext_source = 'local' » étant porté PAR LE
--   CODE, follow-ups reviews 02/12 : header aligné sur la réalité du SQL).
-- - CHECK `ai_suggestions_kind_check` élargi au kind 'identity'
--   (suggestions du job identity, Task 2) — pattern migration 009.
-- - CHECK `ai_events_event_check` élargi à 'identity_auto' (rattachement
--   auto, sinon l'INSERT best-effort perd l'événement en silence — builder
--   check 02/12).
-- - CHECK `jobs_job_type_check` élargi au job 'identity' (enqueue par le
--   worker process_extract + l'endpoint analyze — Task 2 ; le SQL de
--   référence §5.1 l'omettait, l'INSERT serait sinon rejeté par la CHECK
--   posée en 013 — pattern migrations 009/013).
-- - `person_cache` SUPPRIMÉE : le cache de résolution proxy-metier n'a plus
--   de raison d'être (la GED ne dépend plus de PhiliaNG).

CREATE TABLE IF NOT EXISTS persons (
    id VARCHAR(36) PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('client','salarie')),
    nom TEXT NOT NULL,
    prenom TEXT NOT NULL,
    dossier_ref TEXT,
    notes TEXT,
    actif BOOL NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_persons_name ON persons (nom, prenom);
CREATE INDEX IF NOT EXISTS idx_persons_kind ON persons (kind) WHERE actif;

-- socle ext_* inchangé. ABSENCE VOLONTAIRE du « ALTER COLUMN ext_source
-- SET DEFAULT 'local' » du design §5.1 (builder check 02/12) : combiné à la
-- CHECK `documents_ext_complete` LAISSÉE INCHANGÉE (tout-ou-rien, ruling),
-- ce défaut ferait VIOLER la CHECK par tout INSERT omettant ext_source —
-- c'est-à-dire chaque document GÉNÉRAL écrit sans la colonne (fixtures de
-- tests, futurs INSERT app). Le « nouvelles écritures : ext_source = 'local'
-- » est porté PAR LE CODE : upload/PUT binde explicitement
-- `ResolvedIdentity::EXT_SOURCE = "local"` (routes/documents.rs), le job
-- `identity` écrit 'local' dans son UPDATE (Task 2). Aucune écriture
-- omise.

-- ai_suggestions : accueillir le kind 'identity'
ALTER TABLE ai_suggestions DROP CONSTRAINT IF EXISTS ai_suggestions_kind_check;
ALTER TABLE ai_suggestions ADD CONSTRAINT ai_suggestions_kind_check
  CHECK (kind IN ('classify','meta','identity'));

-- ai_events : accueillir le rattachement auto (sinon l'INSERT best-effort
-- perd l'événement en silence — builder check 02/12). V1 minimal :
-- identity_auto seul ; les actions manuelles restent visibles sur le document.
ALTER TABLE ai_events DROP CONSTRAINT IF EXISTS ai_events_event_check;
ALTER TABLE ai_events ADD CONSTRAINT ai_events_event_check
  CHECK (event IN ('suggested','accepted','corrected','cleared','identity_auto'));

-- jobs : accueillir le job 'identity' (Task 2 — enqueue extract/analyze)
ALTER TABLE jobs DROP CONSTRAINT IF EXISTS jobs_job_type_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_job_type_check
  CHECK (job_type IN ('extract','sync','meta','classify','identity'));

DROP TABLE IF EXISTS person_cache;
