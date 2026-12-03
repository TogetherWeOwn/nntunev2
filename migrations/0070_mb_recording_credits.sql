-- 0070_mb_recording_credits: CC0 recording credits (every position of a
-- recording's own credit), merged-away MBID redirects and an ISRC lookup
-- index for the popular feed. Only a credit's recording is a foreign key,
-- so replay deletes of merged-away artists or targets keep these rows.
-- Importer-owned, no grants (as 0030). See containers/mb-import/README.md.
SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.mb_recording_artist (
    recording_mbid UUID NOT NULL REFERENCES public.mb_recording (mbid) ON DELETE CASCADE,
    position       SMALLINT NOT NULL CHECK (position >= 0),
    artist_mbid    UUID NOT NULL,
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    line_no        BIGINT,
    PRIMARY KEY (recording_mbid, position)
);

CREATE TABLE IF NOT EXISTS public.mb_recording_redirect (
    old_mbid       UUID PRIMARY KEY,
    recording_mbid UUID NOT NULL,
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    line_no        BIGINT
);

CREATE TABLE IF NOT EXISTS public.mb_artist_redirect (
    old_mbid    UUID PRIMARY KEY,
    artist_mbid UUID NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    line_no     BIGINT
);

CREATE INDEX IF NOT EXISTS mb_artist_redirect_artist_idx
    ON public.mb_artist_redirect (artist_mbid);

CREATE INDEX IF NOT EXISTS mb_recording_isrc_isrc_idx
    ON public.mb_recording_isrc (isrc);

ALTER TABLE public.mb_import_cursor DROP CONSTRAINT IF EXISTS mb_import_cursor_table_name_check;
ALTER TABLE public.mb_import_cursor ADD CONSTRAINT mb_import_cursor_table_name_check
    CHECK (table_name IN ('artist', 'release', 'recording', 'track', 'release_group', 'url',
        'artist_url', 'recording_url', 'recording_music_video', 'recording_isrc',
        'recording_artist', 'recording_redirect', 'artist_redirect'));
ALTER TABLE public.mb_import_dlq DROP CONSTRAINT IF EXISTS mb_import_dlq_table_name_check;
ALTER TABLE public.mb_import_dlq ADD CONSTRAINT mb_import_dlq_table_name_check
    CHECK (table_name IN ('artist', 'release', 'recording', 'track', 'release_group', 'url',
        'artist_url', 'recording_url', 'recording_music_video', 'recording_isrc',
        'recording_artist', 'recording_redirect', 'artist_redirect'));
