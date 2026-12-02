-- Match the confirmed permit and lock its reservation before changing the
-- claim. Every exit without confirmed settlement leaves the permit occupied.
WITH admitted AS MATERIALIZED (
    SELECT s.id
    FROM public.ingest_session_reservations s
    JOIN public.ingest_session_completion_claims c ON c.session_id = s.id
    WHERE s.id = $1::text::uuid AND c.request_sha256 = $2 AND c.map_id = $3::text::uuid
      AND c.verification_state = 'reserved'
    FOR UPDATE OF s
), settled AS (
    UPDATE public.ingest_session_completion_claims c
    SET verification_state = CASE WHEN $5 THEN 'quarantined' ELSE 'available' END
    FROM admitted a WHERE c.session_id = a.id AND c.verification_state = 'reserved'
    RETURNING c.session_id
), observed AS MATERIALIZED (
    SELECT session_id, clock_timestamp() AS ts FROM settled WHERE $4 OR $5
), terminal AS (
    UPDATE public.ingest_session_reservations s
    SET terminal_reason = CASE
            WHEN o.ts >= LEAST(s.idle_deadline, s.absolute_deadline) THEN 'expired'
            ELSE 'aborted'
        END,
        terminal_at = o.ts,
        write_lease_id = NULL, write_lease_generation = NULL
    FROM observed o
    WHERE s.id = o.session_id AND s.terminal_reason IS NULL
    RETURNING s.id, s.terminal_at
), cleanup AS (
    INSERT INTO public.ingest_session_cleanup_intents (session_id, kind, due_at)
    SELECT id, 'terminal_reconcile', terminal_at FROM terminal
)
SELECT EXISTS (SELECT FROM settled);
