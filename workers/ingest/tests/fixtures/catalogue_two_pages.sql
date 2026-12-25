-- Clone the injected one-page object into a two-page one. The caller rolls it
-- back, because later suites reuse this database.
DO $$
DECLARE
    source CONSTANT UUID := '76767676-7676-4076-8076-767676767676';
    object CONSTANT UUID := '85858585-8585-4085-8085-858585858585';
    generation CONSTANT UUID := '86868686-8686-4086-8086-868686868686';
    map CONSTANT UUID := '87878787-8787-4087-8087-878787878787';
    bytes CONSTANT BIGINT := 256 * 65536 + 1;
    sealed CONSTANT BIGINT := 48 + bytes + 16 * 257;
BEGIN
    INSERT INTO public.storage_object_intents
        SELECT object, generation, environment_id, library_id, provider_configuration_version_id,
               bytes, sealed, header_tag
        FROM public.storage_object_intents WHERE object_id = source;
    INSERT INTO public.storage_object_envelope_intents
        SELECT object, root_version_id,
               substring(wrapped_record for 58) || uuid_send(object) || uuid_send(generation)
               || substring(wrapped_record from 91 for 16) || int8send(bytes) || int8send(sealed)
               || substring(wrapped_record from 123)
        FROM public.storage_object_envelope_intents WHERE object_id = source;
    INSERT INTO public.storage_plaintext_digest_claim_intents
        SELECT object, environment_id, library_id, bytes, plaintext_sha256
        FROM public.storage_plaintext_digest_claim_intents WHERE object_id = source;
    INSERT INTO public.storage_digest_map_intents (map_id, object_id, environment_id, library_id, plaintext_bytes)
        SELECT map, object, environment_id, library_id, bytes
        FROM public.storage_digest_map_intents WHERE object_id = source;
    INSERT INTO public.storage_digest_map_page_intents (map_id, chunk_count, page_index, expected_hash)
        SELECT map, 257, page, sha256(int4send(page)) FROM generate_series(0, 1) page;
    INSERT INTO public.storage_digest_inventory_intents
        VALUES (map, 'new-media-pin', ARRAY['page-zero-pin', 'page-one-pin']);
    INSERT INTO public.storage_validated_digest_winners
        (object_id, environment_id, library_id, plaintext_bytes, plaintext_sha256, root_version_id, retain_until)
        SELECT object, environment_id, library_id, bytes, plaintext_sha256, root_version_id, retain_until
        FROM public.storage_validated_digest_winners WHERE object_id = source;
    INSERT INTO public.storage_s3_locator_intents
        SELECT object, root_version_id, s3_bucket,
               'media/' || encode(uuid_send(object), 'hex') || '/' || encode(uuid_send(generation), 'hex'),
               s3_version_id, s3_etag
        FROM public.storage_s3_locator_intents WHERE object_id = source;
END $$;
