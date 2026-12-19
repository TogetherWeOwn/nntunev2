-- Every published track that browser play would open for this caller, with
-- its release: the joins and filters of private_catalogue_read.sql. $5 is the
-- recordings to check, or NULL for the first $11 playable tracks.
SELECT t.mbid::text AS mbid, t.release_id::text AS release_mbid, t.id::text AS track_id,
  t.medium_no::smallint AS medium_no, t.track_no::smallint AS track_no
FROM public.catalogue_s3_sources s
JOIN public.tracks t ON t.id = s.track_id
JOIN public.storage_validated_digest_winners w USING (object_id)
JOIN public.storage_validated_digest_references r
  ON (r.environment_id, r.library_id, r.reference_id, r.object_id) =
     (w.environment_id, w.library_id, s.track_id, w.object_id)
JOIN public.storage_library_namespaces n
  ON (n.id, n.environment_id) = (w.library_id, w.environment_id)
JOIN public.storage_object_intents i ON i.object_id = w.object_id
JOIN public.storage_s3_locator_intents l
  ON (l.object_id, l.root_version_id) = (w.object_id, w.root_version_id)
JOIN public.storage_digest_map_intents m ON m.object_id = w.object_id
JOIN public.storage_digest_inventory_intents inv USING (map_id)
WHERE (SELECT allowed FROM access)
  AND extract(epoch FROM statement_timestamp()) < $4
  AND t.mbid IS NOT NULL AND ($5::text[] IS NULL OR t.mbid = ANY($5::text[]::uuid[]))
  AND t.duration_ms > 0
  AND w.environment_id = $6::text::uuid AND w.library_id = $7::text::uuid
  AND w.root_version_id = $8::text::uuid
  AND n.owner_id IS NULL AND s.accepted_seq > 0
  AND i.provider_configuration_version_id = $9::text::uuid
  AND l.s3_bucket = $10
  AND inv.media_version = l.s3_version_id
  AND l.s3_key = 'media/' || encode(uuid_send(i.object_id), 'hex') || '/' ||
                encode(uuid_send(i.generation_id), 'hex')
  AND NOT w.quarantined AND w.deleting_at IS NULL AND w.delete_until <= clock_timestamp()
ORDER BY t.mbid, s.accepted_seq
LIMIT $11
