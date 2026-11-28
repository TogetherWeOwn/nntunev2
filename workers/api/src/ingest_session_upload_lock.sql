-- Acquire provider custody only for this scoped live programmatic session.
-- Root and provider UUIDs come from trusted Worker configuration.
WITH locked AS MATERIALIZED (
    SELECT s.fingerprint, s.write_lease_id, s.idle_deadline, s.absolute_deadline,
           i.generation_id, i.plaintext_bytes, i.header_tag, e.wrapped_record,
           c.plaintext_sha256, s.terminal_reason, s.multipart_upload_id IS NOT NULL AS provider_open
    FROM public.ingest_session_reservations s
    JOIN public.storage_object_intents i ON i.object_id = s.id AND i.library_id = s.library_id
    JOIN public.storage_object_envelope_intents e ON e.object_id = i.object_id
    JOIN public.storage_plaintext_digest_claim_intents c ON c.object_id = i.object_id
    WHERE i.environment_id = $1::text::uuid AND s.library_id = $2::text::uuid
      AND s.principal_id = $3 AND s.id = $4::text::uuid
      AND e.root_version_id = $5::text::uuid AND i.provider_configuration_version_id = $6::text::uuid
      AND s.checkpoint_revision = 0 AND s.checkpoint_offset = 0
      AND (s.write_lease_generation IS NULL OR s.write_lease_generation = i.generation_id)
    FOR UPDATE OF s
)
SELECT fingerprint, write_lease_id, generation_id, plaintext_bytes, header_tag, wrapped_record,
       plaintext_sha256, floor(extract(epoch FROM LEAST(idle_deadline, absolute_deadline)))::bigint,
       provider_open
FROM locked WHERE terminal_reason IS NULL AND clock_timestamp() < LEAST(idle_deadline, absolute_deadline);
