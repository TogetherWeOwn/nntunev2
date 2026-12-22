-- Tracks whose current source was accepted since $1, by shown plays, then
-- newest. Plays show only for a recording with $3 distinct members, and the
-- order uses that shown number, so it says nothing about a smaller crowd.
-- $4 limit. A source takes its job's `accepted_seq`, unique in ingest_jobs, so
-- the join needs no `source_job_id`, which not every app role may read.
SELECT t.mbid::text AS mbid,
       CASE WHEN count(DISTINCT p.user_id) >= $3 THEN count(p.user_id) ELSE 0 END AS plays
FROM public.catalogue_s3_sources s
JOIN public.ingest_jobs j ON j.accepted_seq = s.accepted_seq
JOIN public.tracks t ON t.id = s.track_id
LEFT JOIN eligible p ON p.track_id = t.id::text
WHERE s.accepted_seq > 0 AND j.status = 'done' AND j.accepted_at >= $1
  AND t.mbid IS NOT NULL
GROUP BY t.mbid
ORDER BY plays DESC, max(j.accepted_at) DESC, t.mbid
LIMIT $4
