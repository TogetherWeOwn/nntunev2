-- The published tracks. private_catalogue_published_rule.sql says which of them
-- this caller may read about, so always use the two together.
FROM public.catalogue_s3_sources s
JOIN public.tracks t ON t.id = s.track_id
JOIN public.storage_validated_digest_winners w USING (object_id)
JOIN public.storage_validated_digest_references r
  ON (r.environment_id, r.library_id, r.reference_id, r.object_id) =
     (w.environment_id, w.library_id, s.track_id, w.object_id)
JOIN public.storage_library_namespaces n
  ON (n.id, n.environment_id) = (w.library_id, w.environment_id)
