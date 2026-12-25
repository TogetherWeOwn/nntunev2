-- A repeated recording can identify different audio at each place on a release.
-- Older writers omit both columns. A rollback leaves them in place.
SET search_path = public, pg_catalog;

ALTER TABLE public.track_request_supporters
    ADD COLUMN IF NOT EXISTS medium_no SMALLINT CHECK (medium_no >= 0),
    ADD COLUMN IF NOT EXISTS track_no SMALLINT CHECK (track_no >= 0),
    DROP CONSTRAINT IF EXISTS track_request_place_whole,
    ADD CONSTRAINT track_request_place_whole
        CHECK ((medium_no IS NULL) = (track_no IS NULL) AND (medium_no IS NULL OR release_mbid IS NOT NULL));
