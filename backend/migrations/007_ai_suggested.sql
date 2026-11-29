-- ged-am : classification IA v1 (design 2026-11-29-ged-ia-classification) —
-- migration ADDITIVE, idempotente (conventions socle).
-- Flag de traçabilité : TRUE = type posé par le modèle IA, tombe à la
-- première modification humaine du type (PUT, cf. documents.rs).
ALTER TABLE documents ADD COLUMN IF NOT EXISTS ai_suggested BOOLEAN NOT NULL DEFAULT FALSE;
