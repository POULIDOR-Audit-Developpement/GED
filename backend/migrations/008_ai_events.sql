-- ged-am : tableau de bord IA admin (design 2026-11-29-ged-ia-dashboard) —
-- migration ADDITIVE, idempotente (conventions socle).
-- Historique des événements IA : suggested (worker), accepted / corrected /
-- cleared (PUT humain sur un doc suggéré) — alimente le taux d'acceptation
-- et la qualité par type. Les events suivent la durée de vie du document
-- (CASCADE au hard-delete RGPD du sweep).
CREATE TABLE IF NOT EXISTS ai_events (
    id VARCHAR(36) PRIMARY KEY,
    document_id VARCHAR(36) NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    event TEXT NOT NULL CHECK (event IN ('suggested', 'accepted', 'corrected', 'cleared')),
    type_code TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_ai_events_document ON ai_events(document_id);
CREATE INDEX IF NOT EXISTS idx_ai_events_created ON ai_events(created_at DESC);
