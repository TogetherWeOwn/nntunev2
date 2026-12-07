  AND t.mbid IS NOT NULL AND t.duration_ms > 0
  AND t.medium_no BETWEEN 1 AND 32767 AND t.track_no BETWEEN 1 AND 32767
  AND ($10::text[] IS NULL OR t.mbid = ANY($10::text[]::uuid[]))
  AND ($11::text IS NULL OR (t.release_id, t.medium_no, t.track_no) > ($11::text::uuid, $12, $13))
  AND (w.environment_id, w.library_id, w.root_version_id) =
      ($18::text::uuid, $19::text::uuid, $17::text::uuid)
  AND EXISTS (
      SELECT FROM public.storage_validated_digest_references r
      JOIN public.storage_object_intents oi USING (object_id)
      JOIN public.storage_s3_locator_intents l USING (object_id)
      JOIN public.storage_digest_map_intents m USING (object_id)
      JOIN public.storage_digest_inventory_intents inv USING (map_id)
      WHERE (r.environment_id, r.library_id, r.reference_id, r.object_id) =
            (w.environment_id, w.library_id, s.track_id, s.object_id)
        AND oi.provider_configuration_version_id = $15::text::uuid AND l.s3_bucket = $16
        AND l.root_version_id = w.root_version_id AND inv.media_version = l.s3_version_id
  )
ORDER BY t.release_id, t.medium_no, t.track_no
LIMIT $14
