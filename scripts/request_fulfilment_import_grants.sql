-- New FLAC imports (migration 0109). The entry points run as their owner and
-- trust the principal they are given, so a guard keeps this writer to the
-- ownerless catalogue and away from reference audio. A trusted original is
-- recorded on another connection; a delivery never approves itself.
-- The deploy applies this only when new imports are switched on, and
-- scripts/request_fulfilment_import_grants_revert.sql otherwise.
GRANT EXECUTE ON FUNCTION
    public.flac_import_record(TEXT, UUID, UUID, UUID, TEXT, UUID, INTEGER, INTEGER, UUID, BYTEA, BIGINT,
        JSONB, JSONB, BYTEA, TEXT, BYTEA, BIGINT, BYTEA, INTEGER, SMALLINT, SMALLINT, INTEGER, BIGINT, TEXT, BYTEA),
    public.flac_import_record_picture(TEXT, UUID, SMALLINT, BYTEA, BIGINT),
    public.flac_import_publish(TEXT, UUID, UUID, TIMESTAMPTZ),
    public.flac_import_link_artwork(TEXT, UUID, SMALLINT, TIMESTAMPTZ)
    TO __FULFILMENT_ROLE__;

-- The catalogue's reference audio, without any import's metadata or a
-- reference a later one at its position withdraws.
CREATE OR REPLACE VIEW public.request_fulfilment_references WITH (security_barrier) AS
SELECT i.environment_id, i.library_id, i.release_id, i.medium_no, i.track_no, i.decoded_sha256,
       i.sample_rate, i.bits_per_sample, i.channel_count, i.channel_mask, i.sample_count, i.recording_id
FROM public.flac_imports i
JOIN public.storage_library_namespaces n ON (n.environment_id, n.id) = (i.environment_id, i.library_id)
WHERE n.owner_id IS NULL AND i.rejected_reason IS NULL AND jsonb_typeof(i.metadata -> 'reference') = 'object'
  AND NOT EXISTS (SELECT FROM public.flac_imports w
                  WHERE (w.environment_id, w.library_id, w.release_id, w.medium_no, w.track_no)
                      = (i.environment_id, i.library_id, i.release_id, i.medium_no, i.track_no)
                    AND w.rejected_reason IS NULL
                    AND w.metadata -> 'reference' -> 'withdraws' ? i.import_id::text);
REVOKE ALL ON public.request_fulfilment_references FROM PUBLIC;
GRANT SELECT ON public.request_fulfilment_references TO __FULFILMENT_ROLE__;

-- The decoded audio each catalogue object holds. Members' libraries stay out.
CREATE OR REPLACE VIEW public.request_fulfilment_decoded WITH (security_barrier) AS
SELECT d.object_id, d.decoded_sha256, d.sample_rate, d.bits_per_sample, d.channel_count, d.channel_mask,
       d.sample_count, d.retired_at
FROM public.flac_decoded_objects d
JOIN public.storage_library_namespaces n ON (n.environment_id, n.id) = (d.environment_id, d.library_id)
WHERE n.owner_id IS NULL;
REVOKE ALL ON public.request_fulfilment_decoded FROM PUBLIC;
GRANT SELECT ON public.request_fulfilment_decoded TO __FULFILMENT_ROLE__;

CREATE OR REPLACE FUNCTION public.request_fulfilment_import_guard() RETURNS trigger
    LANGUAGE plpgsql SECURITY INVOKER SET search_path = pg_catalog AS $guard$
DECLARE
    env UUID;
    lib UUID;
BEGIN
    IF TG_TABLE_NAME = 'flac_import_pictures' THEN
        SELECT i.environment_id, i.library_id INTO env, lib FROM public.flac_imports i WHERE i.import_id = NEW.import_id;
    ELSE
        env := NEW.environment_id;
        lib := NEW.library_id;
    END IF;
    IF to_jsonb(NEW) -> 'metadata' ? 'reference' THEN
        RAISE EXCEPTION 'request fulfilment may not record reference audio' USING ERRCODE = '42501';
    END IF;
    IF NOT EXISTS (SELECT FROM public.storage_library_namespaces n
                   WHERE (n.environment_id, n.id) = (env, lib) AND n.owner_id IS NULL) THEN
        RAISE EXCEPTION 'request fulfilment imports only into the ownerless catalogue' USING ERRCODE = '42501';
    END IF;
    RETURN NEW;
END
$guard$;
REVOKE ALL ON FUNCTION public.request_fulfilment_import_guard() FROM PUBLIC;

-- Inside the entry points the current user is their owner, so the session
-- user names the writer.
DO $imports$
DECLARE
    target regclass;
    writer_oid oid := '__FULFILMENT_ROLE__'::regrole;
BEGIN
    FOREACH target IN ARRAY ARRAY['public.flac_imports', 'public.flac_import_pictures', 'public.flac_decoded_objects',
                                  'public.flac_import_tracks', 'public.flac_release_artwork']::regclass[] LOOP
        EXECUTE format('CREATE OR REPLACE TRIGGER request_fulfilment_import_scope BEFORE INSERT OR UPDATE ON %s
            FOR EACH ROW WHEN (SESSION_USER = pg_catalog.pg_get_userbyid(%L::pg_catalog.oid))
            EXECUTE FUNCTION public.request_fulfilment_import_guard()', target, writer_oid);
        EXECUTE format('ALTER TABLE %s ENABLE ALWAYS TRIGGER request_fulfilment_import_scope', target);
    END LOOP;
END
$imports$;
