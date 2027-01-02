-- Rollback builds delete the playlist directly. Keep its browser key even when
-- that build cannot acknowledge every track and the browser retries on upgrade.
-- Older builds ignore the receipts. Removing the trigger and table in a later
-- migration would allow retained browser copies to be imported again.
SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.member_playlist_deletions (
    user_id TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE,
    import_key TEXT NOT NULL CHECK (char_length(import_key) BETWEEN 1 AND 128),
    PRIMARY KEY (user_id, import_key)
);

CREATE OR REPLACE FUNCTION public.remember_playlist_deletion() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog AS $$
BEGIN
    -- A cascading account deletion has already removed the owner.
    INSERT INTO public.member_playlist_deletions (user_id, import_key)
    SELECT id, OLD.import_key FROM public.users WHERE id = OLD.user_id
    ON CONFLICT DO NOTHING;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.remember_playlist_deletion() FROM PUBLIC;

CREATE OR REPLACE TRIGGER remember_playlist_deletion
AFTER DELETE ON public.member_playlists
FOR EACH ROW WHEN (OLD.import_key IS NOT NULL AND OLD.import_key NOT LIKE ' daylist:%'
                   AND OLD.import_key !~ '^export:[0-9a-f]{64}$')
EXECUTE FUNCTION public.remember_playlist_deletion();

DO $grant$
BEGIN
    IF current_database() = 'nntunev2_production' THEN
        GRANT SELECT, INSERT ON public.member_playlist_deletions TO nntune_launch_runtime;
    END IF;
END
$grant$;
