-- NNTune v2 migration 0092: songs and artists a member has hidden.
--
-- One row per hidden item. `kind` is 'track' (a recording MBID) or 'artist'
-- (an artist MBID). The member's player skips hidden songs and every song by
-- a hidden artist; a row is private to its member. `title` and `artist` are
-- the labels the member saw when they hid it, kept so the manage list needs
-- no catalogue lookup.
--
-- Account deletion: rows cascade with `users`, like `member_settings`.
-- Rollback: a new build that does not read the table ignores it; drop it in a
-- later forward migration.

SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.member_hidden (
    user_id    TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE
               CHECK (char_length(user_id) BETWEEN 1 AND 128),
    kind       TEXT NOT NULL CHECK (kind IN ('track', 'artist')),
    mbid       UUID NOT NULL,
    title      TEXT NOT NULL CHECK (char_length(title) BETWEEN 1 AND 200),
    artist     TEXT NOT NULL CHECK (char_length(artist) <= 200),
    created_at BIGINT NOT NULL CHECK (created_at >= 0 AND created_at <= 253402300799),
    PRIMARY KEY (user_id, kind, mbid)
);

-- Production's launch runtime role is granted table by table (see 0085), so a
-- new table needs its grant here or every read and write answers 503 there.
-- The role exists only in production, so other databases are unchanged.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, UPDATE, DELETE ON public.member_hidden TO nntune_launch_runtime;
END
$grant$;
