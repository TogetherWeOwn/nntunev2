-- NNTune v2 migration 0107: one playlist for a create or duplicate sent twice.
--
-- `request_key` is the SHA-256 of a create or duplicate request and the key its
-- client chose for it. The API stores it with the playlist that request made,
-- so the same request sent again finds that playlist. Existing playlists and
-- requests without a key keep NULL, which never matches.
--
-- Account deletion: the key is on the playlist row and cascades with it.
-- Rollback: a build that does not read the column ignores it. Drop the column
-- in a later forward migration; its index goes with it and no playlist is lost.

SET search_path = public, pg_catalog;

ALTER TABLE public.member_playlists
    ADD COLUMN IF NOT EXISTS request_key BYTEA
    CHECK (request_key IS NULL OR octet_length(request_key) = 32);
CREATE UNIQUE INDEX IF NOT EXISTS member_playlists_request_idx
    ON public.member_playlists (user_id, request_key) WHERE request_key IS NOT NULL;
