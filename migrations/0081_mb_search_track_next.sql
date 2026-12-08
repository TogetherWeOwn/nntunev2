-- 0081: track search covers every recording on a popular release (mirror target).
--
-- 0077 ranks a recording only through its canonical mb_recording.release_mbid,
-- so a hit whose canonical release is a small compilation is missing from
-- search: "Pumped Up Kicks" (canonically on "Summer Burn 2010") is on Torches
-- and 20 more releases, yet only a rarer edition was found. The replacement
-- view takes each recording from its most popular group with >= 5 releases,
-- an artist's own release before a Various Artists one.
--
-- Like 0077 it is created WITH NO DATA and filled by mb_refresh_search();
-- readers keep mb_search_track until 0082 swaps this view in under that name.
-- It copies mb_search_track's SELECT grants, as no default privileges cover
-- new relations. Rollback is a forward migration dropping the view and
-- restoring the 0077 function.
SET search_path = public, pg_catalog;

CREATE MATERIALIZED VIEW IF NOT EXISTS public.mb_search_track_next AS
SELECT DISTINCT ON (rec.mbid)
       rec.mbid, rec.title, rel.artist_mbid, a.name AS artist_name, rel.release_group_mbid,
       rel.mbid AS release_mbid, rec.duration_ms, c.releases AS pop,
       rec.title || ' ' || coalesce(a.name, '') AS search_text
FROM (SELECT release_group_mbid, count(*)::integer AS releases FROM public.mb_release
      WHERE release_group_mbid IS NOT NULL
      GROUP BY release_group_mbid HAVING count(*) >= 5) c
JOIN public.mb_release rel ON rel.release_group_mbid = c.release_group_mbid
JOIN public.mb_track t ON t.release_mbid = rel.mbid
JOIN public.mb_recording rec ON rec.mbid = t.recording_mbid
LEFT JOIN public.mb_artist a ON a.mbid = rel.artist_mbid
ORDER BY rec.mbid,
         rel.artist_mbid IS NULL OR rel.artist_mbid = '89ad4ac3-39f7-470e-963a-56509c546377'::uuid,
         c.releases DESC, rel.release_group_mbid, rel.mbid IS DISTINCT FROM rec.release_mbid,
         rel.year NULLS LAST, rel.mbid
WITH NO DATA;

CREATE UNIQUE INDEX IF NOT EXISTS mb_search_track_next_mbid_idx ON public.mb_search_track_next (mbid);
CREATE INDEX IF NOT EXISTS mb_search_track_next_text_trgm_idx
    ON public.mb_search_track_next USING gin (search_text public.gin_trgm_ops);
CREATE INDEX IF NOT EXISTS mb_search_track_next_suggest_idx
    ON public.mb_search_track_next (lower(title) text_pattern_ops)
    INCLUDE (title, pop, mbid, artist_name, release_mbid, release_group_mbid);
ALTER MATERIALIZED VIEW public.mb_search_track_next
    SET (autovacuum_vacuum_scale_factor = 0.01, autovacuum_vacuum_insert_scale_factor = 0.01);

DO $$
DECLARE
    role text;
BEGIN
    FOR role IN
        SELECT DISTINCT x.grantee::regrole::text
        FROM pg_catalog.pg_class c, pg_catalog.aclexplode(c.relacl) x
        WHERE c.oid = 'public.mb_search_track'::regclass AND x.privilege_type = 'SELECT'
          AND x.grantee NOT IN (0, c.relowner)
    LOOP
        EXECUTE format('GRANT SELECT ON public.mb_search_track_next TO %s', role);
    END LOOP;
END
$$;

-- CREATE OR REPLACE keeps the EXECUTE grants 0077 gave the replay roles.
CREATE OR REPLACE FUNCTION public.mb_refresh_search() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    v text;
BEGIN
    FOREACH v IN ARRAY ARRAY['mb_search_artist', 'mb_search_album', 'mb_search_track', 'mb_search_track_next'] LOOP
        IF (SELECT m.ispopulated FROM pg_catalog.pg_matviews m WHERE m.schemaname = 'public' AND m.matviewname = v) THEN
            EXECUTE format('REFRESH MATERIALIZED VIEW CONCURRENTLY public.%I', v);
        ELSE
            EXECUTE format('REFRESH MATERIALIZED VIEW public.%I', v);
        END IF;
        EXECUTE format('ANALYZE public.%I', v);
    END LOOP;
END
$$;
