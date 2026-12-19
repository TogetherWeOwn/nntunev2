-- Withdraws scripts/request_fulfilment_import_grants.sql. The request
-- fulfilment grants apply it whenever new imports are not switched on, so it
-- removes only what that file adds, and does nothing when it is already
-- withdrawn or migration 0109 is absent. Imports already published keep playing.
DROP VIEW IF EXISTS public.request_fulfilment_references, public.request_fulfilment_decoded;
DROP TRIGGER IF EXISTS request_fulfilment_import_scope ON public.flac_imports;
DROP TRIGGER IF EXISTS request_fulfilment_import_scope ON public.flac_import_pictures;
DROP TRIGGER IF EXISTS request_fulfilment_import_scope ON public.flac_decoded_objects;
DROP TRIGGER IF EXISTS request_fulfilment_import_scope ON public.flac_import_tracks;
DROP TRIGGER IF EXISTS request_fulfilment_import_scope ON public.flac_release_artwork;
DROP FUNCTION IF EXISTS public.request_fulfilment_import_guard();
DO $imports$
DECLARE
    entry regprocedure;
BEGIN
    FOREACH entry IN ARRAY ARRAY[
        to_regprocedure('public.flac_import_record(TEXT, UUID, UUID, UUID, TEXT, UUID, INTEGER, INTEGER, UUID, BYTEA,
            BIGINT, JSONB, JSONB, BYTEA, TEXT, BYTEA, BIGINT, BYTEA, INTEGER, SMALLINT, SMALLINT, INTEGER, BIGINT, TEXT,
            BYTEA)'),
        to_regprocedure('public.flac_import_record_picture(TEXT, UUID, SMALLINT, BYTEA, BIGINT)'),
        to_regprocedure('public.flac_import_publish(TEXT, UUID, UUID, TIMESTAMPTZ)'),
        to_regprocedure('public.flac_import_link_artwork(TEXT, UUID, SMALLINT, TIMESTAMPTZ)')] LOOP
        IF entry IS NOT NULL THEN
            EXECUTE format('REVOKE EXECUTE ON FUNCTION %s FROM __FULFILMENT_ROLE__', entry);
        END IF;
    END LOOP;
END
$imports$;
