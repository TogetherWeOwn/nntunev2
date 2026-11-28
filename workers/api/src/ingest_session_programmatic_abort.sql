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
)
SELECT 'aborted'::text, expires_at FROM terminated
UNION ALL
SELECT 'aborted'::text, LEAST(s.idle_deadline, s.absolute_deadline)
FROM public.ingest_session_reservations s CROSS JOIN observed o
WHERE s.id = $1::text::uuid AND s.terminal_reason = 'aborted'
  AND o.ts < to_timestamp($2::bigint::double precision);
