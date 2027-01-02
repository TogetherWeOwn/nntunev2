-- NNTune v2 migration 0116: one Connect handoff at a time per member.
--
-- "Play here" and a move to another device ask the API for a handoff instead of
-- sending a transfer straight to the mailbox. `member_handoffs` holds the
-- member's newest one: each request takes the row lock and the next `seq`, so
-- the latest request in server order replaces any earlier one. `waits` lists
-- the devices that may be sounding or about to start: devices reporting
-- playback, those an earlier handoff waited on that have not yet answered, and
-- the earlier destination once its start went out. The destination is told to
-- start only after each of them has reported paused on a sync later than the
-- first one that showed it this `seq` (`taken_seq` and `taken_at` on its own
-- row). A device that never answers holds the handoff until it expires; nothing
-- else counts as silence.
--
-- Account deletion: the table cascades with `users`.
-- Rollback: a build that does not read the table or the new columns ignores
-- them; drop them in a later forward migration.

SET search_path = public, pg_catalog;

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

ALTER TABLE public.member_devices
    ADD COLUMN IF NOT EXISTS taken_seq BIGINT NULL,
    ADD COLUMN IF NOT EXISTS taken_at TIMESTAMPTZ NULL;

DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, UPDATE ON public.member_handoffs TO nntune_launch_runtime;
END
$grant$;
