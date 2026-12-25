-- NNTune v2 migration 0107: storage's receipt for each stored upload part.
--
-- The programmatic ingest overlay (workers/api/src/ingest_session_part_schema.sql)
-- is installed outside this manifest, so a database can hold it from before the
-- etag column existed. The API records each part's etag and completes a retried
-- session from it, so the column has to exist before that API ships; migrations
-- run first. A database without the overlay is left alone, and one that
-- already has the column keeps it unchanged.
--
-- The migrator must own the overlay table. The production schema preflight
-- (production_migrate.py preflight) reports a table it cannot alter before a
-- release, and this migration fails before any Worker ships if one slips by.
--
-- Rollback: add only. An earlier build never reads the column or uses the grant,
-- and its inserts leave the column NULL.

SET search_path = public, pg_catalog;

ALTER TABLE IF EXISTS public.ingest_session_part_checksums
    ADD COLUMN IF NOT EXISTS etag TEXT COLLATE "C"
        CHECK (octet_length(etag) BETWEEN 1 AND 1024);

-- The API writes receipts as soon as it ships, but the deploy's grants step runs
-- last, so the column arrives with its grant. The role exists only in production;
-- scripts/programmatic_ingest_grants.sql gives it the rest of this table's grants.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production'
       OR to_regclass('public.ingest_session_part_checksums') IS NULL
       OR to_regrole('nntune_fulfilment_ingest_production') IS NULL THEN
        RETURN;
    END IF;
    GRANT UPDATE (etag) ON public.ingest_session_part_checksums TO nntune_fulfilment_ingest_production;
END
$grant$;
