-- $1 year, $2 scanned release groups, $3 wanted types, $4 limit.
-- A group is new in $1 when none of its releases is older: the reissue of an
-- old album does not belong in the feed. `year` is the one date the mirror
-- has until PARITY-MB-DATA adds full dates.
SELECT g.mbid::text AS mbid, g.name AS title, g."type" AS type, $1::int2 AS year,
       g.artist_mbid::text AS artist_mbid, a.name AS artist,
       (SELECT e.mbid::text FROM mb_release e WHERE e.release_group_mbid = g.mbid
        ORDER BY e.year ASC NULLS LAST, e.mbid ASC LIMIT 1) AS release_mbid
FROM unnest($2::text[]) AS c(gid)
JOIN mb_release_group g ON g.mbid = c.gid::uuid AND g."type" = ANY($3::text[])
LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid
WHERE NOT EXISTS (SELECT 1 FROM mb_release r WHERE r.release_group_mbid = g.mbid AND r.year < $1)
ORDER BY g.mbid
LIMIT $4
