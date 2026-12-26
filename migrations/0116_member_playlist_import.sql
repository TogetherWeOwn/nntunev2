-- NNTune v2 migration 0115: imported playlists keep every row, and each row its place.
--
-- `member_playlist_tracks` holds a recording once per playlist, so it cannot
-- hold a repeat or a row the catalogue does not know. Those rows live in
-- `member_playlist_slots`, with positions from the same sequence. A slot
-- without a recording keeps the title, artist and album the member's file gave.
-- `release_mbid` is the edition the member confirmed, NULL for a song added in
-- NNTune. A release can list one recording twice with different audio, at 1.1
-- and 1.3 say, so a row also keeps the disc and track number it chose. Both
-- stay NULL for a song the release lists once and for a song added in NNTune.
-- `member_playlist_entries` is the whole playlist, one row per position.
--
-- Account deletion: every slot cascades with its playlist.
-- Rollback: an older build reads and writes `member_playlist_tracks` alone, so
-- it shows an imported playlist without its repeats and unmatched rows, and
-- keeps them. Its reorder and add number only its own rows, so a slot can share
-- a position with one of them. Reads order a shared position by `is_slot`, the
-- first copy before the slot, so the list keeps one order and the next reorder
-- stores it without ties. To reverse, drop the view, the table and the columns
-- in a later migration. That deletes those rows.

SET search_path = public, pg_catalog;

-- A new check would read every row while the table is locked. NOT VALID covers
-- new rows at once; a later migration checks the old ones without that lock.
ALTER TABLE public.member_playlist_tracks
    ADD COLUMN IF NOT EXISTS release_mbid TEXT,
    ADD COLUMN IF NOT EXISTS medium_no SMALLINT,
    ADD COLUMN IF NOT EXISTS track_no SMALLINT,
    DROP CONSTRAINT IF EXISTS member_playlist_tracks_release_mbid_check,
    ADD CONSTRAINT member_playlist_tracks_release_mbid_check
        CHECK (release_mbid IS NULL OR char_length(release_mbid) = 36) NOT VALID,
    DROP CONSTRAINT IF EXISTS member_playlist_tracks_medium_no_check,
    ADD CONSTRAINT member_playlist_tracks_medium_no_check CHECK (medium_no >= 0) NOT VALID,
    DROP CONSTRAINT IF EXISTS member_playlist_tracks_track_no_check,
    ADD CONSTRAINT member_playlist_tracks_track_no_check CHECK (track_no >= 0) NOT VALID,
    DROP CONSTRAINT IF EXISTS member_playlist_tracks_place_whole,
    ADD CONSTRAINT member_playlist_tracks_place_whole
        CHECK ((medium_no IS NULL) = (track_no IS NULL) AND (medium_no IS NULL OR release_mbid IS NOT NULL))
        NOT VALID;

CREATE TABLE IF NOT EXISTS public.member_playlist_slots (
    id           TEXT PRIMARY KEY DEFAULT gen_random_uuid()::text CHECK (char_length(id) = 36),
    playlist_id  TEXT NOT NULL REFERENCES public.member_playlists (id) ON DELETE CASCADE,
    track_mbid   TEXT CHECK (track_mbid IS NULL OR char_length(track_mbid) = 36),
    release_mbid TEXT CHECK (release_mbid IS NULL OR char_length(release_mbid) = 36),
    title        TEXT CHECK (title IS NULL OR char_length(title) BETWEEN 1 AND 300),
    artist       TEXT CHECK (artist IS NULL OR char_length(artist) <= 300),
    album        TEXT CHECK (album IS NULL OR char_length(album) <= 300),
    position     INTEGER NOT NULL CHECK (position >= 0),
    added_at     BIGINT NOT NULL CHECK (added_at >= 0 AND added_at <= 253402300799),
    medium_no    SMALLINT CHECK (medium_no >= 0),
    track_no     SMALLINT CHECK (track_no >= 0),
    CHECK (track_mbid IS NOT NULL OR title IS NOT NULL),
    CONSTRAINT member_playlist_slots_place_whole
        CHECK ((medium_no IS NULL) = (track_no IS NULL) AND (medium_no IS NULL OR release_mbid IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS member_playlist_slots_order_idx
    ON public.member_playlist_slots (playlist_id, position);

CREATE OR REPLACE VIEW public.member_playlist_entries AS
    SELECT playlist_id, track_mbid AS id, track_mbid, release_mbid,
           NULL::text AS title, NULL::text AS artist, NULL::text AS album, position,
           medium_no, track_no, false AS is_slot
      FROM public.member_playlist_tracks
    UNION ALL
    SELECT playlist_id, id, track_mbid, release_mbid, title, artist, album, position,
           medium_no, track_no, true AS is_slot
      FROM public.member_playlist_slots;

-- Production's launch runtime role is granted table by table (see 0085). The
-- role exists only in production, so other databases are unchanged.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, UPDATE, DELETE ON public.member_playlist_slots TO nntune_launch_runtime;
    GRANT SELECT ON public.member_playlist_entries TO nntune_launch_runtime;
END
$grant$;
