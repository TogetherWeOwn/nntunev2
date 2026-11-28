-- The caller holds the session row lock. Evaluate both deadlines freshly;
-- a lost auth read or slow transaction cannot revive an expired session.
WITH observed AS MATERIALIZED (SELECT clock_timestamp() AS ts), renewed AS (
    UPDATE public.ingest_session_reservations s
    SET idle_deadline = LEAST(s.absolute_deadline, o.ts + interval '60 minutes')
    FROM observed o
    WHERE s.id = $1::text::uuid AND $2 AND s.terminal_reason IS NULL
      AND o.ts < LEAST(s.idle_deadline, s.absolute_deadline, to_timestamp($3::bigint::double precision))
    RETURNING s.idle_deadline
)
SELECT floor(extract(epoch FROM LEAST(idle_deadline, to_timestamp($3::bigint::double precision))))::bigint
FROM renewed
UNION ALL
SELECT floor(extract(epoch FROM LEAST(s.idle_deadline, to_timestamp($3::bigint::double precision))))::bigint
FROM public.ingest_session_reservations s CROSS JOIN observed o
WHERE s.id = $1::text::uuid AND NOT $2 AND s.terminal_reason IS NULL
  AND o.ts < LEAST(s.idle_deadline, to_timestamp($3::bigint::double precision));
