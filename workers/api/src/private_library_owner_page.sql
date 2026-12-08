FROM public.catalogue_s3_sources s
JOIN public.ingest_jobs j ON (j.id, j.accepted_seq) = (s.source_job_id, s.accepted_seq)
JOIN public.tracks t ON t.id = s.track_id
JOIN public.storage_validated_digest_winners w ON w.object_id = s.object_id
JOIN public.storage_validated_digest_references r
  ON (r.environment_id, r.library_id, r.reference_id, r.object_id) =
     (w.environment_id, w.library_id, s.track_id, w.object_id)
JOIN public.storage_library_namespaces n
  ON (n.id, n.environment_id) = (w.library_id, w.environment_id)
WHERE (SELECT allowed FROM access) AND $1 = $2 AND j.user_id = $1 AND j.status = 'done'
  AND s.accepted_seq > 0 AND ($7::text IS NULL OR $7::text::uuid IN (s.track_id, t.mbid))
  AND (w.environment_id, w.library_id) = ($4::text::uuid, $5::text::uuid)
  AND n.owner_id IS NULL AND extract(epoch FROM statement_timestamp()) < $6
  AND NOT w.quarantined AND w.deleting_at IS NULL
  AND w.retain_until > statement_timestamp() AND w.delete_until <= statement_timestamp()
