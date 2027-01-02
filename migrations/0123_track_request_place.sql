-- A repeated recording can identify different audio at each place on a release.
-- Older writers omit both columns. A rollback leaves them in place.
SET search_path = public, pg_catalog;

-- A new check would read every row while the table is locked. NOT VALID covers
-- new rows at once; a later migration checks the old ones without that lock.
ALTER TABLE public.track_request_supporters
    ADD COLUMN IF NOT EXISTS medium_no SMALLINT,
    ADD COLUMN IF NOT EXISTS track_no SMALLINT,
    DROP CONSTRAINT IF EXISTS track_request_supporters_medium_no_check,
    ADD CONSTRAINT track_request_supporters_medium_no_check CHECK (medium_no >= 0) NOT VALID,
    DROP CONSTRAINT IF EXISTS track_request_supporters_track_no_check,
    ADD CONSTRAINT track_request_supporters_track_no_check CHECK (track_no >= 0) NOT VALID,
    DROP CONSTRAINT IF EXISTS track_request_place_whole,
    ADD CONSTRAINT track_request_place_whole
        CHECK ((medium_no IS NULL) = (track_no IS NULL) AND (medium_no IS NULL OR release_mbid IS NOT NULL))
        NOT VALID;
