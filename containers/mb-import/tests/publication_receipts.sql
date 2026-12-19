-- Application half of publication evidence. The publication inserts its claim's row in the same
-- transaction as the rows it publishes, so the row exists exactly when that publication committed.
-- The check pins each row to the transaction that inserted it and makes the row immutable.
CREATE TABLE public.nntune_publication_receipts_v1 (
    claim uuid PRIMARY KEY,
    publisher text NOT NULL CHECK (publisher ~ '^[0-9a-f]{32}$'),
    app_xid xid8 NOT NULL DEFAULT pg_current_xact_id() CHECK (app_xid = pg_current_xact_id())
);
CREATE INDEX nntune_publication_receipts_v1_xid ON public.nntune_publication_receipts_v1 (app_xid);
