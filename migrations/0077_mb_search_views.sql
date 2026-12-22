-- 0077: popularity-ranked search views over the MusicBrainz mirror (mirror target).
--
-- Search ranks by name similarity plus how many releases an entity has, which
-- the CC0 core tables already carry (a placeholder artist "Taylor" has 6, Taylor
-- Swift 2,516). Each view keeps only the entities worth ranking, so a trigram
-- scan covers ~1M rows instead of 40M recordings: artists with >= 3 releases,
-- release groups with >= 2, and one row per recording on a group with >= 5.
--
-- The views are created WITH NO DATA: the tracked runner's 90 s statement limit
-- is shorter than the track build. mb_refresh_search() fills them (plain
-- REFRESH while unpopulated, CONCURRENTLY after) and is the only thing the
-- mirror's runtime role may call, as it owns no mb_* object. The importer's
-- refresh and replay jobs call it after they apply changes. Readers must not
-- query a view before its first refresh. Rollback is a forward migration
-- dropping the function and the three views.
SET search_path = public, pg_catalog;

CREATE MATERIALIZED VIEW IF NOT EXISTS public.mb_search_artist AS
SELECT a.mbid, a.name, c.releases
FROM public.mb_artist a
JOIN (SELECT artist_mbid, count(*)::integer AS releases FROM public.mb_release
      WHERE artist_mbid IS NOT NULL GROUP BY artist_mbid HAVING count(*) >= 3) c
  ON c.artist_mbid = a.mbid
WITH NO DATA;

CREATE MATERIALIZED VIEW IF NOT EXISTS public.mb_search_album AS
SELECT g.mbid, g.name, g."type" AS type, g.artist_mbid, a.name AS artist_name, c.year, c.releases,
       g.name || ' ' || coalesce(a.name, '') AS search_text
FROM (SELECT release_group_mbid, count(*)::integer AS releases, min(year) AS year
      FROM public.mb_release WHERE release_group_mbid IS NOT NULL
      GROUP BY release_group_mbid HAVING count(*) >= 2) c
JOIN public.mb_release_group g ON g.mbid = c.release_group_mbid
LEFT JOIN public.mb_artist a ON a.mbid = g.artist_mbid
WITH NO DATA;

CREATE MATERIALIZED VIEW IF NOT EXISTS public.mb_search_track AS
SELECT rec.mbid, rec.title, rel.artist_mbid, a.name AS artist_name, rel.release_group_mbid,
       rec.release_mbid, rec.duration_ms, c.releases AS pop,
       rec.title || ' ' || coalesce(a.name, '') AS search_text
FROM (SELECT release_group_mbid, count(*)::integer AS releases FROM public.mb_release
      WHERE release_group_mbid IS NOT NULL
      GROUP BY release_group_mbid HAVING count(*) >= 5) c
JOIN public.mb_release rel ON rel.release_group_mbid = c.release_group_mbid
JOIN public.mb_recording rec ON rec.release_mbid = rel.mbid
LEFT JOIN public.mb_artist a ON a.mbid = rel.artist_mbid
WITH NO DATA;

-- A unique index is what REFRESH ... CONCURRENTLY needs; the trigram index
-- finds candidates and the text_pattern_ops index serves prefix lookups.
CREATE UNIQUE INDEX IF NOT EXISTS mb_search_artist_mbid_idx ON public.mb_search_artist (mbid);
CREATE INDEX IF NOT EXISTS mb_search_artist_name_trgm_idx
    ON public.mb_search_artist USING gin (name public.gin_trgm_ops);
CREATE INDEX IF NOT EXISTS mb_search_artist_prefix_idx
    ON public.mb_search_artist (lower(name) text_pattern_ops);

CREATE UNIQUE INDEX IF NOT EXISTS mb_search_album_mbid_idx ON public.mb_search_album (mbid);
CREATE INDEX IF NOT EXISTS mb_search_album_text_trgm_idx
    ON public.mb_search_album USING gin (search_text public.gin_trgm_ops);
CREATE INDEX IF NOT EXISTS mb_search_album_prefix_idx
    ON public.mb_search_album (lower(name) text_pattern_ops);

CREATE UNIQUE INDEX IF NOT EXISTS mb_search_track_mbid_idx ON public.mb_search_track (mbid);
CREATE INDEX IF NOT EXISTS mb_search_track_text_trgm_idx
    ON public.mb_search_track USING gin (search_text public.gin_trgm_ops);
CREATE INDEX IF NOT EXISTS mb_search_track_prefix_idx
    ON public.mb_search_track (lower(title) text_pattern_ops);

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

REVOKE ALL ON FUNCTION public.mb_refresh_search() FROM PUBLIC;
