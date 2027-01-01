use crate::catalogue::{display_title, display_title_join, track_title, TrackTitles};

// `to_regclass` would raise for a reader without USAGE on `mb_pruned`, which is every
// reader until the marker exists.
pub(crate) const LAYOUT: &str = "
    SELECT EXISTS (
        SELECT FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = 'mb_pruned' AND c.relname = 'mb_cutover_active' AND c.relkind = 'r'
    )";

// Nothing may create the marker yet. #3285: the packed reader still uses the release
// credit, so a track on a Various Artists or uncredited release keeps that
// credit, and LIBRARY_RELEASES has no `performers`. #3284: packed similarity search, unused here,
// also returns names scoring exactly 0.7.
pub(crate) const LIBRARY_ENRICHMENT: &str = concat!(
    "
    WITH releases AS (
        SELECT r.mbid AS release_mbid, r.title AS release_title,
               r.artist_mbid::text AS artist_mbid, a.name AS artist_name
        FROM mb_pruned.mb_release_lookup($1::uuid[]) r
        LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true)
    SELECT 'recording' AS kind, rec.mbid::text AS recording_mbid,
           ",
    display_title!(),
    " AS recording_title, rec.duration_ms, NULL::text AS release_mbid,
           NULL::smallint AS medium_no, NULL::smallint AS track_no,
           NULL::text AS release_title, NULL::text AS artist_mbid, NULL::text AS artist_name
    FROM mb_pruned.mb_recording_lookup($2::uuid[]) rec",
    display_title_join!(),
    "
    UNION ALL
    SELECT 'track', t.recording_mbid::text, NULL, NULL, r.release_mbid::text,
           t.medium_no, t.track_no, NULL, r.artist_mbid, r.artist_name
    FROM releases r CROSS JOIN LATERAL mb_pruned.mb_tracks_for_release(r.release_mbid) t
    WHERE t.recording_mbid = ANY($2::uuid[])
    UNION ALL
    SELECT 'release', NULL, NULL, NULL, release_mbid::text, NULL, NULL,
           release_title, artist_mbid, artist_name FROM releases"
);

pub(crate) const LIBRARY_RELEASES: &str = "
    SELECT r.mbid::text AS release_mbid, r.title AS release_title,
           r.artist_mbid::text, a.name AS artist_name
    FROM mb_pruned.mb_release_lookup($1::uuid[]) r
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true";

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
    )
    SELECT t.recording_mbid::text, ",
    track_title!(),
    " AS title, rec.duration_ms, t.medium_no, t.track_no, t.complete_listing, t.unique_on_release,
           r.artist_mbid::text, a.name AS artist_name
    FROM tracks t
    JOIN mb_pruned.mb_recording_lookup(ARRAY(SELECT DISTINCT recording_mbid FROM tracks)) rec
      ON rec.mbid = t.recording_mbid",
    display_title_join!(),
    "
    LEFT JOIN mb_pruned.mb_release_lookup(ARRAY[$1::text::uuid]) r ON true
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true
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
    )
    SELECT t.rel::text AS release_mbid, t.recording_mbid::text, ",
            track_title!(),
            " AS title, rec.duration_ms, t.medium_no, t.track_no, r.title AS release_title,
           r.artist_mbid::text, a.name AS artist_name
    FROM tracks t
    JOIN mb_pruned.mb_recording_lookup(ARRAY(SELECT DISTINCT recording_mbid FROM tracks)) rec
      ON rec.mbid = t.recording_mbid",
            display_title_join!(),
            "
    JOIN mb_pruned.mb_release_lookup(ARRAY(SELECT DISTINCT rel FROM tracks)) r ON r.mbid = t.rel
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true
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
