use crate::catalogue::{display_title, track_title, TrackTitles};

macro_rules! packed_display_title_join {
    () => {
        " LEFT JOIN mb_pruned.mb_recording_display_title dt ON dt.recording_mbid = rec.mbid"
    };
}

pub(crate) use packed_display_title_join;

// `to_regclass` would raise for a reader without USAGE on `mb_pruned`, which is every
// reader until the marker exists.
pub(crate) const LAYOUT: &str = "
    SELECT EXISTS (
        SELECT FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = 'mb_pruned' AND c.relname = 'mb_cutover_active' AND c.relkind = 'r'
    )";

/// The packed form of `RECORDING_ARTIST_JOIN`, in two parts. This CTE names a performer for each
/// `$recording` in `$rows` whose release `r` credits Various Artists or nobody. It is a set, not a
/// lookup per row, so the planner prices only those recordings and JIT stays off.
macro_rules! performers {
    ($recording:literal, $rows:literal) => {
        concat!(
            "performers AS MATERIALIZED (
        SELECT u.recording_mbid, p.artist_mbid
        FROM (SELECT DISTINCT ",
            $recording,
            " AS recording_mbid FROM ",
            $rows,
            "
              WHERE r.artist_mbid IS NULL OR r.artist_mbid = '89ad4ac3-39f7-470e-963a-56509c546377') u
        CROSS JOIN LATERAL (
            SELECT s.artist_mbid FROM (
                SELECT tr.artist_mbid, tr.year, coalesce(tr.release_group_mbid, tr.mbid) AS grp
                FROM mb_pruned.mb_tracks_for_recording(u.recording_mbid) ot
                CROSS JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[ot.release_mbid]) tr
                WHERE tr.artist_mbid <> '89ad4ac3-39f7-470e-963a-56509c546377'
            ) s
            GROUP BY s.artist_mbid HAVING count(DISTINCT s.grp) > 1
            ORDER BY count(DISTINCT s.grp) DESC, min(s.year) NULLS LAST, s.artist_mbid LIMIT 1
        ) p
    )"
        )
    };
}
/// The other part: the artist `a` to credit for `$recording` on release `r`.
macro_rules! performer_join {
    ($recording:literal) => {
        concat!(
            "
    LEFT JOIN performers p ON p.recording_mbid = ",
            $recording,
            "
         AND (r.artist_mbid IS NULL OR r.artist_mbid = '89ad4ac3-39f7-470e-963a-56509c546377')
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(
        ARRAY[coalesce(p.artist_mbid, r.artist_mbid)]) a ON true"
        )
    };
}
pub(crate) use {performer_join, performers};

pub(crate) const LIBRARY_ENRICHMENT: &str = concat!(
    "
    WITH releases AS (
        SELECT r.mbid AS release_mbid, r.title AS release_title,
               r.artist_mbid, a.name AS artist_name
        FROM mb_pruned.mb_release_lookup($1::uuid[]) r
        LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true),
    tracks AS MATERIALIZED (
        SELECT r.release_mbid, t.recording_mbid, t.medium_no, t.track_no, r.artist_mbid
        FROM releases r CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(r.release_mbid) t
        WHERE t.recording_mbid = ANY($2::uuid[])),
    ",
    performers!("r.recording_mbid", "tracks r"),
    "
    SELECT 'recording' AS kind, rec.mbid::text AS recording_mbid,
           ",
    display_title!(),
    " AS recording_title, rec.duration_ms, NULL::text AS release_mbid,
           NULL::smallint AS medium_no, NULL::smallint AS track_no,
           NULL::text AS release_title, NULL::text AS artist_mbid, NULL::text AS artist_name
    FROM mb_pruned.mb_recording_lookup($2::uuid[]) rec",
    packed_display_title_join!(),
    "
    UNION ALL
    SELECT 'track', r.recording_mbid::text, NULL, NULL, r.release_mbid::text,
           r.medium_no, r.track_no, NULL, a.mbid::text, a.name
    FROM tracks r",
    performer_join!("r.recording_mbid"),
    "
    UNION ALL
    SELECT 'release', NULL, NULL, NULL, release_mbid::text, NULL, NULL,
           release_title, artist_mbid::text, artist_name FROM releases"
);

pub(crate) const LIBRARY_RELEASES: &str = concat!(
    "
    WITH releases AS MATERIALIZED (
        SELECT mbid, title, artist_mbid FROM mb_pruned.mb_release_lookup($1::uuid[])),
    tracks AS MATERIALIZED (
        SELECT r.mbid AS release_mbid, t.recording_mbid, r.artist_mbid
        FROM releases r CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(r.mbid) t
        WHERE r.artist_mbid = '89ad4ac3-39f7-470e-963a-56509c546377'),
    ",
    performers!("r.recording_mbid", "tracks r"),
    "
    SELECT r.mbid::text AS release_mbid, r.title AS release_title,
           r.artist_mbid::text, a.name AS artist_name,
           (SELECT json_agg(json_build_array(t.recording_mbid, p.artist_mbid, pa.name))::text
            FROM tracks t JOIN performers p USING (recording_mbid)
            CROSS JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[p.artist_mbid]) pa
            WHERE t.release_mbid = r.mbid) AS performers
    FROM releases r
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true"
);

