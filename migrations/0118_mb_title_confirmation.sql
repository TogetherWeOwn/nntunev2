-- Existing titles stay unconfirmed until a granted replay checks them.
-- Revision also separates cache entries for writes at the same sequence.
-- Keep both columns on rollback and withdraw confirmation with titles-clear.
SET search_path = public, pg_catalog;

ALTER TABLE public.mb_cc0_refresh_state
    ADD COLUMN IF NOT EXISTS revision BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS titles_sequence BIGINT;
