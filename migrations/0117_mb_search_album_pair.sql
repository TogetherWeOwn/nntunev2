-- 0114: albums of one release by title and artist name (mirror target), for
-- the one search 0113 cannot answer in a bounded read: an exact title that more
-- than 20 release groups share, by an artist whose name more than 20 artists
-- share ("demo" by one of many artists named Phantom). Album search reads the
-- first 20 artists with a name and the first 20 groups with a title; when both
-- are crowded the album can be past both. This view holds only those albums,
-- keyed by the first 200 characters of title and artist name, lowercased, in
-- byte order like 0112 and 0113, so search reads them with one index range.
-- It is created WITH DATA, unlike 0077's views, because readers query it
-- whatever its state and it builds in seconds: it reads mb_release_group and
-- mb_artist, never another view, so a fresh mirror builds it empty.
-- mb_refresh_search() rebuilds it last, with the other views; an album added
-- since is still found by the 20 + 20 reads unless both names are crowded.
-- Rollback: deploy the API before this change, then a forward migration drops
-- the view and restores 0083's mb_refresh_search().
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
