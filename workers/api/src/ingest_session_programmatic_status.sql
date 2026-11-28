SELECT COALESCE(s.terminal_reason, CASE
           WHEN clock_timestamp() >= LEAST(s.idle_deadline, s.absolute_deadline) THEN 'expired'
           ELSE 'active'
       END), LEAST(s.idle_deadline, s.absolute_deadline)
FROM public.ingest_session_reservations s
JOIN public.storage_library_namespaces l ON l.id = s.library_id
JOIN public.storage_object_intents i
  ON i.object_id = s.id AND i.library_id = s.library_id AND i.environment_id = l.environment_id
WHERE l.environment_id = $1::text::uuid AND s.library_id = $2::text::uuid
  AND s.principal_id = $3 AND s.id = $4::text::uuid;
