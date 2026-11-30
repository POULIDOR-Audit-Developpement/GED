-- Ticker ai-progress (design 2026-12-01-ai-ticker) : MAX(updated_at) sondé
-- toutes les 1-3 s par GET /api/documents/ai-progress — index obligatoire
-- pour éviter le seq scan à chaque tick.
CREATE INDEX IF NOT EXISTS idx_documents_updated_at ON documents (updated_at);
