-- NNTune v2 migration 0117: a liked song keeps the edition it was liked on.
--
-- An original and its remaster share recording MBIDs but are different audio, so
-- a like that names the recording alone cannot say which one the member chose.
-- `release_mbid`, `medium_no` and `track_no` are the published copy the member
-- liked, the same shape 0115 gives playlist rows. All three stay NULL for a like
-- saved before this migration, imported from a device or written by an older
-- build: those name no edition, and none is guessed for them.
--
-- Rollback: an older build reads `kind`, `target_id` and `signal` alone, so it
-- plays each liked song by its recording and keeps these columns. A song it
-- unlikes and likes again comes back without an edition. To reverse, drop the
-- columns in a later migration.

SET search_path = public, pg_catalog;

-- A new check would read every row while the table is locked. NOT VALID covers
-- new rows at once; a later migration checks the old ones without that lock.
ALTER TABLE public.account_taste
    ADD COLUMN IF NOT EXISTS release_mbid TEXT,
    ADD COLUMN IF NOT EXISTS medium_no SMALLINT,
    ADD COLUMN IF NOT EXISTS track_no SMALLINT,
    DROP CONSTRAINT IF EXISTS account_taste_release_mbid_check,
    ADD CONSTRAINT account_taste_release_mbid_check
        CHECK (release_mbid IS NULL OR char_length(release_mbid) = 36) NOT VALID,
    DROP CONSTRAINT IF EXISTS account_taste_medium_no_check,
    ADD CONSTRAINT account_taste_medium_no_check CHECK (medium_no >= 0) NOT VALID,
    DROP CONSTRAINT IF EXISTS account_taste_track_no_check,
    ADD CONSTRAINT account_taste_track_no_check CHECK (track_no >= 0) NOT VALID,
    DROP CONSTRAINT IF EXISTS account_taste_place_whole,
    ADD CONSTRAINT account_taste_place_whole
        CHECK ((medium_no IS NULL) = (track_no IS NULL) AND (medium_no IS NULL OR release_mbid IS NOT NULL))
        NOT VALID;
