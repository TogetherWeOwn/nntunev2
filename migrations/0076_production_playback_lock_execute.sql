SET search_path = public, pg_catalog;

-- Production playback resolves a play through lock_storage_digest_winner,
-- whose EXECUTE 0052 revoked from PUBLIC. The launch runtime role never got
-- it, so every Stream resolve answered 503 and every play 404. The role
-- exists only in production, so other databases are unchanged.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT EXECUTE ON FUNCTION public.lock_storage_digest_winner(UUID, UUID, BYTEA, BIGINT, UUID, UUID, UUID)
        TO nntune_launch_runtime;
END
$grant$;