pub(crate) const ARTISTS: &str = "
    SELECT mbid::text, name, sort_name, type, country::text
    FROM mb_pruned.mb_artist_lookup(ARRAY(
        SELECT DISTINCT artist_mbid FROM mb_pruned.mb_release_lookup($1::uuid[])
    ))
    ORDER BY mbid LIMIT $2";

pub(crate) const RECORDING_DURATION: &str = "
    SELECT duration_ms AS mb_duration_ms
    FROM mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid])";

pub(crate) const RELEASES_WITH_GROUP: &str = "
    SELECT r.mbid::text, r.title, r.release_type, r.year,
           r.artist_mbid::text, a.name AS artist_name, r.release_group_mbid::text
    FROM mb_pruned.mb_release_lookup($1::uuid[]) r
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true
    ORDER BY r.mbid LIMIT $2";

pub(crate) const RELEASE: &str = "
    SELECT r.mbid::text, r.title, to_jsonb(r) ->> 'disambiguation' AS disambiguation, r.release_type, r.year,
           r.artist_mbid::text, a.name AS artist_name, r.release_group_mbid::text
    FROM mb_pruned.mb_release_lookup(ARRAY[$1::text::uuid]) r
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true";

const RELEASE_TRACKS: &str = concat!(
    "
    WITH tracks AS MATERIALIZED (
        SELECT recording_mbid, medium_no, track_no, title,
               count(*) OVER () <= $2 AS complete_listing,
               count(*) OVER (PARTITION BY recording_mbid) = 1 AS unique_on_release
        FROM mb_pruned.mb_tracks_for_release($1::text::uuid)
        ORDER BY medium_no, track_no, recording_mbid LIMIT $2
    ), releases AS MATERIALIZED (
        SELECT artist_mbid FROM mb_pruned.mb_release_lookup(ARRAY[$1::text::uuid])
    ), ",
    performers!("t.recording_mbid", "tracks t LEFT JOIN releases r ON true"),
    "
    SELECT t.recording_mbid::text, ",
    track_title!(),
    " AS title, rec.duration_ms, t.medium_no, t.track_no, t.complete_listing, t.unique_on_release,
           a.mbid::text AS artist_mbid, a.name AS artist_name
    FROM tracks t
    JOIN mb_pruned.mb_recording_lookup(ARRAY(SELECT DISTINCT recording_mbid FROM tracks)) rec
      ON rec.mbid = t.recording_mbid",
    packed_display_title_join!(),
    "
    LEFT JOIN releases r ON true",
    performer_join!("t.recording_mbid"),
    "
    ORDER BY t.medium_no, t.track_no, t.recording_mbid"
);

macro_rules! member_tracks {
    ($after:literal, $limit:literal) => {
        concat!(
            "
    WITH tracks AS MATERIALIZED (
        SELECT r.rel, t.recording_mbid, t.medium_no, t.track_no, t.title
        FROM (SELECT DISTINCT unnest($1::uuid[]) AS rel) r
        CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(r.rel) t
        JOIN unnest($1::uuid[], $2::uuid[]) AS member(rel, rec)
          ON (member.rel, member.rec) = (r.rel, t.recording_mbid)
        ",
            $after,
            "
        ORDER BY r.rel, t.medium_no, t.track_no LIMIT ",
            $limit,
            "
    ), releases AS MATERIALIZED (
        SELECT mbid, title, artist_mbid
        FROM mb_pruned.mb_release_lookup(ARRAY(SELECT DISTINCT rel FROM tracks))
    ), ",
            performers!(
                "t.recording_mbid",
                "tracks t JOIN releases r ON r.mbid = t.rel"
            ),
            "
    SELECT t.rel::text AS release_mbid, t.recording_mbid::text, ",
            track_title!(),
            " AS title, rec.duration_ms, t.medium_no, t.track_no, r.title AS release_title,
           a.mbid::text AS artist_mbid, a.name AS artist_name
    FROM tracks t
    JOIN mb_pruned.mb_recording_lookup(ARRAY(SELECT DISTINCT recording_mbid FROM tracks)) rec
      ON rec.mbid = t.recording_mbid",
            packed_display_title_join!(),
            "
    JOIN releases r ON r.mbid = t.rel",
            performer_join!("t.recording_mbid"),
            "
    ORDER BY t.rel, t.medium_no, t.track_no"
        )
    };
}

const TRACKS: &str = member_tracks!("", "$3");
const TRACKS_PAGE: &str = member_tracks!(
    "WHERE $3::text IS NULL
           OR (r.rel, t.medium_no, t.track_no) > ($3::text::uuid, $4::int2, $5::int2)",
    "$6"
);

pub(crate) fn release_tracks(titles: TrackTitles) -> &'static str {
    static RECORDED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    titles.shown(&RECORDED, RELEASE_TRACKS)
}

pub(crate) fn tracks_page(titles: TrackTitles) -> &'static str {
    static RECORDED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    titles.shown(&RECORDED, TRACKS_PAGE)
}

pub(crate) fn tracks(titles: TrackTitles) -> &'static str {
    static RECORDED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    titles.shown(&RECORDED, TRACKS)
}
