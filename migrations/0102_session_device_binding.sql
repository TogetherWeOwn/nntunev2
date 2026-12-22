-- NNTune v2 migration 0102: the device-bound session key.
--
-- `dbsc_public_key` holds the P-256 public key (a JWK) a Chrome browser
-- registered for this session through Device Bound Session Credentials. It is
-- NULL for every existing row and for every session whose browser did not
-- register one. Table grant: the runtime role's table-wide privileges on
-- public.sessions already cover a new column.
--
-- Rollback: a build that does not read the column ignores it; drop it in a
-- later forward migration.

SET search_path = public, pg_catalog;

ALTER TABLE public.sessions
    ADD COLUMN IF NOT EXISTS dbsc_public_key TEXT;
