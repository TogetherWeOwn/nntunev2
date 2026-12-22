-- Every published track that browser play would open for this caller, with
-- its release: the joins and filters of private_catalogue_read.sql. `copies` is
-- the tracks to look among. OFFSET 0 keeps the checks to one copy at a time, by
-- index, so the size of the rest of the library doesn't matter.
SELECT t.*
FROM copies t
CROSS JOIN LATERAL (
  SELECT FROM public.storage_validated_digest_winners w
  JOIN public.storage_validated_digest_references r
    ON (r.environment_id, r.library_id, r.reference_id, r.object_id) =
       (w.environment_id, w.library_id, t.id, w.object_id)
  JOIN public.storage_library_namespaces n
    ON (n.id, n.environment_id) = (w.library_id, w.environment_id)
  JOIN public.storage_object_intents i ON i.object_id = w.object_id
  JOIN public.storage_s3_locator_intents l
    ON (l.object_id, l.root_version_id) = (w.object_id, w.root_version_id)
  JOIN public.storage_digest_map_intents m ON m.object_id = w.object_id
  JOIN public.storage_digest_inventory_intents inv USING (map_id)
  WHERE w.object_id = t.object_id
    AND w.environment_id = $6::text::uuid AND w.library_id = $7::text::uuid
    AND w.root_version_id = $8::text::uuid
    AND n.owner_id IS NULL
    AND i.provider_configuration_version_id = $9::text::uuid
    AND l.s3_bucket = $10
    AND inv.media_version = l.s3_version_id
    AND l.s3_key = 'media/' || encode(uuid_send(i.object_id), 'hex') || '/' ||
                  encode(uuid_send(i.generation_id), 'hex')
    AND NOT w.quarantined AND w.deleting_at IS NULL AND w.delete_until <= clock_timestamp()
  OFFSET 0
) published
WHERE (SELECT allowed FROM access)
  AND extract(epoch FROM statement_timestamp()) < $4
  AND t.mbid IS NOT NULL AND t.duration_ms > 0 AND t.accepted_seq > 0
