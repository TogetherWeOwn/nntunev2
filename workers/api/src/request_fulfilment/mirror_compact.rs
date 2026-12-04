use super::{TITLE_KEY, VARIOUS_ARTISTS, WHITESPACE};

pub(super) const RECORDING_HINTS: &str = "
    SELECT rec.title, a.name AS artist_name,
           ARRAY(SELECT i.isrc FROM mb_pruned.mb_recording_isrcs(rec.mbid) AS i(isrc)
                 ORDER BY i.isrc LIMIT 20) AS isrcs
    FROM mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid]) rec
    LEFT JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[rec.release_mbid]) r ON true
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true";

pub(super) const RELEASE_HINTS: &str = "
    SELECT r.title, a.name AS artist_name, ARRAY(
        SELECT i.isrc FROM mb_pruned.mb_tracks_for_release(r.mbid) t
        CROSS JOIN LATERAL mb_pruned.mb_recording_isrcs(t.recording_mbid) AS i(isrc)
        WHERE t.medium_no > 0 AND t.track_no > 0
        ORDER BY t.medium_no, t.track_no, i.isrc LIMIT 6
    ) AS isrcs
    FROM mb_pruned.mb_release_lookup(ARRAY[$1::text::uuid]) r
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true";

pub(super) const ISRC: &str = "
    WITH hits AS (SELECT recording_mbid
                  FROM mb_pruned.mb_isrc_recordings(ARRAY[$1::text])
                  ORDER BY recording_mbid LIMIT $2 + 1)
    SELECT rec.mbid::text, rec.title, rec.duration_ms, a.name AS artist_name,
           ARRAY(SELECT i.isrc FROM mb_pruned.mb_recording_isrcs(rec.mbid) AS i(isrc)
                 ORDER BY (i.isrc = $1) DESC, i.isrc LIMIT 20) AS isrcs
    FROM mb_pruned.mb_recording_lookup(ARRAY(SELECT recording_mbid FROM hits)) rec
    LEFT JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[rec.release_mbid]) r ON true
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true
    ORDER BY rec.mbid";

pub(super) fn artist_title() -> String {
    let rec_key = TITLE_KEY.replace("{}", "rec.title");
    let source_key = TITLE_KEY.replace("{}", "$2");
    format!(
        "WITH artists AS MATERIALIZED (
            SELECT mbid, name FROM mb_pruned.mb_artist_like('%' || $1 || '%')
            WHERE btrim(name, '{WHITESPACE}') ILIKE $1 AND mbid <> '{VARIOUS_ARTISTS}'::uuid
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
            FROM appearances t
            JOIN mb_pruned.mb_recording_lookup(ARRAY(SELECT DISTINCT recording_mbid FROM appearances)) rec
              ON rec.mbid = t.recording_mbid
            LEFT JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[rec.release_mbid]) home ON true
            WHERE {rec_key} = {source_key}
            ORDER BY rec.mbid, t.artist_name LIMIT $3 + 1
        )
        SELECT (SELECT count(*) FROM artists) > 20 OR (SELECT count(*) FROM releases) > 1000
               OR (SELECT count(*) FROM hits) > $3
               OR coalesce((SELECT bool_or(foreign_home) FROM hits), false) AS over,
               h.mbid::text, h.title, h.duration_ms, h.artist_name,
               ARRAY(SELECT i.isrc FROM mb_pruned.mb_recording_isrcs(h.mbid) AS i(isrc)
                     ORDER BY coalesce(i.isrc = $4, false) DESC, i.isrc LIMIT 20) AS isrcs
        FROM (SELECT 1) one LEFT JOIN hits h ON true"
    )
}

pub(super) const ALBUM_AT: &str = "
    WITH wanted_release AS (
        SELECT $2::text::uuid AS mbid WHERE $1
        UNION ALL
        SELECT release_mbid FROM mb_pruned.mb_recording_lookup(ARRAY[$2::text::uuid]) WHERE NOT $1
    )
    SELECT r.mbid::text AS release, rec.mbid::text AS recording
    FROM wanted_release w
    CROSS JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[w.mbid]) r
    CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(r.mbid) t
    CROSS JOIN LATERAL mb_pruned.mb_recording_lookup(ARRAY[t.recording_mbid]) rec
    WHERE ($1 OR rec.mbid = $2::text::uuid)
      AND t.medium_no = $3 AND t.track_no = $4
      AND lower(btrim(r.title)) = lower(btrim($6))
      AND ($7::int8 IS NULL OR rec.duration_ms IS NULL OR abs(rec.duration_ms::bigint - $7) <= $8)
      AND $5 = ANY(ARRAY(SELECT mb_pruned.mb_recording_isrcs(rec.mbid)))
    LIMIT 2";

pub(super) const ALBUM_FILES_MATCH: &str = "
    WITH expected AS MATERIALIZED (
        SELECT medium_no, track_no, recording_mbid
        FROM mb_pruned.mb_tracks_for_release($1::text::uuid)
        WHERE medium_no > 0 AND track_no > 0
    )
    SELECT $3 > 0 AND (SELECT count(*) FROM expected) = $3
           AND count(DISTINCT (e.medium_no, e.track_no)) = $3 AS matches
    FROM expected e
    JOIN jsonb_to_recordset($2::text::jsonb) f(disc bigint, track bigint, isrc text)
      ON (e.medium_no, e.track_no) = (f.disc, f.track)
    WHERE f.isrc = ANY(ARRAY(SELECT mb_pruned.mb_recording_isrcs(e.recording_mbid)))";

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(super) const FULFILMENT_TAGS: &str = "
    WITH wanted_release AS (
        SELECT $2::text::uuid AS mbid WHERE $2 IS NOT NULL
        UNION ALL
        SELECT release_mbid FROM mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid]) WHERE $2 IS NULL
    )
    SELECT r.mbid::text, rec.mbid::text, t.medium_no::int4, t.track_no::int4,
           rec.title, a.name, r.title
    FROM wanted_release w
    CROSS JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[w.mbid]) r
    CROSS JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a
    CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(r.mbid) t
    CROSS JOIN LATERAL mb_pruned.mb_recording_lookup(ARRAY[t.recording_mbid]) rec
    WHERE t.medium_no > 0 AND t.track_no > 0
      AND (rec.mbid = $1::text::uuid OR ($1 IS NULL AND $2 IS NOT NULL AND $5 IS NOT NULL))
      AND ($2 IS NULL OR (t.medium_no = $3 AND t.track_no = $4))
      AND ($5::text IS NULL OR $5 = ANY(ARRAY(SELECT mb_pruned.mb_recording_isrcs(rec.mbid))))
    LIMIT 2";
