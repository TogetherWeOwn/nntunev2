-- Rollback asset for the album pair view (0114), mirror target. It is not a migration and no mirror step sees it here:
-- stage_rollback.py copies it to the next free migration number only once production serves an API that no longer
-- reads the view, because that API's album search fails without it. It drops the view and restores 0083's
-- mb_refresh_search(). restore_mb_search_album_pair.sql builds the view again.
SET search_path = public, pg_catalog;

DROP MATERIALIZED VIEW IF EXISTS public.mb_search_album_pair;

-- 0083's function, verbatim.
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
