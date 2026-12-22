-- NNTune v2 migration 0101: per-member approval for API-key playback.
--
-- A row means an admin approved this member's `stream:read` API keys to start
-- plays; deleting the row revokes it. The rows only matter while the
-- `api_playback_approval_required` setting is on (off by default), and a
-- service account never needs one. Rows go with the approved member; deleting
-- the approving admin keeps them (the audit log holds who approved).
--
-- Rollback: a build that does not read this table ignores it; drop it in a
-- later forward migration.

SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.api_playback_approvals (
    user_id     TEXT PRIMARY KEY REFERENCES public.users (id) ON DELETE CASCADE
                CHECK (char_length(user_id) BETWEEN 1 AND 128),
    approved_by TEXT REFERENCES public.users (id) ON DELETE SET NULL,
    approved_at BIGINT NOT NULL CHECK (approved_at >= 0 AND approved_at <= 253402300799)
);

-- Production's launch runtime role is granted table by table (see 0085). The
-- role exists only in production, so other databases are unchanged.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, DELETE ON public.api_playback_approvals TO nntune_launch_runtime;
END
$grant$;
