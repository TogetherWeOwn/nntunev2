-- Recordings of published tracks, by plays. $3 is the fewest distinct members
-- a recording needs: the HAVING keeps every smaller one inside the database.
-- $4 limit.
SELECT t.mbid::text AS mbid, count(*) AS plays
FROM eligible AS p
JOIN public.tracks t ON t.id::text = p.track_id
JOIN public.catalogue_s3_sources s ON s.track_id = t.id
WHERE t.mbid IS NOT NULL AND s.accepted_seq > 0
GROUP BY t.mbid
HAVING count(DISTINCT p.user_id) >= $3
ORDER BY plays DESC, t.mbid
LIMIT $4
