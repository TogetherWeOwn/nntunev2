-- Candidate staging DDL. Register and apply through the protected procedure
-- before activating the API. Receipt identity and map ID are write-once.
CREATE TABLE public.ingest_session_completion_claims (
    session_id UUID PRIMARY KEY REFERENCES public.ingest_session_reservations(id),
    request_sha256 BYTEA NOT NULL CHECK (octet_length(request_sha256) = 32),
    map_id UUID NOT NULL UNIQUE CHECK (public.storage_is_uuid_v4(map_id)),
    validation_started BOOLEAN NOT NULL DEFAULT false,
    verification_state TEXT NOT NULL DEFAULT 'available'
        CHECK (verification_state IN ('available', 'reserved', 'quarantined'))
);

DO $$
DECLARE r NAME;
BEGIN
    REVOKE ALL ON public.ingest_session_completion_claims FROM PUBLIC;
    FOR r IN
        SELECT pg_catalog.pg_get_userbyid(a.grantee)
        FROM pg_catalog.pg_class c CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a
        WHERE c.oid = 'public.ingest_session_completion_claims'::regclass
          AND a.grantee NOT IN (0, c.relowner)
    LOOP
        EXECUTE format('REVOKE ALL ON public.ingest_session_completion_claims FROM %I', r);
    END LOOP;
END $$;
