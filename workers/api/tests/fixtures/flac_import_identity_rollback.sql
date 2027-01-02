-- Rollback reference for the FLAC import identity migration, for a disposable
-- or separately approved database. Production rolls back by reverting code:
-- older code never reads these objects. Dropping them discards new-import
-- evidence, upload records, bindings and links, so this refuses while any row
-- exists in any of them, including what an erased account's imports leave,
-- unless run with -v discard_flac_import_rows=on. Storage references created
-- by new imports stay, so their tracks keep playing through the existing readers.
--
-- It stops at the first error however psql is invoked, and it checks and drops
-- in one transaction that first waits out and then shuts out every writer, so
-- a refusal changes nothing and no row committed meanwhile is dropped unasked.
\set ON_ERROR_STOP on
\set discard off
\if :{?discard_flac_import_rows}
\set discard :discard_flac_import_rows
\endif
BEGIN;
-- Upload completion writes the session before the upload record, so lock in that order.
LOCK TABLE public.ingest_session_reservations IN SHARE ROW EXCLUSIVE MODE;
LOCK TABLE public.flac_imports, public.flac_import_pictures, public.flac_import_uploads,
    public.flac_decoded_objects, public.flac_import_tracks, public.flac_release_artwork IN ACCESS EXCLUSIVE MODE;
\if :discard
\else
DO $refuse$
BEGIN
    IF EXISTS (SELECT FROM public.flac_imports) OR EXISTS (SELECT FROM public.flac_import_pictures)
       OR EXISTS (SELECT FROM public.flac_import_uploads) OR EXISTS (SELECT FROM public.flac_decoded_objects)
       OR EXISTS (SELECT FROM public.flac_import_tracks) OR EXISTS (SELECT FROM public.flac_release_artwork) THEN
        RAISE EXCEPTION 'new-import rows exist; rerun with -v discard_flac_import_rows=on to discard them';
    END IF;
END
$refuse$;
\endif
DROP TRIGGER flac_import_upload_completed ON public.ingest_session_reservations;
DROP FUNCTION public.flac_import_unlink(TEXT, UUID, UUID, UUID),
    public.flac_import_link_artwork(TEXT, UUID, SMALLINT, TIMESTAMPTZ),
    public.flac_import_record_picture(TEXT, UUID, SMALLINT, BYTEA, BIGINT),
    public.flac_import_publish(TEXT, UUID, UUID, TIMESTAMPTZ),
    public.flac_import_selects(public.flac_imports, public.tracks),
    public.flac_import_record(TEXT, UUID, UUID, UUID, TEXT, UUID, INTEGER, INTEGER, UUID, BYTEA, BIGINT,
        JSONB, JSONB, BYTEA, TEXT, BYTEA, BIGINT, BYTEA, INTEGER, SMALLINT, SMALLINT, INTEGER, BIGINT, TEXT, BYTEA),
    public.flac_import_verified(TEXT, UUID),
    public.flac_import_authorize(TEXT, UUID, UUID);
DROP TABLE public.flac_release_artwork, public.flac_import_tracks, public.flac_decoded_objects,
    public.flac_import_uploads, public.flac_import_pictures, public.flac_imports;
DROP FUNCTION public.flac_import_upload_completed(), public.flac_decoded_object_retire_only(),
    public.flac_import_rows_immutable();
COMMIT;
