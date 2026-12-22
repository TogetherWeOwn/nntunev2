-- NNTune v2 migration 0104: per-recording explicit flag.
--
-- One row per recording looked up by ISRC. `explicit` NULL means we looked and
-- got no answer, so a missing row and a NULL are both "unknown" to readers;
-- `checked_at` (unix seconds) decides when a lookup with no answer is repeated;
-- an answer is kept.
--
-- Rollback: a new build that does not read the table ignores it; drop it in a
-- later forward migration.

SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.recording_explicit (
    recording_mbid UUID PRIMARY KEY,
    explicit       BOOLEAN,
    checked_at     BIGINT NOT NULL CHECK (checked_at >= 0 AND checked_at <= 253402300799)
);

-- Production's launch runtime role is granted table by table (see 0085); the
-- role exists only in production, so other databases are unchanged.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, UPDATE ON public.recording_explicit TO nntune_launch_runtime;
END
$grant$;
