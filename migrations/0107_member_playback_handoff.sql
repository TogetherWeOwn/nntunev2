-- NNTune v2 migration 0106: play on as many devices as a plan allows, and move playback between them.
--
-- `member_devices` gains what a device says with each sync. `queue` is its queue from the current entry on, bounded by the
-- longest playlist a member can keep, and `queue_rev` its own name for that exact list, so it sends the list again only when
-- the stored copy differs. `taken_seq` and `taken_at` say when it first heard of a handoff. `visit` counts how often its page
-- had signed off, because a sign-off can arrive long after the browser brought that page back. `solo` marks a device that
-- played alone when it was last heard of. It goes on for as long as it has something to play.
--
-- `member_handoffs` is the member's newest request to start somewhere. Each takes the row lock and the next `seq`, so the
-- latest in server order wins. `waits` lists the devices that must report silence first and `concerns` those that hear of
-- it, NULL for all of them. `max_streams` is the limit it made room under, `holds` marks one that waits for a `solo`
-- device, and `member_away` keeps that device's name once its row is gone.
--
-- `plans.max_concurrent_streams` stays the one place for a plan's limit. The owner edits that column, and no other, from
-- the admin pages, so production's runtime role may update only it.
--
-- Every statement can run again and accepts columns that are there already. Account deletion cascades from `users`.
-- Rollback: a build that does not know these ignores them, and the wider check only admits more. Drop them in a later
-- forward migration.

SET search_path = public, pg_catalog;

ALTER TABLE public.member_devices
    ADD COLUMN IF NOT EXISTS queue TEXT[] NULL
        CHECK (queue IS NULL OR cardinality(queue) <= 2000),
    ADD COLUMN IF NOT EXISTS queue_rev TEXT NULL
        CHECK (queue_rev IS NULL OR octet_length(queue_rev) BETWEEN 1 AND 64),
    ADD COLUMN IF NOT EXISTS taken_seq BIGINT NULL,
    ADD COLUMN IF NOT EXISTS taken_at TIMESTAMPTZ NULL,
    ADD COLUMN IF NOT EXISTS visit BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS solo BOOLEAN NOT NULL DEFAULT FALSE;

-- A transfer carries the queue, so its cap rises to the API's cap for a member's list.
ALTER TABLE public.device_commands
    DROP CONSTRAINT IF EXISTS device_commands_args_check,
    ADD CONSTRAINT device_commands_args_check
        CHECK (jsonb_typeof(args) = 'object' AND octet_length(args::text) <= 327680);

CREATE TABLE IF NOT EXISTS public.member_handoffs (
    user_id     TEXT PRIMARY KEY REFERENCES public.users (id) ON DELETE CASCADE
                CHECK (char_length(user_id) BETWEEN 1 AND 128),
    seq         BIGINT NOT NULL CHECK (seq > 0),
    destination TEXT NOT NULL CHECK (octet_length(destination) BETWEEN 1 AND 128),
    source      TEXT NOT NULL CHECK (octet_length(source) BETWEEN 1 AND 128),
    waits       TEXT[] NOT NULL CHECK (cardinality(waits) <= 64),
    delivered   BOOLEAN NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL
);

ALTER TABLE public.member_handoffs
    ADD COLUMN IF NOT EXISTS holds BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS concerns TEXT[] NULL,
    ADD COLUMN IF NOT EXISTS max_streams INTEGER NULL;

CREATE TABLE IF NOT EXISTS public.member_away (
    user_id     TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE
                CHECK (char_length(user_id) BETWEEN 1 AND 128),
    device_id   TEXT NOT NULL CHECK (octet_length(device_id) BETWEEN 1 AND 128),
    label       TEXT NOT NULL CHECK (char_length(label) BETWEEN 1 AND 40),
    kind        TEXT NOT NULL CHECK (kind IN ('desktop', 'phone', 'tablet')),
    visit       BIGINT NOT NULL,
    seen_at     TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (user_id, device_id)
);

-- Production's launch runtime role is granted table by table (see 0085).
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, UPDATE ON public.member_handoffs TO nntune_launch_runtime;
    GRANT SELECT, INSERT, UPDATE, DELETE ON public.member_away TO nntune_launch_runtime;
    GRANT UPDATE (max_concurrent_streams) ON public.plans TO nntune_launch_runtime;
END
$grant$;
