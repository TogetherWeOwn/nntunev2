SELECT r.mbid::text AS release_mbid, r.title AS release_title,
       r.artist_mbid::text AS artist_mbid, a.name AS artist_name
FROM mb_release r LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid
WHERE r.mbid = ANY($1::uuid[])
