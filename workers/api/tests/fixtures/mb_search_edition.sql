-- Edition titles for search (mirror target, after 0105). Neither the API nor the deploy
-- applies this file: it waits for a numbered mirror migration, and the Postgres tests
-- apply it inside their rolled-back transactions. Until `mb_search_edition` exists,
-- search and suggestions leave edition titles out.
--
-- Only tracks whose title differs from their recording's are indexed (0105 leaves
-- the rest NULL), so the indexes hold a fraction of `mb_track` and need no refresh:
-- an import, a replay packet or a rollback that clears the titles shows on the next
-- read. The prefix index serves a title's start, the trigram index `<%` and ILIKE.
-- On a live mirror, build each index with CREATE INDEX CONCURRENTLY outside a
-- transaction. Rollback: DROP VIEW public.mb_search_edition, then the two indexes;
-- the API checks for the view on each search the cache misses and stops reading edition
-- titles at once.
SET search_path = public, pg_catalog;

CREATE INDEX IF NOT EXISTS mb_track_title_prefix_idx
    ON public.mb_track (lower(title) text_pattern_ops) INCLUDE (recording_mbid)
    WHERE title IS NOT NULL;
CREATE INDEX IF NOT EXISTS mb_track_title_trgm_idx
    ON public.mb_track USING gin (title public.gin_trgm_ops)
    WHERE title IS NOT NULL;

CREATE OR REPLACE VIEW public.mb_search_edition AS
SELECT release_mbid, recording_mbid, medium_no, track_no, title
FROM public.mb_track
WHERE title IS NOT NULL;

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
        EXECUTE format('GRANT SELECT ON public.mb_search_edition TO %s', role);
    END LOOP;
END
$$;
