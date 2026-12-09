-- MusicBrainz releases of published tracks, by plays, with the recordings
-- played (which the caller's playable check reads). $3 and $4 as tracks.sql.
SELECT t.release_id::text AS release_mbid, count(*) AS plays,
       array_agg(DISTINCT t.mbid::text) AS recordings
FROM eligible AS p
JOIN public.tracks t ON t.id::text = p.track_id
JOIN public.catalogue_s3_sources s ON s.track_id = t.id
WHERE t.mbid IS NOT NULL AND s.accepted_seq > 0
GROUP BY t.release_id
HAVING count(DISTINCT p.user_id) >= $3
ORDER BY plays DESC, t.release_id
LIMIT $4
