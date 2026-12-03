-- Popular-feed run lease (row 161p): one row per cron run kind, held from
-- a run's cap count through its last insert or error. Additive, replay-safe.

SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.fulfilment_run_locks (
    name       TEXT PRIMARY KEY CHECK (name IN ('popular_feed')),
    holder     TEXT NOT NULL CHECK (char_length(holder) BETWEEN 1 AND 128),
    -- Unix epoch seconds; a lease past this is free to take.
    expires_at BIGINT NOT NULL
);
