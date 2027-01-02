//! The packed mirror's twins of the statements in `mirror.rs`.

use super::{title_key_sql, various_artists, whitespace};

macro_rules! release_group {
    ($release:literal) => {
        concat!(
            "SELECT ",
            $release,
            "::text::uuid AS mbid UNION (SELECT s.mbid
           FROM mb_pruned.mb_release_lookup(ARRAY[",
            $release,
            "::text::uuid]) target
           CROSS JOIN LATERAL mb_pruned.mb_linked_releases(target.release_group_mbid, 'group') AS s(mbid)
           ORDER BY s.mbid LIMIT 200)"
        )
    };
}

pub(super) const RECORDING_HINTS: &str = "
    SELECT rec.title, a.name AS artist_name,
           ARRAY(SELECT i.isrc FROM mb_pruned.mb_recording_isrcs(rec.mbid) AS i(isrc)
                 ORDER BY i.isrc LIMIT 20) AS isrcs,
           ARRAY(SELECT ean FROM (
               SELECT DISTINCT CASE WHEN b.barcode LIKE '0%' THEN substr(b.barcode, 2)
                                    ELSE b.barcode END AS ean, t.release_mbid = rec.release_mbid AS own
               FROM mb_pruned.mb_tracks_for_recording(rec.mbid) t
               JOIN mb_pruned.mb_release_barcode b ON b.release_mbid = t.release_mbid
           ) found ORDER BY own DESC, ean LIMIT 12) AS barcodes
    FROM mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid]) rec
    LEFT JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[rec.release_mbid]) r ON true
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true";

pub(super) const RELEASE_HINTS: &str = "
    SELECT r.title, a.name AS artist_name,
           ARRAY(SELECT i.isrc FROM mb_pruned.mb_tracks_for_release(r.mbid) t
                 CROSS JOIN LATERAL mb_pruned.mb_recording_isrcs(t.recording_mbid) AS i(isrc)
                 WHERE t.medium_no > 0 AND t.track_no > 0
                 ORDER BY t.medium_no, t.track_no, i.isrc LIMIT 6) AS isrcs,
           ARRAY(SELECT ean FROM (
               SELECT CASE WHEN b.barcode LIKE '0%' THEN substr(b.barcode, 2)
                           ELSE b.barcode END AS ean, bool_or(e.mbid = r.mbid) AS own
               FROM (SELECT r.mbid UNION
                     SELECT s.mbid
                     FROM mb_pruned.mb_linked_releases(r.release_group_mbid, 'group') AS s(mbid)) e
               JOIN mb_pruned.mb_release_barcode b ON b.release_mbid = e.mbid
               GROUP BY 1
           ) found ORDER BY own DESC, ean LIMIT 12) AS barcodes
    FROM mb_pruned.mb_release_lookup(ARRAY[$1::text::uuid]) r
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true";

pub(super) const TARGET_CARRIES: &str = "
    SELECT 1 FROM mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid]) rec
    WHERE $2 IN (SELECT mb_pruned.mb_recording_isrcs(rec.mbid)) AND abs(rec.duration_ms - $3) <= $4";

pub(super) const ISRC: &str = "
    WITH hits AS (SELECT recording_mbid FROM mb_pruned.mb_isrc_recordings(ARRAY[$1::text])
                  ORDER BY recording_mbid LIMIT $2 + 1)
    SELECT rec.mbid::text AS mbid, rec.title, rec.duration_ms, a.name AS artist_name,
           ARRAY(SELECT i.isrc FROM mb_pruned.mb_recording_isrcs(rec.mbid) AS i(isrc)
                 ORDER BY (i.isrc = $1) DESC, i.isrc LIMIT 20) AS isrcs
    FROM mb_pruned.mb_recording_lookup(ARRAY(SELECT recording_mbid FROM hits)) rec
    LEFT JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[rec.release_mbid]) r ON true
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true
    ORDER BY rec.mbid";

