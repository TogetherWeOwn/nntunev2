-- Rollback reference for the publication receipts migration, for a disposable
-- or separately approved database. It withdraws request fulfilment's receipt
-- grant and changes no row. The table and every receipt stay: an open claim on
-- the mirror may still need its receipt, and nothing can recreate one. First
-- switch the mirror writer back to the version that needs no receipt, then
-- retire the publication code that writes them; a publication that still
-- writes one is refused and publishes nothing. Reapply the migration and the
-- deploy's grants to restore it.
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL search_path = public, pg_catalog;
DO $withdraw$
BEGIN
    IF to_regrole('nntune_fulfilment_ingest_production') IS NOT NULL THEN
        REVOKE ALL ON public.nntune_publication_receipts_v1 FROM nntune_fulfilment_ingest_production;
    END IF;
END
$withdraw$;
COMMIT;
