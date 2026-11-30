-- ged-am : bascule moteur doc-ia (design 2026-11-30-docia-branchement-ged) —
-- migration ADDITIVE, idempotente (conventions socle).
-- Réponse doc-ia par analyse (kind classify|meta), SANS le texte extrait
-- (arbitrage 30/11 : jamais de contenu dérivé du document hors durée de
-- vie RGPD). Suit la durée de vie du document (CASCADE au hard-delete du
-- sweep RGPD — miroir ai_events, migration 008).
CREATE TABLE IF NOT EXISTS ai_suggestions (
    id VARCHAR(36) PRIMARY KEY,
    document_id VARCHAR(36) NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('classify', 'meta')),
    result JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_ai_suggestions_document ON ai_suggestions(document_id);
CREATE INDEX IF NOT EXISTS idx_ai_suggestions_created ON ai_suggestions(created_at DESC);
