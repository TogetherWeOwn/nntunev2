-- NNTune v2 migration 0099: the facts radio ranks on, cached per recording.
--
-- Reading them from the MusicBrainz mirror is random-I/O bound (seconds for a
-- few thousand songs), so `GET /v1/radio` fills this table 60 songs per
-- request and ranks from it. One row per recording MBID holds what a radio
-- item shows (its earliest album release's title, track and artist) and what
-- the ranking compares (release group, year, country, artist type).
--
-- Only public MusicBrainz facts: no member data, no foreign key to `users`,
-- nothing to cascade on account deletion. A row is a cache entry; deleting
-- any of them only makes the next radio read them again.
--
-- Rollback: a build that does not read the table ignores it; drop it in a
-- later forward migration.

SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.radio_track_features (
    recording_mbid     UUID PRIMARY KEY,
    release_mbid       UUID NOT NULL,
    title              TEXT NOT NULL,
    duration_ms        INTEGER NULL,
    medium_no          SMALLINT NULL,
    track_no           SMALLINT NULL,
    release_title      TEXT NOT NULL,
    artist_mbid        UUID NULL,
    artist_name        TEXT NULL,
    release_group_mbid UUID NULL,
    year               SMALLINT NULL,
    country            TEXT NULL,
    artist_type        TEXT NULL,
    filled_at          BIGINT NOT NULL CHECK (filled_at >= 0 AND filled_at <= 253402300799)
);

-- Production's launch runtime role is granted table by table (see 0085), so a
-- new table needs its grant here or every radio read answers 503 there. The
-- role exists only in production, so other databases are unchanged.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, UPDATE ON public.radio_track_features TO nntune_launch_runtime;
END
$grant$;
