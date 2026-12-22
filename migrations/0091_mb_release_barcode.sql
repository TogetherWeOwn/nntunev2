-- 0091: the barcode of each MusicBrainz release (mirror target), as a 14-digit
-- GTIN so a UPC-A (12), an EAN-13 and an EAN-8 of the same product compare
-- equal. Only releases that have a barcode get a row. Filled by
-- containers/mb-import/release_barcode_load.py, not by import or replay. Rows
-- cascade away with their release. It copies mb_search_track's SELECT grants,
-- as no default privileges cover a new table.
-- Rollback is a forward migration dropping the table.
SET search_path = public, pg_catalog;

CREATE TABLE IF NOT EXISTS public.mb_release_barcode (
    release_mbid UUID PRIMARY KEY REFERENCES public.mb_release (mbid) ON DELETE CASCADE,
    barcode      TEXT NOT NULL CHECK (barcode ~ '^[0-9]{14}$')
);

CREATE INDEX IF NOT EXISTS mb_release_barcode_barcode_idx
    ON public.mb_release_barcode (barcode);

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
        EXECUTE format('GRANT SELECT ON public.mb_release_barcode TO %s', role);
    END LOOP;
END
$$;
