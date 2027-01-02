GRANT SELECT (owner_id) ON public.storage_library_namespaces TO __FULFILMENT_ROLE__;
GRANT SELECT (id, role, deleting_at) ON public.users TO __FULFILMENT_ROLE__;
GRANT SELECT (id, user_id, status, accepted_seq), INSERT (id, user_id, idempotency_key, status)
    ON public.ingest_jobs TO __FULFILMENT_ROLE__;
GRANT SELECT (id, release_id, medium_no, track_no, mbid, duration_ms),
      INSERT (release_id, medium_no, track_no, mbid, title, duration_ms)
    ON public.tracks TO __FULFILMENT_ROLE__;
GRANT SELECT, INSERT ON public.storage_s3_locator_intents, public.catalogue_s3_sources
    TO __FULFILMENT_ROLE__;
GRANT UPDATE (source_job_id, accepted_seq, object_id) ON public.catalogue_s3_sources
    TO __FULFILMENT_ROLE__;
GRANT SELECT, UPDATE (object_id) ON public.storage_validated_digest_winners TO __FULFILMENT_ROLE__;
GRANT SELECT, INSERT ON public.storage_validated_digest_references TO __FULFILMENT_ROLE__;
GRANT EXECUTE ON FUNCTION public.lock_storage_digest_winner(uuid, uuid, bytea, bigint, uuid, uuid, uuid),
    public.attach_storage_digest_reference(uuid, uuid, bytea, bigint, uuid, uuid, uuid, uuid, timestamptz)
    TO __FULFILMENT_ROLE__;

-- Admit a published track to the service accounts that requested it.
GRANT SELECT (id, target_kind, target_mbid, status) ON public.track_requests TO __FULFILMENT_ROLE__;
GRANT SELECT (request_id, user_id) ON public.track_request_supporters TO __FULFILMENT_ROLE__;
GRANT SELECT (user_id) ON public.service_accounts TO __FULFILMENT_ROLE__;
GRANT SELECT (id, kind, used, redeemed_at, expires_at, revoked_at, issued_by, redeemed_by)
    ON public.invite_codes TO __FULFILMENT_ROLE__;
DO $admissions$
BEGIN
    -- Earlier schemas have no position to check. Never grant the whole supporter row.
    IF EXISTS (SELECT FROM pg_catalog.pg_attribute
               WHERE attrelid = 'public.track_request_supporters'::regclass
                 AND attname = 'medium_no' AND NOT attisdropped) THEN
        GRANT SELECT (release_mbid, medium_no, track_no) ON public.track_request_supporters TO __FULFILMENT_ROLE__;
    END IF;
    IF to_regclass('public.private_library_admissions') IS NOT NULL THEN
        GRANT SELECT, INSERT, UPDATE (accepted_seq, object_id) ON public.private_library_admissions
            TO __FULFILMENT_ROLE__;
    END IF;
END
$admissions$;

-- PostgreSQL needs UPDATE privilege for a row lock. Allow locking only.
CREATE OR REPLACE FUNCTION public.reject_request_fulfilment_update() RETURNS trigger
    LANGUAGE plpgsql SECURITY INVOKER SET search_path = pg_catalog AS $guard$
BEGIN
    RAISE EXCEPTION 'request fulfilment may only lock this relation' USING ERRCODE = '42501';
END
$guard$;
REVOKE ALL ON FUNCTION public.reject_request_fulfilment_update() FROM PUBLIC;

DO $locks$
DECLARE
    target regclass;
    writer_oid oid := '__FULFILMENT_ROLE__'::regrole;
BEGIN
    FOREACH target IN ARRAY ARRAY['public.users', 'public.ingest_jobs', 'public.tracks']::regclass[] LOOP
        EXECUTE format('CREATE OR REPLACE TRIGGER request_fulfilment_lock_only BEFORE UPDATE ON %s
            FOR EACH STATEMENT WHEN (CURRENT_USER = pg_catalog.pg_get_userbyid(%L::pg_catalog.oid))
            EXECUTE FUNCTION public.reject_request_fulfilment_update()', target, writer_oid);
        EXECUTE format('ALTER TABLE %s ENABLE ALWAYS TRIGGER request_fulfilment_lock_only', target);
        EXECUTE format('GRANT UPDATE (id) ON %s TO %I', target, '__FULFILMENT_ROLE__');
    END LOOP;
END
$locks$;
