SET search_path = public, pg_catalog;

-- Extra playback lease slots for plans whose `max_concurrent_streams` is
-- above one. Slot 0 stays the existing `playback_leases` row, so every
-- current lease statement and the private playback paths are unchanged.
-- Slots 1 and up live here, one row per (user, slot), reused across plays
-- so each slot's epoch only grows. Rows go with the user (ON DELETE
-- CASCADE), like `playback_leases`.
CREATE TABLE IF NOT EXISTS public.playback_lease_slots (
    user_id    TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE
               CHECK (char_length(user_id) BETWEEN 1 AND 128),
    slot       INTEGER NOT NULL CHECK (slot BETWEEN 1 AND 63),
    session_id TEXT NOT NULL CHECK (char_length(session_id) BETWEEN 1 AND 128),
    track_id   TEXT NOT NULL CHECK (char_length(track_id) BETWEEN 1 AND 512),
    play_id    TEXT NOT NULL CHECK (char_length(play_id) BETWEEN 1 AND 512),
    epoch      BIGINT NOT NULL CHECK (epoch >= 1),
    expires_at BIGINT NOT NULL CHECK (expires_at BETWEEN 0 AND 253402300799),
    updated_at BIGINT NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799),
    continuation_deadline BIGINT NOT NULL
               CHECK (continuation_deadline BETWEEN 0 AND 253402300799),
    PRIMARY KEY (user_id, slot)
);
