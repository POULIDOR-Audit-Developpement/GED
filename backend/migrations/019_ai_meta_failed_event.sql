-- ged-am : événement d'échec IA (design 2026-12-14-meta-fail-visibility) —
-- la relance des métadonnées (job `meta`, best-effort) échouait
-- SILENCIEUSEMENT quand doc-ia était indisponible (casse réelle 14/12 :
-- panne Ollama, champ de type attendu jamais extrait, aucun retour UI).
--
-- Migration ADDITIVE : le CHECK de la colonne `event` est étendu à la
-- valeur `meta_failed` (les 5 valeurs existantes sont conservées telles
-- quelles — suggested / accepted / corrected / cleared / identity_auto,
-- cf. migration d'origine de ai_events).

ALTER TABLE ai_events DROP CONSTRAINT ai_events_event_check;

ALTER TABLE ai_events ADD CONSTRAINT ai_events_event_check CHECK (event = ANY(
    ARRAY['suggested'::text, 'accepted'::text, 'corrected'::text,
          'cleared'::text, 'identity_auto'::text, 'meta_failed'::text]));
