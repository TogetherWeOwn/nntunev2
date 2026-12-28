-- The caller holds the exact authorized reservation row lock and has freshly
-- reloaded authority. Idle or absolute expiry cannot be revived by abort.
WITH observed AS MATERIALIZED (SELECT clock_timestamp() AS ts), terminated AS (
    UPDATE public.ingest_session_reservations s
    SET terminal_reason = 'aborted', terminal_at = o.ts,
        write_lease_id = NULL, write_lease_generation = NULL
    FROM observed o
    WHERE s.id = $1::text::uuid AND s.terminal_reason IS NULL
      AND o.ts < LEAST(s.idle_deadline, s.absolute_deadline, to_timestamp($2::bigint::double precision))
    RETURNING s.id, s.terminal_at, LEAST(s.idle_deadline, s.absolute_deadline) AS expires_at
), cleanup AS (
    INSERT INTO public.ingest_session_cleanup_intents (session_id, kind, due_at)
    SELECT id, 'terminal_reconcile', terminal_at FROM terminated
), released AS (
    -- The tombstone already bars this session from publishing. Its digest hold
    -- would only refuse the next upload of the same file until the hour is over.
    UPDATE public.storage_digest_reservations r
    SET expires_at = clock_timestamp()
    FROM terminated t JOIN public.storage_plaintext_digest_claim_intents c ON c.object_id = t.id
    WHERE (r.environment_id, r.library_id, r.plaintext_sha256, r.plaintext_bytes)
        = (c.environment_id, c.library_id, c.plaintext_sha256, c.plaintext_bytes)
      AND r.object_id = t.id AND r.expires_at > clock_timestamp()
)
SELECT 'aborted'::text, expires_at FROM terminated
UNION ALL
SELECT 'aborted'::text, LEAST(s.idle_deadline, s.absolute_deadline)
FROM public.ingest_session_reservations s CROSS JOIN observed o
WHERE s.id = $1::text::uuid AND s.terminal_reason = 'aborted'
  AND o.ts < to_timestamp($2::bigint::double precision);
