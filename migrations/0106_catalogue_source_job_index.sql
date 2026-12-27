-- 0106: index catalogue_s3_sources by source job (app target). The build blocks
-- writes to the table, not reads, until the file commits. IF NOT EXISTS accepts an
-- index an operator already built. Rollback is a forward migration dropping it.
SET search_path = public, pg_catalog;

-- 0073 creates the table only in the production database.
DO $index$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;

    CREATE INDEX IF NOT EXISTS catalogue_s3_sources_source_job_id_idx
        ON public.catalogue_s3_sources (source_job_id);
END
$index$;
