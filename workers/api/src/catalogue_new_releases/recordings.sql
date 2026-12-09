-- $1 release groups. Up to 50 recordings from each group's three earliest
-- editions: what decides whether the group is playable, in one read.
SELECT c.gid AS mbid, t.recording AS recording
FROM unnest($1::text[]) AS c(gid)
CROSS JOIN LATERAL (
    SELECT DISTINCT tr.recording_mbid::text AS recording FROM mb_track tr
    WHERE tr.release_mbid IN (SELECT e.mbid FROM mb_release e
                              WHERE e.release_group_mbid = c.gid::uuid
                              ORDER BY e.year ASC NULLS LAST, e.mbid ASC LIMIT 3)
    LIMIT 50) t
