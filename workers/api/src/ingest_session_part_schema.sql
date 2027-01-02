-- Proposed staging schema. Apply through the protected migration procedure
-- before activating programmatic ingest. Keep the checksum immutable.
CREATE TABLE public.ingest_session_part_checksums (
    session_id UUID NOT NULL REFERENCES public.ingest_session_reservations(id) ON DELETE CASCADE,
    part_number INTEGER NOT NULL CHECK (part_number BETWEEN 1 AND 1639),
    ciphertext_sha256 BYTEA NOT NULL CHECK (octet_length(ciphertext_sha256) = 32),
    -- Storage's receipt for the stored part. A later attempt completes the session from it.
    etag TEXT COLLATE "C" CHECK (octet_length(etag) BETWEEN 1 AND 1024),
    PRIMARY KEY (session_id, part_number)
);

DO $$
DECLARE r NAME;
BEGIN
    REVOKE ALL ON public.ingest_session_part_checksums FROM PUBLIC;
    -- Remove inherited default table grants. Provision the exact writer ACL separately.
    FOR r IN
        SELECT pg_catalog.pg_get_userbyid(a.grantee)
        FROM pg_catalog.pg_class c CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a
        WHERE c.oid = 'public.ingest_session_part_checksums'::regclass
          AND a.grantee NOT IN (0, c.relowner)
    LOOP
        EXECUTE format('REVOKE ALL ON public.ingest_session_part_checksums FROM %I', r);
    END LOOP;
END $$;
