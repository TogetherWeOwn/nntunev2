FROM public.catalogue_s3_sources s
JOIN public.ingest_jobs j ON (j.id, j.accepted_seq) = (s.source_job_id, s.accepted_seq)
JOIN public.tracks t ON t.id = s.track_id
JOIN public.storage_validated_digest_winners w ON w.object_id = s.object_id
JOIN public.storage_validated_digest_references r
  ON (r.environment_id, r.library_id, r.reference_id, r.object_id) =
     (w.environment_id, w.library_id, s.track_id, w.object_id)
JOIN public.storage_library_namespaces n
  ON (n.id, n.environment_id) = (w.library_id, w.environment_id)
WHERE (SELECT allowed FROM access) AND j.status = 'done'
  AND s.accepted_seq > 0
  AND (s.track_id = $7::text::uuid OR t.mbid = $7::text::uuid)
  AND (w.environment_id, w.library_id) = ($4::text::uuid, $5::text::uuid)
  AND n.owner_id IS NULL AND extract(epoch FROM statement_timestamp()) < $6
  AND NOT w.quarantined AND w.deleting_at IS NULL
  AND w.retain_until > statement_timestamp() AND w.delete_until <= statement_timestamp()
  ORDER BY accepted_seq, track_id LIMIT $8
)
SELECT page.*, access.allowed FROM access LEFT JOIN page ON true
ORDER BY page.accepted_seq, page.track_id
