-- ged-am : événements d'échec ET de succès IA (design
-- 2026-12-14-meta-fail-visibility) — la relance des métadonnées (job `meta`,
-- best-effort) échouait silencieusement quand doc-ia était indisponible
-- (casse réelle 14/12 : panne Ollama, champ de type attendu jamais extrait,
-- aucun retour UI). Fix review : le succès d'une relance trace aussi
-- (meta_done) — sinon l'état d'échec resterait le dernier event après le
-- remède même (review Critical 2) ; et l'édition humaine des métadonnées
-- (manual_edit) efface l'avertissement (review Important).
--
-- Migration additive sur le style de 017 (même contrainte event) : le CHECK
-- conserve les 5 valeurs existantes (suggested / accepted / corrected /
-- cleared / identity_auto) et ajoute meta_failed / meta_done / manual_edit.

ALTER TABLE ai_events DROP CONSTRAINT IF EXISTS ai_events_event_check;

ALTER TABLE ai_events ADD CONSTRAINT ai_events_event_check CHECK (
    event IN ('suggested', 'accepted', 'corrected', 'cleared',
              'identity_auto', 'meta_failed', 'meta_done', 'manual_edit'));
