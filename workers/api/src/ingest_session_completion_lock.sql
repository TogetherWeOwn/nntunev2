-- Acquire the session fence before resolving its authority, immutable
-- commitments, or one-time completion claims.
WITH locked AS MATERIALIZED (
    SELECT s.idle_deadline, s.absolute_deadline, s.terminal_reason
    FROM public.ingest_session_reservations s
    JOIN public.storage_library_namespaces l ON l.id = s.library_id
    WHERE l.environment_id = $1::text::uuid AND s.library_id = $2::text::uuid
      AND s.principal_id = $3 AND s.id = $4::text::uuid AND s.fingerprint = $5
      AND s.write_lease_id = $6::text::uuid AND s.write_lease_generation = $7::text::uuid
      AND s.checkpoint_offset = 0 AND s.checkpoint_revision = 0
      AND s.multipart_object_id = s.id AND s.multipart_upload_id IS NOT NULL
    FOR UPDATE OF s
)
SELECT 1 FROM locked WHERE terminal_reason IS NULL
 AND clock_timestamp() < LEAST(idle_deadline, absolute_deadline);
