-- NNTune v2 migration 0124: a device that played alone when it was last heard of, and moves beside other players.
--
-- A device beside another page stops by itself before the API counts it out. One that played alone goes on for as long as
-- it has something to play. `solo` marks it, `member_away` keeps its name once its row is gone, and `holds` marks a
-- handoff that waits for it.
--
-- A plan can let several devices play at once. A handoff then stops only some of them, and `concerns` names the devices
-- that hear of it, `max_streams` the limit that it made room under. NULL is all of them, and one device.
--
-- Rollback: a build that does not know these ignores them; drop them in a later forward migration.

SET search_path = public, pg_catalog;

ALTER TABLE public.member_devices
    ADD COLUMN IF NOT EXISTS solo BOOLEAN NOT NULL DEFAULT FALSE;

ALTER TABLE public.member_handoffs
    ADD COLUMN IF NOT EXISTS holds BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS concerns TEXT[],
    ADD COLUMN IF NOT EXISTS max_streams INTEGER;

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

DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, UPDATE, DELETE ON public.member_away TO nntune_launch_runtime;
END
$grant$;
