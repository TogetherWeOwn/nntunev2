-- A retry finds its playlist by member and SHA-256 digest of the keyed request.
-- Keep these receipts separate so no index build blocks writes to member_playlists.
-- Playlist deletion (including account deletion) removes its receipts.
-- Rollback: older builds ignore this table. Drop it in a later forward migration.
SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.member_playlist_requests (
    user_id TEXT NOT NULL,
    request_key BYTEA NOT NULL CHECK (octet_length(request_key) = 32),
    playlist_id TEXT NOT NULL REFERENCES public.member_playlists (id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, request_key)
);
CREATE INDEX IF NOT EXISTS member_playlist_requests_playlist_idx
    ON public.member_playlist_requests (playlist_id);

DO $grant$
BEGIN
    IF current_database() = 'nntunev2_production' THEN
        GRANT SELECT, INSERT ON public.member_playlist_requests TO nntune_launch_runtime;
    END IF;
END
$grant$;
