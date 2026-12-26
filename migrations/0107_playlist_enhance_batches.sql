-- Enhance retries consume one key per playlist. Keep receipts after Undo so a
-- delayed retry cannot resurrect the batch. Playlist/account deletion cascades.
-- Rollback: old builds ignore these additions; remove with a forward migration.
SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.member_playlist_batches (
    playlist_id TEXT NOT NULL REFERENCES public.member_playlists (id) ON DELETE CASCADE,
    request_key TEXT NOT NULL CHECK (char_length(request_key) = 36),
    added_mbids TEXT[] NOT NULL,
    PRIMARY KEY (playlist_id, request_key)
);
ALTER TABLE public.member_playlist_tracks ADD COLUMN IF NOT EXISTS enhance_key TEXT;

DO $grant$
BEGIN
    IF current_database() = 'nntunev2_production' THEN
        GRANT SELECT, INSERT ON public.member_playlist_batches TO nntune_launch_runtime;
    END IF;
END
$grant$;
