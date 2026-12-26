-- NNTune v2 migration 0107: per-link return path on email magic links.
--
-- `return_path` holds the validated relative page path the member asked to
-- return to after signing in with this specific magic link. It is NULL for
-- existing rows, signup inbox proofs, and sign-ins started from bare /login.
-- Table grant: the runtime role's table-wide privileges on
-- public.magic_link_tokens already cover a new column.
--
-- Rollback: a build that does not read the column ignores it; drop it in a
-- later forward migration.

SET search_path = public, pg_catalog;

ALTER TABLE public.magic_link_tokens
    ADD COLUMN IF NOT EXISTS return_path TEXT;