/// The recording IDs are a column, not a sub-query, so that the planner can open the lookup and
/// compare titles before it reads the other columns of every song.
pub(super) const ARTIST_TITLE: &str = concat!(
    "WITH artists AS MATERIALIZED (
            SELECT mbid, name FROM mb_pruned.mb_artist_like('%' || $1 || '%')
            WHERE btrim(name, '",
    whitespace!(),
    "') ILIKE $1 AND mbid <> '",
    various_artists!(),
    "'::uuid
            ORDER BY mbid LIMIT 21
        ), releases AS MATERIALIZED (
            SELECT r.mbid, a.mbid AS artist_mbid, a.name AS artist_name
            FROM artists a
            CROSS JOIN LATERAL mb_pruned.mb_linked_releases(a.mbid, 'artist') AS r(mbid)
            ORDER BY r.mbid LIMIT 1001
        ), appearances AS MATERIALIZED (
            SELECT DISTINCT t.recording_mbid, rel.artist_mbid, rel.artist_name
            FROM releases rel CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(rel.mbid) t
        ), hits AS MATERIALIZED (
            SELECT DISTINCT rec.mbid, rec.title, rec.duration_ms, t.artist_name,
                   home.artist_mbid IS DISTINCT FROM t.artist_mbid AS foreign_home
            FROM (SELECT array_agg(DISTINCT recording_mbid) AS mbids FROM appearances) wanted
            CROSS JOIN LATERAL mb_pruned.mb_recording_lookup(wanted.mbids) rec
            JOIN appearances t ON t.recording_mbid = rec.mbid
            LEFT JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[rec.release_mbid]) home ON true
            WHERE ",
    title_key_sql!("rec.title"),
    " = ",
    title_key_sql!("$2"),
    "
            ORDER BY rec.mbid, t.artist_name LIMIT $3 + 1
        )
        SELECT (SELECT count(*) FROM artists) > 20 OR (SELECT count(*) FROM releases) > 1000
               OR (SELECT count(*) FROM hits) > $3
               OR coalesce((SELECT bool_or(foreign_home) FROM hits), false) AS over,
               h.mbid::text AS mbid, h.title, h.duration_ms, h.artist_name,
               ARRAY(SELECT i.isrc FROM mb_pruned.mb_recording_isrcs(h.mbid) AS i(isrc)
                     ORDER BY coalesce(i.isrc = $4, false) DESC, i.isrc LIMIT 20) AS isrcs
        FROM (SELECT 1) one LEFT JOIN hits h ON true"
);

pub(super) const ALBUM_AT: &str = concat!(
    "WITH wanted AS (
            SELECT g.mbid FROM (",
    release_group!("$2"),
    ") g WHERE $1
            UNION ALL
            SELECT own.release_mbid
            FROM mb_pruned.mb_recording_lookup(ARRAY[$2::text::uuid]) own WHERE NOT $1
        )
        SELECT DISTINCT ON (1) CASE WHEN $1 THEN $2 ELSE r.mbid::text END AS release,
               rec.mbid::text AS recording
        FROM wanted w
        CROSS JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[w.mbid]) r
        CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(r.mbid) t
        CROSS JOIN LATERAL mb_pruned.mb_recording_lookup(ARRAY[t.recording_mbid]) rec
        WHERE ($1 OR rec.mbid = $2::text::uuid)
          AND t.medium_no = $3 AND t.track_no = $4
          AND $5 IN (SELECT mb_pruned.mb_recording_isrcs(rec.mbid))
          AND ",
    title_key_sql!("r.title"),
    " <> '' AND ",
    title_key_sql!("r.title"),
    " IN (",
    title_key_sql!("$6"),
    ", ",
    title_key_sql!("$9"),
    ")
          AND ($7::int8 IS NULL OR rec.duration_ms IS NULL OR
               abs(rec.duration_ms::bigint - $7) <= $8)
        ORDER BY 1, rec.mbid LIMIT 2"
);

macro_rules! packed_edition {
    () => {
        "edition AS (
    SELECT e.mbid, e.release_group_mbid, e.year,
           (SELECT array_agg((medium_no, track_no, recording_mbid) ORDER BY medium_no, track_no)
            FROM mb_pruned.mb_tracks_for_release(e.mbid)) AS tracks
    FROM mb_pruned.mb_release_lookup(ARRAY[$2::text::uuid]) e
)"
    };
}

macro_rules! packed_pressing {
    () => {
        "r.release_group_mbid = e.release_group_mbid AND r.year = e.year
    AND (SELECT array_agg((x.medium_no, x.track_no, x.recording_mbid) ORDER BY x.medium_no, x.track_no)
         FROM mb_pruned.mb_tracks_for_release(r.mbid) x) = e.tracks"
    };
}

