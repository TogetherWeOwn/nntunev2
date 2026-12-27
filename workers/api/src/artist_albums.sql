WITH releases AS (
    SELECT r.release_group_mbid AS gid, r.mbid, r.title, r.year, i.release_date, i.country,
           g.name, g.artist_mbid, g.type, gi.first_release_date,
           COALESCE(gi.secondary_types & 1 <> 0, false) AS compilation,
           COALESCE(gi.secondary_types & 32 <> 0, false) AS live,
           CASE WHEN lower(r.title) <> lower(g.name)
                     AND r.title ~* '\m(deluxe|anniversary|expanded|bonus edition|tour edition)\M'
                THEN lower(r.title) END AS variant,
           b.release_mbid IS NOT NULL AS barcoded,
           -- MusicBrainz uses a shared [no label] entry for self-releases.
           EXISTS (SELECT FROM mb_release_label l WHERE l.release_mbid = r.mbid
                   AND l.label_mbid <> '157afde4-4bf5-4039-8ad2-5a15acc85176') AS labelled,
           min(r.year) OVER (PARTITION BY g.mbid) AS first_year
    FROM mb_release r
    JOIN mb_release_group g ON g.mbid = r.release_group_mbid
    LEFT JOIN mb_release_group_info gi ON gi.release_group_mbid = g.mbid
    LEFT JOIN mb_release_info i ON i.release_mbid = r.mbid
    LEFT JOIN mb_release_barcode b ON b.release_mbid = r.mbid
    WHERE r.artist_mbid = $1::text::uuid
      AND ($2::text[] IS NOT NULL
           OR (g.type IN ('Album', 'EP', 'Single')
               AND COALESCE(gi.secondary_types, 0) & (4 | 8 | 16 | 512 | 1024 | 2048) = 0))
),
distribution AS (
    SELECT gid, bool_or(barcoded) AS barcoded, count(DISTINCT country) AS territories,
           count(*) AS pressings,
           bool_or(country = 'XW' AND (barcoded OR labelled)) AS worldwide
    FROM releases GROUP BY gid
),
-- Every release scans these rows, and the caller's library can be far larger than
-- what they hold by this artist, so narrow it once.
held AS MATERIALIZED (
    SELECT p.recording::uuid AS recording_mbid, p.source::uuid AS source, p.medium_no, p.track_no
    FROM unnest($2::text[], $3::text[], $4::smallint[], $5::smallint[]) AS p(recording, source, medium_no, track_no)
    WHERE (p.source IS NULL OR p.source::uuid IN (SELECT mbid FROM releases))
      AND EXISTS (SELECT FROM mb_track t JOIN releases r ON r.mbid = t.release_mbid
                  WHERE t.recording_mbid = p.recording::uuid)
),
cards AS (
    SELECT DISTINCT ON (r.gid, r.variant) r.*,
           CASE WHEN r.variant IS NULL AND NOT live THEN first_release_date ELSE release_date END AS issued
    FROM releases r JOIN distribution d USING (gid)
    -- The archive screen guesses which releases are official. It never hides one
    -- the caller can play.
    WHERE CASE WHEN $2::text[] IS NULL
          THEN EXISTS (SELECT FROM mb_track t WHERE t.release_mbid = r.mbid)
               AND (r.variant IS NULL OR r.barcoded OR r.labelled)
               AND ((d.worldwide AND (NOT live OR d.barcoded OR d.pressings > 1))
                    OR (d.barcoded AND d.territories >= 2)
                    OR (NOT EXISTS (SELECT FROM distribution WHERE worldwide)
                        AND (d.barcoded OR (NOT live AND NOT compilation)))
                    OR EXISTS (SELECT FROM mb_track t JOIN mb_recording_isrc i USING (recording_mbid)
                               WHERE t.release_mbid = r.mbid))
          -- The album page's rule (`Playable::exact`): a release plays only copies published
          -- under it, and a song it repeats only at the copy's own disc and track.
          ELSE EXISTS (SELECT FROM mb_track t JOIN held p USING (recording_mbid)
                       WHERE t.release_mbid = r.mbid
                         AND (p.source IS NULL OR p.source = r.mbid)
                         AND (p.medium_no IS NULL OR p.track_no IS NULL
                              OR (p.medium_no = t.medium_no AND p.track_no = t.track_no)
                              OR NOT EXISTS (SELECT FROM mb_track o
                                             WHERE o.release_mbid = r.mbid AND o.recording_mbid = t.recording_mbid
                                               AND (o.medium_no, o.track_no) <> (t.medium_no, t.track_no))))
          END
    ORDER BY r.gid, r.variant, (r.live AND r.barcoded) DESC, r.year, r.release_date, r.barcoded DESC, r.mbid
),
kept AS (
    SELECT * FROM cards
    ORDER BY (type IS NOT DISTINCT FROM 'Album' AND NOT live AND NOT compilation AND variant IS NULL) DESC,
             year DESC NULLS LAST, issued DESC NULLS LAST, name, mbid
    -- What the caller can play is already bounded by their library.
    LIMIT CASE WHEN $2::text[] IS NULL THEN 500 END
)
SELECT k.gid::text AS mbid, CASE WHEN k.variant IS NULL THEN k.name ELSE k.title END AS title,
       CASE WHEN k.compilation OR (k.live AND k.name ~ '^[0-9]{4}[-.‐‑–][0-9]{2}[-.‐‑–][0-9]{2}')
            THEN 'Compilation' ELSE k.type END AS type,
       k.year, k.artist_mbid::text AS artist_mbid, a.name AS artist, k.mbid::text AS release_mbid,
       (SELECT count(*)::int FROM mb_track t WHERE t.release_mbid = k.mbid) AS track_count,
       k.variant IS NOT NULL AND COALESCE(k.year > k.first_year, false) AS reissue, k.variant IS NULL AS original,
       to_char(k.issued, 'YYYY-MM-DD') AS issued
FROM kept k LEFT JOIN mb_artist a ON a.mbid = k.artist_mbid
ORDER BY k.year DESC NULLS LAST, k.issued DESC NULLS LAST, title, k.mbid
