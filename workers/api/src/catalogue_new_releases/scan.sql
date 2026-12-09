-- $1 year, $2 the last release group already scanned (nil uuid for none), $3 limit.
-- Release groups with a release in the year, in `mb_release_year_group_idx`
-- (0100) order, which is the feed's tiebreak. The cast stays outside the subquery:
-- inside it, the whole year would be sorted as text (8 s instead of 150 ms).
SELECT c.gid::text AS mbid
FROM (SELECT DISTINCT release_group_mbid AS gid FROM mb_release
      WHERE year = $1 AND release_group_mbid IS NOT NULL
        AND release_group_mbid > $2::text::uuid
      ORDER BY 1 LIMIT $3) c
ORDER BY c.gid
