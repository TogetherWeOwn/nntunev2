-- NNTune v2 migration 0093: connected devices ("Connect to a device").
--
-- `member_devices` is one row per member and client playback session id (the
-- same id the player sends as `session_id` to POST /v1/plays). A device is live
-- while `seen_at` is under 45 s old, the playback lease TTL. The API keeps at
-- most 8 live rows per member and purges dead ones on each sync. The state
-- columns are the device's last report; `state_at` is NULL until it first
-- reports one.
--
-- `device_commands` is a short mailbox: one row per remote-control command for
-- one target device. The target's next sync deletes its rows and returns them,
-- so delivery is at-most-once; rows older than 30 s are ignored and purged on
-- write. The identity column needs no sequence grant for the runtime role.
--
-- Account deletion: both tables cascade with `users`.
-- Rollback: a build that does not read these tables ignores them; drop them in
-- a later forward migration.

SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.member_devices (
    user_id     TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE
                CHECK (char_length(user_id) BETWEEN 1 AND 128),
    device_id   TEXT NOT NULL CHECK (octet_length(device_id) BETWEEN 1 AND 128),
    label       TEXT NOT NULL CHECK (char_length(label) BETWEEN 1 AND 40),
    kind        TEXT NOT NULL CHECK (kind IN ('desktop', 'phone', 'tablet')),
    track_id    TEXT NULL CHECK (octet_length(track_id) BETWEEN 1 AND 512),
    position_ms INTEGER NULL CHECK (position_ms >= 0),
    paused      BOOLEAN NOT NULL DEFAULT TRUE,
    volume      SMALLINT NOT NULL DEFAULT 100 CHECK (volume BETWEEN 0 AND 100),
    state_at    TIMESTAMPTZ NULL,
    seen_at     TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (user_id, device_id)
);

CREATE TABLE IF NOT EXISTS public.device_commands (
    id               BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id          TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE
                     CHECK (char_length(user_id) BETWEEN 1 AND 128),
    target_device_id TEXT NOT NULL CHECK (octet_length(target_device_id) BETWEEN 1 AND 128),
    kind             TEXT NOT NULL
                     CHECK (kind IN ('play', 'pause', 'volume', 'next', 'previous', 'transfer')),
    args             JSONB NOT NULL
                     CHECK (jsonb_typeof(args) = 'object' AND octet_length(args::text) <= 65536),
    created_at       TIMESTAMPTZ NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_device_commands_target
    ON public.device_commands (user_id, target_device_id);

-- Production's launch runtime role is granted table by table (see 0085).
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, UPDATE, DELETE ON public.member_devices TO nntune_launch_runtime;
    GRANT SELECT, INSERT, DELETE ON public.device_commands TO nntune_launch_runtime;
END
$grant$;
