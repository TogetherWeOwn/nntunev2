-- 0088: the display title that replaces a symbol-only MusicBrainz title
-- (mirror target), such as the red circle emoji titling a track whose alias is
-- "Red Bar". Each row is the chosen alias of one recording; only symbol-only
-- recordings that have such an alias get a row. Filled by
-- containers/mb-import/recording_display_title_load.py, not by import or
-- replay. Rows cascade away with their recording. It copies mb_search_track's
-- SELECT grants, as no default privileges cover a new table.
-- Rollback is a forward migration dropping the table.
SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.mb_recording_display_title (
    recording_mbid UUID PRIMARY KEY REFERENCES public.mb_recording (mbid) ON DELETE CASCADE,
    title          TEXT NOT NULL CHECK (title <> '')
);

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
        EXECUTE format('GRANT SELECT ON public.mb_recording_display_title TO %s', role);
    END LOOP;
END
$$;
