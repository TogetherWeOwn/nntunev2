-- A destination belongs to one email link. Existing links and signup proofs
-- have no destination and continue to use the default landing page.
SET search_path = public, pg_catalog;

ALTER TABLE public.magic_link_tokens
    ADD COLUMN IF NOT EXISTS return_path TEXT;
