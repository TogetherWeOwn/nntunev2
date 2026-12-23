-- NNTune v2 migration 0123: a connected device's sign-off names the visit that it ends.
--
-- A page signs off as it leaves, and the browser can bring the same page back.
-- That sign-off has no latest arrival: PostgreSQL still carries out a statement
-- after the API gave its request up. `visit` is how often the page had signed off
-- when it last said something, so a sign-off removes only what was said before it.
--
-- Rollback: a build that does not read the column ignores it; drop it in a later
-- forward migration.

SET search_path = public, pg_catalog;

ALTER TABLE public.member_devices
    ADD COLUMN IF NOT EXISTS visit BIGINT NOT NULL DEFAULT 0;
