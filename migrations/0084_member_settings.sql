-- NNTune v2 migration 0084: per-member settings.
--
-- One row per member who has saved a choice; no row means every default. The
-- first setting is `show_unavailable` ("Show songs we don't have yet"): true
-- shows the whole MusicBrainz catalogue with Request buttons, false lists only
-- what the member can play. New columns for later settings default here, so a
-- member who never saved anything keeps today's behaviour.
--
-- Account deletion: the row cascades with `users`, like `account_taste`.
-- Rollback: a new build that does not read the table ignores it; drop it in a
-- later forward migration.

SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.member_settings (
    user_id          TEXT PRIMARY KEY REFERENCES public.users (id) ON DELETE CASCADE
                     CHECK (char_length(user_id) BETWEEN 1 AND 128),
    show_unavailable BOOLEAN NOT NULL DEFAULT TRUE,
    updated_at       BIGINT NOT NULL CHECK (updated_at >= 0 AND updated_at <= 253402300799)
);