pub(super) const BARCODE_AT: &str = concat!(
    "WITH ",
    packed_edition!(),
    ", carriers AS (
        SELECT r.mbid, COALESCE($1 AND (r.mbid = e.mbid OR (",
    packed_pressing!(),
    ")), false) AS pressing
        FROM mb_pruned.mb_release_barcode b
        CROSS JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[b.release_mbid]) r
        LEFT JOIN edition e ON true
        WHERE b.barcode = $5 AND EXISTS (SELECT FROM mb_cc0_refresh_state s
            WHERE (to_jsonb(s) ->> 'filled_sequence')::int8 = s.sequence)
    )
    SELECT DISTINCT ON (1) CASE WHEN c.pressing THEN $2 ELSE c.mbid::text END AS release,
           rec.mbid::text AS recording
    FROM carriers c
    CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(c.mbid) t
    CROSS JOIN LATERAL mb_pruned.mb_recording_lookup(ARRAY[t.recording_mbid]) rec
    WHERE ($1 OR rec.mbid = $2::text::uuid)
      AND t.medium_no = $3 AND t.track_no = $4
      AND EXISTS (SELECT FROM mb_pruned.mb_tracks_for_release(c.mbid) y
                  CROSS JOIN LATERAL mb_pruned.mb_recording_isrcs(y.recording_mbid))
      AND rec.duration_ms IS NOT NULL AND abs(rec.duration_ms::bigint - $6) <= $7
      AND ($8::text IS NULL
        OR NOT EXISTS (SELECT FROM mb_pruned.mb_recording_isrcs(rec.mbid))
        OR $8 IN (SELECT mb_pruned.mb_recording_isrcs(rec.mbid)))
    ORDER BY 1, rec.mbid LIMIT 2"
);

pub(super) const GROUP_BARCODE: &str = concat!(
    "WITH ", packed_edition!(), " SELECT EXISTS (
        SELECT FROM mb_pruned.mb_release_barcode b
        CROSS JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[b.release_mbid]) r
        JOIN edition e ON e.release_group_mbid = r.release_group_mbid
        WHERE b.barcode = $1 AND r.mbid <> e.mbid
          AND (NOT EXISTS (SELECT FROM mb_pruned.mb_release_barcode WHERE release_mbid = e.mbid AND barcode = $1)
               OR NOT COALESCE(", packed_pressing!(), ", false))
    ) AS known"
);

/// The files' own ISRCs name their recordings once. Asking each track of each edition for its
/// ISRCs would open a whole page every time.
pub(super) const ALBUM_FILES: &str = concat!(
    "
    WITH expected AS MATERIALIZED (
        SELECT g.mbid AS release_mbid, t.medium_no, t.track_no, t.recording_mbid
        FROM (",
    release_group!("$1"),
    ") g
        CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(g.mbid) t
        WHERE t.medium_no > 0 AND t.track_no > 0
    ), files AS MATERIALIZED (
        SELECT * FROM jsonb_to_recordset($2::text::jsonb) f(disc bigint, track bigint, isrc text)
    ), recordings AS MATERIALIZED (
        SELECT * FROM mb_pruned.mb_isrc_recordings(ARRAY(SELECT DISTINCT isrc FROM files))
    ), hits AS (
        SELECT DISTINCT e.release_mbid, e.medium_no::int8 AS disc, e.track_no::int8 AS track
        FROM expected e
        JOIN files f ON (e.medium_no, e.track_no) = (f.disc, f.track)
        JOIN recordings i ON (i.recording_mbid, i.isrc) = (e.recording_mbid, f.isrc)
        WHERE NOT EXISTS (SELECT FROM recordings o
                          WHERE o.isrc = f.isrc AND o.recording_mbid <> e.recording_mbid)
    )
    SELECT h.release_mbid::text AS release, array_agg(h.disc ORDER BY h.disc, h.track) AS discs,
           array_agg(h.track ORDER BY h.disc, h.track) AS tracks,
           h.release_mbid = $1::text::uuid AS same_edition
    FROM hits h JOIN (SELECT release_mbid, count(*) AS n FROM expected GROUP BY 1) s
      USING (release_mbid)
    GROUP BY h.release_mbid, s.n
    HAVING count(*) = s.n AND (s.n = $3 OR h.release_mbid = $1::text::uuid)
    ORDER BY s.n = $3 DESC, h.release_mbid = $1::text::uuid DESC, h.release_mbid LIMIT 1"
);

pub(super) const TRACKLIST: &str = "
    WITH rel AS (
        SELECT r.mbid, r.artist_mbid FROM mb_pruned.mb_release_lookup(ARRAY[
            CASE WHEN $1 THEN $2::text::uuid
                 ELSE (SELECT release_mbid FROM mb_pruned.mb_recording_lookup(ARRAY[$2::text::uuid])) END
        ]) r
    )
    SELECT rel.mbid::text AS release, a.name AS album_artist, t.medium_no::int8 AS disc,
           t.track_no::int8 AS track, rec.mbid::text AS recording, rec.title, rec.duration_ms,
           coalesce(/* titles:begin */(SELECT t.title FROM mb_cc0_refresh_state s
             WHERE s.singleton AND s.titles_sequence = s.sequence), /* titles:end */NULL) AS printed
    FROM rel CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(rel.mbid) t
    CROSS JOIN LATERAL mb_pruned.mb_recording_lookup(ARRAY[t.recording_mbid]) rec
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[rel.artist_mbid]) a ON true
    WHERE t.medium_no > 0 AND t.track_no > 0
      AND ($3 OR NOT EXISTS (SELECT FROM mb_pruned.mb_tracks_for_release(rel.mbid) x
                      CROSS JOIN LATERAL mb_pruned.mb_recording_isrcs(x.recording_mbid)))
    ORDER BY t.medium_no, t.track_no, rec.mbid LIMIT 201";

