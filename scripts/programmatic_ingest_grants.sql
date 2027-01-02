-- Dedicated programmatic API roles only. The cleanup, publication and
-- playback roles are provisioned separately.
GRANT SELECT (id, environment_id) ON public.storage_library_namespaces
    TO nntune_ingest_session_writer;
GRANT SELECT, INSERT ON public.storage_object_intents,
    public.storage_object_envelope_intents,
    public.storage_plaintext_digest_claim_intents
    TO nntune_ingest_session_writer;
GRANT SELECT,
      INSERT (id, library_id, principal_id, idempotency_key, fingerprint, absolute_deadline, idle_deadline),
      UPDATE (idempotency_key, idle_deadline, checkpoint_generation, checkpoint_revision, checkpoint_offset,
              write_lease_id, write_lease_generation, terminal_reason, terminal_at, completed_map_id,
              multipart_object_id, multipart_bucket, multipart_upload_id)
    ON public.ingest_session_reservations TO nntune_ingest_session_writer;
-- Reservation replay needs to resolve the unique key in ON CONFLICT.
GRANT SELECT (session_id, kind), INSERT (session_id, kind, due_at)
    ON public.ingest_session_cleanup_intents
    TO nntune_ingest_session_writer;
GRANT SELECT, INSERT, UPDATE (etag) ON public.ingest_session_part_checksums TO nntune_ingest_session_writer;
GRANT SELECT, INSERT (session_id, request_sha256, map_id), UPDATE (validation_started, verification_state)
    ON public.ingest_session_completion_claims TO nntune_ingest_session_writer;
GRANT SELECT, INSERT, UPDATE (object_id, generation, expires_at, environment_id)
    ON public.storage_digest_reservations TO nntune_ingest_session_writer;
GRANT SELECT, INSERT ON public.storage_digest_map_intents, public.storage_digest_map_page_intents,
    public.storage_digest_inventory_intents TO nntune_ingest_session_writer;
GRANT SELECT (object_id, root_version_id, quarantined, deleting_at, retain_until),
      INSERT (object_id, environment_id, library_id, plaintext_bytes, plaintext_sha256, root_version_id, retain_until)
    ON public.storage_validated_digest_winners TO nntune_ingest_session_writer;
GRANT EXECUTE ON FUNCTION public.reserve_storage_digest(uuid, integer),
    public.store_storage_digest_candidate(uuid, uuid, uuid, uuid, bigint, bytea[])
    TO nntune_ingest_session_writer;
GRANT SELECT (id, user_id, label, key_prefix, key_hmac, pepper_version, scopes, created_at, expires_at,
              revoked_at, created_from_ip, last_used_at)
    ON public.native_rest_credentials TO nntune_ingest_session_auth;
