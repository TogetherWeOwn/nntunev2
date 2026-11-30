SET search_path = public, pg_catalog;

-- Seed only after verifying the curated snapshot loaded into this mirror.
CREATE TABLE IF NOT EXISTS public.mb_cc0_refresh_state (
    singleton BOOLEAN PRIMARY KEY CHECK (singleton),
    sequence BIGINT NOT NULL CHECK (sequence > 0),
    schema_sequence INTEGER NOT NULL CHECK (schema_sequence > 0),
    published_at TIMESTAMPTZ NOT NULL,
    snapshot_sha256 TEXT NOT NULL CHECK (snapshot_sha256 ~ '^[0-9a-f]{64}$')
);
