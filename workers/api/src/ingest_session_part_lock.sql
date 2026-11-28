-- $1..$4: trusted environment, library, principal, and session ID.
-- Lock the same session row as abort, expiry, and completion. Programmatic
-- reservations own the object intent with the same ID as the session.
WITH locked AS MATERIALIZED (
    SELECT s.idle_deadline, s.absolute_deadline, s.terminal_reason, i.envelope_bytes
    FROM public.ingest_session_reservations s
    JOIN public.storage_library_namespaces l ON l.id = s.library_id
    JOIN public.storage_object_intents i
      ON i.object_id = s.id AND i.library_id = s.library_id AND i.environment_id = l.environment_id
    WHERE l.environment_id = $1::text::uuid AND l.id = $2::text::uuid
      AND s.principal_id = $3 AND s.id = $4::text::uuid
    FOR UPDATE OF s
)
SELECT envelope_bytes, terminal_reason IS NULL AND
       clock_timestamp() < LEAST(idle_deadline, absolute_deadline) AS active
FROM locked;
