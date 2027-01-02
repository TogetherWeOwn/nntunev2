SELECT recording_mbid::text AS recording, artist_mbid::text AS mbid,
       credited_name AS name, join_phrase
FROM mb_pruned.mb_recording_credit
WHERE recording_mbid = ANY($1::text[]::uuid[])
ORDER BY recording_mbid, position
