-- 0100: indexes for the cold artist reads, and the right to vacuum the search
-- views (mirror target).
--
-- "Appears on" and "fans also like" read mb_recording_credit by artist_mbid, but
-- its primary key leads with the recording, so each read scanned the table (141
-- MB, 1.7 million rows; 1.4 to 9 s cold). New releases reads one year of
-- mb_release in release-group order, which today walks all 6 million rows of
-- mb_release_release_group_idx (1.9 s cold). These two indexes make both reads
-- ordered range scans. Neither is UNIQUE and neither holds free text, so a
-- replayed row cannot exceed the btree row limit. Together they add about 325
-- MB (85 MB and 240 MB, measured from a sample) to the mirror.
--
-- The refresh and replay jobs vacuum the three search views after each rebuild,
-- because a rebuilt view has no visibility map and the index-only prefix scans
-- then read the heap (about 3,000 fetches per artist query). VACUUM needs the
-- MAINTAIN privilege, which the jobs' role lacks, so it is granted here to
-- every non-owner that may already call mb_refresh_search().
-- Rollback is a forward migration dropping both indexes.
SET search_path = public, pg_catalog;

CREATE INDEX IF NOT EXISTS mb_recording_credit_artist_idx
    ON public.mb_recording_credit (artist_mbid, recording_mbid);

CREATE INDEX IF NOT EXISTS mb_release_year_group_idx
    ON public.mb_release (year, release_group_mbid);

DO $$
DECLARE
    role text;
BEGIN
    FOR role IN
        SELECT DISTINCT x.grantee::regrole::text
        FROM pg_catalog.pg_proc p, pg_catalog.aclexplode(p.proacl) x
        WHERE p.oid = 'public.mb_refresh_search()'::regprocedure AND x.privilege_type = 'EXECUTE'
          AND x.grantee NOT IN (0, p.proowner)
    LOOP
        EXECUTE format('GRANT MAINTAIN ON public.mb_search_artist, public.mb_search_album, '
                       'public.mb_search_track TO %s', role);
    END LOOP;
END
$$;
