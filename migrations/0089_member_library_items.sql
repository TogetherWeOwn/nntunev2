-- NNTune v2 migration 0089: the member's saved albums, followed artists and
-- saved playlists, with pin to top.
--
-- One row per (member, kind, item). `kind` is album, artist or playlist; a
-- playlist carries its track ids, the others never do. `saved_at` and
-- `pinned_at` are milliseconds since the epoch. The 500-item cap per member is
-- enforced by the writer under the account row lock, not here.
--
-- Account deletion: rows cascade with `users`, like `member_settings`.
-- Rollback: a new build that does not read the table ignores it; drop it in a
-- later forward migration.

SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.member_library_items (
    user_id   TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE
              CHECK (char_length(user_id) BETWEEN 1 AND 128),
    kind      TEXT NOT NULL CHECK (kind IN ('album', 'artist', 'playlist')),
    item_id   TEXT NOT NULL CHECK (char_length(item_id) = 36),
    title     TEXT NOT NULL CHECK (char_length(title) BETWEEN 1 AND 300),
    subtitle  TEXT NOT NULL CHECK (char_length(subtitle) <= 300),
    art_path  TEXT CHECK (art_path IS NULL
                          OR (char_length(art_path) <= 512 AND art_path LIKE '/%' AND art_path NOT LIKE '//%')),
    track_ids TEXT[] CHECK (track_ids IS NULL OR cardinality(track_ids) <= 2000),
    saved_at  BIGINT NOT NULL CHECK (saved_at >= 0 AND saved_at <= 253402300799000),
    pinned_at BIGINT CHECK (pinned_at IS NULL OR (pinned_at >= 0 AND pinned_at <= 253402300799000)),
    PRIMARY KEY (user_id, kind, item_id),
    CHECK ((kind = 'playlist') = (track_ids IS NOT NULL))
);

-- Production's launch runtime role is granted table by table (see 0085), so the
-- grant ships with the table. The role exists only in production.
DO $grant$
BEGIN
    IF current_database() <> 'nntunev2_production' THEN
        RETURN;
    END IF;
    GRANT SELECT, INSERT, UPDATE, DELETE ON public.member_library_items TO nntune_launch_runtime;
END
$grant$;
