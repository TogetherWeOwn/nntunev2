-- 0079: drop the narrow search prefix indexes 0078 replaced (mirror target).
--
-- Each has the same key as its covering 0078 index, which serves the same
-- scans. While both exist the planner prices a rare prefix as a row or two,
-- picks the narrower track index and then reads the heap for every real match.
-- The views are listed in the order the suggest query locks them.
-- Rollback is a forward migration recreating the three 0077 prefix indexes.
SET search_path = public, pg_catalog;

DROP INDEX IF EXISTS public.mb_search_artist_prefix_idx;
DROP INDEX IF EXISTS public.mb_search_album_prefix_idx;
DROP INDEX IF EXISTS public.mb_search_track_prefix_idx;
