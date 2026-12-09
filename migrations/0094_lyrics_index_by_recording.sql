-- NNTune v2 migration 0094: key the lyrics search index by recording.
--
-- 0090 keyed `track_lyrics_index` by the cache's track id, which is the member's
-- library entry for a private library, an id the mirror does not know, so
-- `GET /v1/search/lyrics` dropped every hit there. The API now writes the recording
-- MBID. The index is derived from the one-hour `track_lyrics` cache and refills as
-- lyrics are opened, so the old rows are cleared rather than translated.
-- `entry_id` is the cache's own track id, so a takedown that names it (an admin
-- copying the id the player used) reaches the row too.
-- Rollback: nothing to undo; the rows return as lyrics are opened.

SET search_path = public, pg_catalog;

ALTER TABLE public.track_lyrics_index ADD COLUMN IF NOT EXISTS entry_id UUID;
DELETE FROM public.track_lyrics_index;
