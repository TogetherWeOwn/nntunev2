-- $1 artists, $2 current year, $3 wanted types, $4 and $5 the (year, release
-- group) the page follows (32767 and the nil uuid for the first page), $6 limit,
-- $7 the oldest year the feed shows.
-- A group's date is its earliest release by these artists, never after $2: the
-- mirror holds announced releases years ahead. `min(r.year)` is the one date
-- expression; PARITY-MB-DATA's full date replaces it. The floor is on that
-- date, not on the rows: a reissue must not date its album to the reissue year.
SELECT g.mbid::text AS mbid, g.name AS title, g."type" AS type, h.year,
       g.artist_mbid::text AS artist_mbid, a.name AS artist,
       (SELECT e.mbid::text FROM mb_release e WHERE e.release_group_mbid = g.mbid
        ORDER BY e.year ASC NULLS LAST, e.mbid ASC LIMIT 1) AS release_mbid
FROM (SELECT r.release_group_mbid AS gid, min(r.year) AS year FROM mb_release r
      WHERE r.artist_mbid = ANY($1::text[]::uuid[]) AND r.release_group_mbid IS NOT NULL
        AND r.year <= $2
      GROUP BY r.release_group_mbid
      HAVING min(r.year) >= $7
         AND (min(r.year) < $4
              OR (min(r.year) = $4 AND r.release_group_mbid > $5::text::uuid))) h
JOIN mb_release_group g ON g.mbid = h.gid AND g."type" = ANY($3::text[])
LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid
ORDER BY h.year DESC, g.mbid ASC
LIMIT $6
