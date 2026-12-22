-- NNTune v2 migration 0095: member playlists and folders.
--
-- A member's playlists live on their account. Tracks are recording MBIDs, so
-- nothing here joins the catalogue mirror. `cover` holds the one 512x512 JPEG
-- the member uploaded (at most 100 KiB, checked by the API). `import_key` is
-- the id a device-local playlist had before its one-time import, so a retried
-- import returns the playlist it already made.
--
-- Account deletion: every row cascades with `users`. Deleting a folder keeps
-- its playlists and moves them to the top level.
-- Rollback: a build that does not read these tables ignores them; drop them in
-- a later forward migration. The legacy `playlists` table is untouched.

SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.member_playlist_folders (
    id         TEXT PRIMARY KEY CHECK (char_length(id) BETWEEN 16 AND 64),
    user_id    TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE
               CHECK (char_length(user_id) BETWEEN 1 AND 128),
    name       TEXT NOT NULL CHECK (char_length(name) BETWEEN 1 AND 100),
    created_at BIGINT NOT NULL CHECK (created_at >= 0 AND created_at <= 253402300799)
);
CREATE INDEX IF NOT EXISTS member_playlist_folders_user_idx
    ON public.member_playlist_folders (user_id, created_at, id);

CREATE TABLE IF NOT EXISTS public.member_playlists (
    id            TEXT PRIMARY KEY CHECK (char_length(id) BETWEEN 16 AND 64),
    user_id       TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE
                  CHECK (char_length(user_id) BETWEEN 1 AND 128),
    folder_id     TEXT REFERENCES public.member_playlist_folders (id) ON DELETE SET NULL,
    name          TEXT NOT NULL CHECK (char_length(name) BETWEEN 1 AND 100),
    description   TEXT NOT NULL DEFAULT '' CHECK (char_length(description) <= 300),
    is_public     BOOLEAN NOT NULL DEFAULT FALSE,
    cover         BYTEA CHECK (cover IS NULL OR octet_length(cover) <= 102400),
    cover_version INTEGER NOT NULL DEFAULT 0,
    import_key    TEXT CHECK (import_key IS NULL OR char_length(import_key) BETWEEN 1 AND 128),
    created_at    BIGINT NOT NULL CHECK (created_at >= 0 AND created_at <= 253402300799),
    updated_at    BIGINT NOT NULL CHECK (updated_at >= 0 AND updated_at <= 253402300799),
    UNIQUE (user_id, import_key)
);
CREATE INDEX IF NOT EXISTS member_playlists_user_idx
    ON public.member_playlists (user_id, created_at DESC, id);
CREATE INDEX IF NOT EXISTS member_playlists_folder_idx
    ON public.member_playlists (folder_id) WHERE folder_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS public.member_playlist_tracks (
    playlist_id TEXT NOT NULL REFERENCES public.member_playlists (id) ON DELETE CASCADE,
    track_mbid  TEXT NOT NULL CHECK (char_length(track_mbid) = 36),
    position    INTEGER NOT NULL CHECK (position >= 0),
    added_at    BIGINT NOT NULL CHECK (added_at >= 0 AND added_at <= 253402300799),
    PRIMARY KEY (playlist_id, track_mbid)
);
CREATE INDEX IF NOT EXISTS member_playlist_tracks_order_idx
    ON public.member_playlist_tracks (playlist_id, position);

-- Production's launch runtime role is granted table by table (see 0085). The
-- role exists only in production, so other databases are unchanged.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, UPDATE, DELETE ON public.member_playlist_folders,
        public.member_playlists, public.member_playlist_tracks TO nntune_launch_runtime;
END
$grant$;
