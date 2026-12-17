-- ged-am : opt-out de détection IA par dépôt + visibilité des échecs de
-- classification (design 2026-12-17-ged-ia-depot-phase1).
--
-- 1) `documents.ai_opt_out` : le dépôt (humain ou app M2M via le champ
--    multipart `ai_detect`) peut refuser la détection automatique
--    (classification doc-ia + métadonnées + identité) pour un lot entier.
--    L'OCR/recherche reste inchangé ; la relance manuelle manager
--    (« Détecter par l'IA ») n'est PAS bloquée par ce flag : il ne gouverne
--    que le pipeline automatique d'ingestion.
--
-- 2) Event `classify_failed` : miroir de `meta_failed` (migration 019) —
--    la classification (best-effort) échouait silencieusement quand doc-ia
--    était indisponible ; l'échec doit se voir côté UI (ticker ai-progress,
--    clé `ai_failed`).
--
-- Migration additive sur le style de 019 (même contrainte event) : le
-- CHECK conserve les 8 valeurs existantes et ajoute classify_failed.

ALTER TABLE documents ADD COLUMN ai_opt_out BOOLEAN NOT NULL DEFAULT FALSE;

ALTER TABLE ai_events DROP CONSTRAINT IF EXISTS ai_events_event_check;

ALTER TABLE ai_events ADD CONSTRAINT ai_events_event_check CHECK (
    event IN ('suggested', 'accepted', 'corrected', 'cleared',
              'identity_auto', 'meta_failed', 'meta_done', 'manual_edit',
              'classify_failed'));
