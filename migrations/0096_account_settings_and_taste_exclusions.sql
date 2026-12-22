-- NNTune v2 migration 0096: account settings and taste exclusions.
--
-- member_settings gains the account-page choices: the tailored-recommendations
-- flag (off means no personal mixes and no listening history read for them),
-- streaming quality, mono audio, the optional profile fields (country,
-- birthday, gender) and two email preferences. Every column defaults, so a
-- member who never saved anything keeps today's behaviour.
--
-- taste_exclusions lists the tracks and playlists a member keeps out of their
-- taste profile. It never deletes history. It cascades with `users`, like
-- `account_taste`, and is granted to the production runtime role here because
-- that role is granted table by table and a new table without a grant answers
-- every read with a 503.
--
-- Rollback: a build that does not read these columns or the table ignores
-- them; drop them in a later forward migration.

SET search_path = public, pg_catalog;

ALTER TABLE public.member_settings
    ADD COLUMN IF NOT EXISTS tailored_recommendations BOOLEAN NOT NULL DEFAULT TRUE,
    ADD COLUMN IF NOT EXISTS streaming_quality TEXT NOT NULL DEFAULT 'auto'
        CHECK (streaming_quality IN ('auto', 'lossless', 'data_saver')),
    ADD COLUMN IF NOT EXISTS mono_audio BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS country TEXT NULL
        CHECK (country IS NULL OR country ~ '^[A-Z]{2}$'),
    ADD COLUMN IF NOT EXISTS birthday DATE NULL
        CHECK (birthday IS NULL OR birthday >= DATE '1900-01-01'),
    ADD COLUMN IF NOT EXISTS gender TEXT NULL
        CHECK (gender IS NULL OR gender IN
            ('woman', 'man', 'non_binary', 'something_else', 'prefer_not_to_say')),
    ADD COLUMN IF NOT EXISTS email_news BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS email_new_music BOOLEAN NOT NULL DEFAULT FALSE;

CREATE TABLE IF NOT EXISTS public.taste_exclusions (
    user_id    TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE
               CHECK (char_length(user_id) BETWEEN 1 AND 128),
    kind       TEXT NOT NULL CHECK (kind IN ('track', 'playlist')),
    target_id  TEXT NOT NULL CHECK (char_length(target_id) BETWEEN 1 AND 512),
    created_at BIGINT NOT NULL CHECK (created_at >= 0 AND created_at <= 253402300799),
    PRIMARY KEY (user_id, kind, target_id)
);

DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, DELETE ON public.taste_exclusions TO nntune_launch_runtime;
END
$grant$;
