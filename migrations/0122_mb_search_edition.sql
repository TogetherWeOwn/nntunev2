-- Search reads title with ILIKE and word similarity, suggestions read lower(title) with LIKE.
-- A full title can exceed the B-tree key limit and break a later import or packet.
-- Build while replay is stopped. The view and index follow track writes without a refresh.
SET search_path = public, pg_catalog;

CREATE INDEX IF NOT EXISTS mb_track_title_search_idx
    ON public.mb_track USING gin (title public.gin_trgm_ops, lower(title) public.gin_trgm_ops)
    WHERE title IS NOT NULL;

-- Invalidate cached misses when enabling search over an already confirmed publication.
DO $$
BEGIN
    IF to_regclass('public.mb_search_edition') IS NULL THEN
        UPDATE public.mb_cc0_refresh_state SET revision = revision + 1
        WHERE singleton AND titles_sequence = sequence;
    END IF;
END
$$;

CREATE OR REPLACE VIEW public.mb_search_edition WITH (security_invoker = true) AS
SELECT release_mbid, recording_mbid, medium_no, track_no, title
FROM public.mb_track
WHERE title IS NOT NULL
  AND EXISTS (SELECT FROM public.mb_cc0_refresh_state WHERE singleton AND titles_sequence = sequence);

-- Follow the existing search readers. The invoker still needs track and checkpoint access.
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
