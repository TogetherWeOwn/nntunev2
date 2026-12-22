-- NNTune v2 migration 0103: per-play listening signals for the log-only
-- ripping detector.
--
-- One row per play on the browser media relay, written only while the
-- `ripping_detector` admin setting is on (default off). It records what the
-- relay sees (when, how many range requests, how many started past the
-- start of the file or after a long gap, and the network number), never an
-- address. Nothing reads it to act on an account; the admin suspects list
-- reads it beside `stream_play_ledger`. Rows are deleted 30 days after the
-- play began, up to 100 at a time, by the relay's own queries, so no timer
-- is needed. Rows go with the member and are left out of the account export
-- (a bare timing count that no member-facing feature reads).
--
-- Rollback: a build that does not read this table ignores it; drop it in a
-- later forward migration.

SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.play_signals (
    play_id     TEXT PRIMARY KEY CHECK (char_length(play_id) BETWEEN 1 AND 512),
    user_id     TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE
                CHECK (char_length(user_id) BETWEEN 1 AND 128),
    track_id    TEXT NOT NULL CHECK (char_length(track_id) BETWEEN 1 AND 512),
    first_at_ms BIGINT NOT NULL CHECK (first_at_ms >= 0),
    last_at_ms  BIGINT NOT NULL CHECK (last_at_ms >= first_at_ms),
    requests    INTEGER NOT NULL DEFAULT 1 CHECK (requests >= 1),
    seeks       INTEGER NOT NULL DEFAULT 0 CHECK (seeks >= 0),
    pauses      INTEGER NOT NULL DEFAULT 0 CHECK (pauses >= 0),
    asn         INTEGER CHECK (asn IS NULL OR asn >= 0)
);

CREATE INDEX IF NOT EXISTS play_signals_first_at_idx
    ON public.play_signals (first_at_ms);

-- Production's launch runtime role is granted table by table (see 0085). The
-- role exists only in production, so other databases are unchanged.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, UPDATE, DELETE ON public.play_signals TO nntune_launch_runtime;
END
$grant$;
