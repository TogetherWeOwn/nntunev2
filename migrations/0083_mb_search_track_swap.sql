-- 0083: swap the 0081 track search view in under the name readers use (mirror target).
-- (0081's header calls this 0082; that number went to an app migration.)
--
-- Apply only after mb_search_track_next is populated: the guard refuses while
-- the live view is populated and the replacement is not (both are empty in a
-- fresh database). The renamed view keeps its data, indexes and grants;
-- mb_refresh_search() goes back to three views. DROP briefly blocks readers.
-- Rollback is a forward migration recreating the 0077 view and its indexes.
SET search_path = public, pg_catalog;

DO $$
BEGIN
    IF (SELECT bool_or(m.matviewname = 'mb_search_track' AND m.ispopulated)
               AND NOT bool_or(m.matviewname = 'mb_search_track_next' AND m.ispopulated)
        FROM pg_catalog.pg_matviews m WHERE m.schemaname = 'public') THEN
        RAISE EXCEPTION 'mb_search_track_next is not populated yet';
    END IF;
END
$$;

DROP MATERIALIZED VIEW public.mb_search_track;
ALTER MATERIALIZED VIEW public.mb_search_track_next RENAME TO mb_search_track;
ALTER INDEX public.mb_search_track_next_mbid_idx RENAME TO mb_search_track_mbid_idx;
ALTER INDEX public.mb_search_track_next_text_trgm_idx RENAME TO mb_search_track_text_trgm_idx;
ALTER INDEX public.mb_search_track_next_suggest_idx RENAME TO mb_search_track_suggest_idx;

CREATE OR REPLACE FUNCTION public.mb_refresh_search() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    v text;
BEGIN
    FOREACH v IN ARRAY ARRAY['mb_search_artist', 'mb_search_album', 'mb_search_track'] LOOP
        IF (SELECT m.ispopulated FROM pg_catalog.pg_matviews m WHERE m.schemaname = 'public' AND m.matviewname = v) THEN
            EXECUTE format('REFRESH MATERIALIZED VIEW CONCURRENTLY public.%I', v);
        ELSE
            EXECUTE format('REFRESH MATERIALIZED VIEW public.%I', v);
        END IF;
        EXECUTE format('ANALYZE public.%I', v);
    END LOOP;
END
$$;
