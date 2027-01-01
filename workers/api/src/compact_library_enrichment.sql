WITH releases AS (
    SELECT r.mbid AS release_mbid, r.title AS release_title,
           r.artist_mbid::text AS artist_mbid, a.name AS artist_name
    FROM mb_pruned.mb_release_lookup($1::uuid[]) r
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true)
SELECT 'recording' AS kind, rec.mbid::text AS recording_mbid,
       coalesce(dt.title, rec.title) AS recording_title, rec.duration_ms, NULL::text AS release_mbid,
       NULL::smallint AS medium_no, NULL::smallint AS track_no,
       NULL::text AS release_title, NULL::text AS artist_mbid, NULL::text AS artist_name
FROM mb_pruned.mb_recording_lookup($2::uuid[]) rec
LEFT JOIN mb_pruned.mb_recording_display_title dt ON dt.recording_mbid = rec.mbid
UNION ALL
SELECT 'track', t.recording_mbid::text, NULL, NULL, r.release_mbid::text,
       t.medium_no, t.track_no, NULL, r.artist_mbid, r.artist_name
FROM releases r CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(r.release_mbid) t
WHERE t.recording_mbid = ANY($2::uuid[])
UNION ALL
SELECT 'release', NULL, NULL, NULL, release_mbid::text, NULL, NULL,
       release_title, artist_mbid, artist_name FROM releases
