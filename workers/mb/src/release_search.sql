SELECT r.mbid::text AS mbid, r.title AS label, similarity(r.title, $1) AS score,
       r.artist_mbid::text AS artist_mbid,
       (SELECT a.name FROM mb_artist a WHERE a.mbid = r.artist_mbid) AS artist_name
FROM mb_release r
WHERE r.title % $1
ORDER BY score DESC, label ASC, r.mbid ASC
