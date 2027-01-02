-- NNTune v2 migration 0105: the release a member chose when asking for a song.
--
-- A recording request may name the release the member found it on (an album
-- track, a single, a search result's edition). Each supporter keeps their own
-- choice, so a second member joining the same open request on another edition
-- does not overwrite the first. NULL means no release was named, as on every
-- row written before this migration.
--
-- Rollback: add only. An earlier build never reads or writes the column, and
-- its inserts leave it NULL.

SET search_path = public, pg_catalog;

-- A new check would read every row while the table is locked. NOT VALID covers
-- new rows at once; a later migration checks the old ones without that lock.
ALTER TABLE public.track_request_supporters
    ADD COLUMN IF NOT EXISTS release_mbid TEXT NULL,
    DROP CONSTRAINT IF EXISTS track_request_supporters_release_mbid_check,
    ADD CONSTRAINT track_request_supporters_release_mbid_check
        CHECK (release_mbid ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$') NOT VALID;
