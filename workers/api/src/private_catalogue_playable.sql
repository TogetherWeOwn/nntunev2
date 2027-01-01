-- What browser play needs on top of a published track to open it: the joins and
-- filters that private_catalogue_read.sql adds.
JOIN public.storage_object_intents i ON i.object_id = w.object_id
JOIN public.storage_s3_locator_intents l
  ON (l.object_id, l.root_version_id) = (w.object_id, w.root_version_id)
JOIN public.storage_digest_map_intents m ON m.object_id = w.object_id
JOIN public.storage_digest_inventory_intents inv USING (map_id)
WHERE t.mbid IS NOT NULL
  AND t.duration_ms > 0
  AND w.root_version_id = $8::text::uuid
  AND i.provider_configuration_version_id = $9::text::uuid
  AND l.s3_bucket = $10
  AND inv.media_version = l.s3_version_id
  AND l.s3_key = 'media/' || encode(uuid_send(i.object_id), 'hex') || '/' ||
                encode(uuid_send(i.generation_id), 'hex')
