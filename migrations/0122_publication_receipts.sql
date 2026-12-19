-- One receipt per publication claim on the mirror's placement gate. Request
-- fulfilment inserts its claim's row in the publication transaction, after the
-- bind, so the row exists exactly when that publication committed. A
-- transaction number survives a restore and is reused after it, so the mirror
-- writer and settlement read this row to prove which claim committed.
-- The check pins each row to the transaction that inserted it: an edit that
-- keeps the transaction fails, and a logical restore cannot reload a row.
-- The shape is the mirror writer's own receipt fixture. Keep the table and
-- its rows on rollback: an open claim may still need its receipt.
SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.nntune_publication_receipts_v1 (
    claim uuid PRIMARY KEY,
    publisher text NOT NULL CHECK (publisher ~ '^[0-9a-f]{32}$'),
    app_xid xid8 NOT NULL DEFAULT pg_current_xact_id() CHECK (app_xid = pg_current_xact_id())
);
CREATE INDEX IF NOT EXISTS nntune_publication_receipts_v1_xid ON public.nntune_publication_receipts_v1 (app_xid);

-- The publication writes its receipt as soon as it ships, but the deploy's
-- grants step runs last, so request fulfilment's grant arrives with the table.
-- It may add a receipt, never its transaction, and read receipts to settle.
-- The API runtime may read them. Nothing at runtime edits or removes one. The
-- roles exist only in production, so other databases are unchanged.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT ON public.nntune_publication_receipts_v1 TO nntune_launch_runtime;
    IF to_regrole('nntune_fulfilment_ingest_production') IS NOT NULL THEN
        GRANT SELECT, INSERT (claim, publisher) ON public.nntune_publication_receipts_v1
            TO nntune_fulfilment_ingest_production;
    END IF;
END
$grant$;