pub(super) const ALBUM_POSITIONS: &str = "
    SELECT t.medium_no::int8 AS disc, t.track_no::int8 AS track
    FROM mb_pruned.mb_tracks_for_release($1::text::uuid) t
    WHERE t.medium_no > 0 AND t.track_no > 0
    ORDER BY 1, 2 LIMIT 201";

pub(super) const ELSEWHERE: &str = "
    SELECT DISTINCT ON (rec.mbid) t.medium_no::int8 AS disc,
           t.track_no::int8 AS track, rec.mbid::text AS recording, rec.title, rec.duration_ms, NULL AS printed
    FROM mb_pruned.mb_release_lookup(ARRAY[$1::text::uuid]) r
    CROSS JOIN LATERAL mb_pruned.mb_linked_releases(r.release_group_mbid, 'group') AS s(release_mbid)
    CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(s.release_mbid) t
    CROSS JOIN LATERAL mb_pruned.mb_recording_lookup(ARRAY[t.recording_mbid]) rec
    WHERE s.release_mbid <> r.mbid AND t.medium_no > 0 AND t.track_no > 0
      AND NOT EXISTS (SELECT FROM mb_pruned.mb_tracks_for_release(r.mbid) o
                      WHERE o.recording_mbid = t.recording_mbid)
    ORDER BY rec.mbid, s.release_mbid, t.medium_no, t.track_no LIMIT 201";

pub(super) const MISNAMED: &str = "
    SELECT c.n AS n
    FROM unnest($1::text[], $2::text[], $3::text[]) WITH ORDINALITY AS c(claim, code, of, n)
    WHERE CASE c.claim
        WHEN 'isrc' THEN EXISTS (SELECT FROM mb_pruned.mb_isrc_recordings(ARRAY[c.code]))
            AND c.code NOT IN (SELECT mb_pruned.mb_recording_isrcs(c.of::uuid))
        ELSE (EXISTS (SELECT FROM mb_pruned.mb_release_barcode b WHERE b.release_mbid = c.of::uuid)
            OR EXISTS (SELECT FROM mb_pruned.mb_release_barcode b WHERE b.barcode = c.code))
            AND NOT EXISTS (SELECT FROM mb_pruned.mb_release_barcode b
                WHERE b.release_mbid = c.of::uuid AND b.barcode = c.code)
    END";

#[cfg(any(
    all(target_arch = "wasm32", feature = "encrypted-upload-caller"),
    all(test, feature = "postgres-tests")
))]
pub(super) const OCCURRENCE: &str = "
    WITH wanted AS (
        SELECT $2::text::uuid AS mbid WHERE $2 IS NOT NULL
        UNION ALL
        SELECT own.release_mbid
        FROM mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid]) own WHERE $2 IS NULL
    )
    SELECT rel.mbid::text, rec.mbid::text, t.medium_no::int4, t.track_no::int4,
           rec.title, a.name AS album_artist, rel.title
    FROM wanted w
    CROSS JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[w.mbid]) rel
    CROSS JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[rel.artist_mbid]) a
    CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(rel.mbid) t
    CROSS JOIN LATERAL mb_pruned.mb_recording_lookup(ARRAY[t.recording_mbid]) rec
    WHERE t.medium_no > 0 AND t.track_no > 0
      AND (rec.mbid = $1::text::uuid OR ($1 IS NULL AND $2 IS NOT NULL AND ($5::text IS NOT NULL
           OR NOT EXISTS (SELECT FROM mb_pruned.mb_recording_isrcs(rec.mbid)))))
      AND ($2 IS NULL OR (t.medium_no = $3 AND t.track_no = $4))
      AND ($5::text IS NULL OR $5 IN (SELECT mb_pruned.mb_recording_isrcs(rec.mbid))
           OR ($2 IS NOT NULL AND NOT EXISTS (SELECT FROM mb_pruned.mb_recording_isrcs(rec.mbid))
              AND NOT EXISTS (SELECT FROM mb_pruned.mb_isrc_recordings(ARRAY[$5::text]))))
    LIMIT 2";
