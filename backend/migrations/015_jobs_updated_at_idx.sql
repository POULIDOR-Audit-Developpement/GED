-- Ticker ai-progress (design 2026-12-01-ai-ticker, revue finale #1) : le
-- tick sonde MAX(updated_at) sur jobs ET documents — sans cet index, seq
-- scan à chaque sondage (1 req/s en vol), coût croissant avec les jobs
-- error/pending jamais purgés.
CREATE INDEX IF NOT EXISTS idx_jobs_updated_at ON jobs (updated_at);
