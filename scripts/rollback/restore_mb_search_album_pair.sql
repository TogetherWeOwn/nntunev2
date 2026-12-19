-- Rollback asset: builds the album pair view again after drop_mb_search_album_pair.sql, mirror target. Its statements
-- are 0114's, which converge: the view, its indexes and the function are created only where missing or replaced.
-- stage_rollback.py copies it to the next free migration number in a PR whose API does not read the view yet; the API
-- that reads it ships after this is applied to the mirror.
SET search_path = public, pg_catalog;

CREATE MATERIALIZED VIEW IF NOT EXISTS public.mb_search_album_pair AS
SELECT lower(left(g.name, 200)) COLLATE "C" AS title, lower(left(a.name, 200)) COLLATE "C" AS artist, g.mbid
FROM public.mb_release_group g
JOIN public.mb_artist a ON a.mbid = g.artist_mbid
WHERE lower(left(g.name, 200)) COLLATE "C" IN (SELECT lower(left(name, 200)) COLLATE "C" FROM public.mb_release_group
                                               GROUP BY 1 HAVING count(*) > 20)
  AND lower(left(a.name, 200)) COLLATE "C" IN (SELECT lower(left(name, 200)) COLLATE "C" FROM public.mb_artist
                                               GROUP BY 1 HAVING count(*) > 20)
  AND (SELECT count(*) FROM public.mb_release r WHERE r.release_group_mbid = g.mbid) < 2
WITH DATA;

CREATE UNIQUE INDEX IF NOT EXISTS mb_search_album_pair_mbid_idx ON public.mb_search_album_pair (mbid);
CREATE INDEX IF NOT EXISTS mb_search_album_pair_key_idx ON public.mb_search_album_pair (title, artist);

DO $$
DECLARE
    role text;
BEGIN
    FOR role IN
        SELECT DISTINCT x.grantee::regrole::text
        FROM pg_catalog.pg_class c, pg_catalog.aclexplode(c.relacl) x
        WHERE c.oid = 'public.mb_search_album'::regclass AND x.privilege_type = 'SELECT'
          AND x.grantee NOT IN (0, c.relowner)
    LOOP
        EXECUTE format('GRANT SELECT ON public.mb_search_album_pair TO %s', role);
    END LOOP;
END
$$;

-- CREATE OR REPLACE keeps the EXECUTE grants 0077 gave the replay roles.
CREATE OR REPLACE FUNCTION public.mb_refresh_search() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    v text;
BEGIN
    FOREACH v IN ARRAY ARRAY['mb_search_artist', 'mb_search_album', 'mb_search_track', 'mb_search_album_pair'] LOOP
        IF (SELECT m.ispopulated FROM pg_catalog.pg_matviews m WHERE m.schemaname = 'public' AND m.matviewname = v) THEN
            EXECUTE format('REFRESH MATERIALIZED VIEW CONCURRENTLY public.%I', v);
        ELSE
            EXECUTE format('REFRESH MATERIALIZED VIEW public.%I', v);
        END IF;
        EXECUTE format('ANALYZE public.%I', v);
    END LOOP;
END
$$;
