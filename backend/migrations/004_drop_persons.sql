-- ged-am : suppression du CRUD fiches (Task 7/8, plan
-- 2026-11-22-ged-identities-ged-am) — migration DESTRUCTIVE, filet de
-- sécurité AVANT drop (specs section 7) :
-- 1. les noms des fiches liées sont copiés en
--    `documents.metadata->'legacy_person'` {nom, prenom, kind} — garde :
--    clé déjà présente = intacts (COALESCE(... ? ..., false) : metadata
--    NULL REÇOIT le filet, ruling contrôleur) ;
-- 2. `documents.person_id` NULLée puis colonne droppée (FK d'abord) ;
-- 3. table `persons` droppée.
-- Ré-application-safe (IF EXISTS partout, UPDATE à gardes idempotents) —
-- convention socle : une migration en échec partiel est re-jouée au
-- prochain boot. Le code n'écrit plus person_id depuis Task 6 (upload
-- ext_*), Task 7 a retiré les dernières références (CRUD, PUT legacy,
-- purge_log).

UPDATE documents d SET metadata = COALESCE(d.metadata,'{}'::jsonb) || jsonb_build_object(
         'legacy_person', jsonb_build_object('nom', p.nom, 'prenom', p.prenom, 'kind', p.kind))
FROM persons p WHERE d.person_id = p.id AND COALESCE((d.metadata ? 'legacy_person'), false) = false;
UPDATE documents SET person_id = NULL WHERE person_id IS NOT NULL;
ALTER TABLE documents DROP CONSTRAINT IF EXISTS documents_person_id_fkey;
ALTER TABLE documents DROP COLUMN IF EXISTS person_id;
DROP TABLE IF EXISTS persons;
