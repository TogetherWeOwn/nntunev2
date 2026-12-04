use super::Kind;

pub(super) const LAYOUT: &str = "
    SELECT EXISTS (
        SELECT FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = 'mb_pruned' AND c.relname = 'mb_cutover_active' AND c.relkind = 'r'
    )";

pub(super) fn lookup_sql(kind: Kind) -> &'static str {
    match kind {
        Kind::Artist => {
            "SELECT mbid::text AS mbid, name, sort_name, type, country::text AS country
             FROM mb_pruned.mb_artist_lookup(ARRAY[$1::text::uuid])"
        }
        Kind::Release => {
            "SELECT mbid::text AS mbid, artist_mbid::text AS artist_mbid, title, release_type, year, caa_url
             FROM mb_pruned.mb_release_lookup(ARRAY[$1::text::uuid])"
        }
        Kind::Recording => {
            "SELECT r.mbid::text AS mbid, p.mbid::text AS release_mbid, r.title,
                    CASE WHEN p.mbid IS NOT NULL THEN r.track_no END AS track_no,
                    r.duration_ms, NULL::smallint AS medium_no
             FROM mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid]) r
             LEFT JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[r.release_mbid]) p ON true"
        }
    }
}

pub(super) fn search_sql(kind: Kind, limit: u32, offset: u32) -> String {
    let function = match kind {
        Kind::Artist => "mb_pruned.mb_artist_search",
        Kind::Release => "mb_pruned.mb_release_search",
        Kind::Recording => "mb_pruned.mb_recording_search",
    };
    let artists = if kind == Kind::Release {
        "artist_mbid::text AS artist_mbid, artist_name"
    } else {
        "NULL::text AS artist_mbid, NULL::text AS artist_name"
    };
    format!(
        "SELECT mbid::text AS mbid, label, score, {artists}
         FROM {function}($1::text, {limit}, {offset})
         ORDER BY score DESC, label, mbid"
    )
}

pub(super) const RELEASE_EXISTS: &str =
    "SELECT 1 FROM mb_pruned.mb_release_lookup(ARRAY[$1::text::uuid])";

pub(super) const RELEASE_RECORDINGS: &str = "
    WITH tracks AS MATERIALIZED (
        SELECT recording_mbid, medium_no, track_no
        FROM mb_pruned.mb_tracks_for_release($1::text::uuid)
        ORDER BY medium_no, track_no, recording_mbid LIMIT 1000
    ), recordings AS (
        SELECT * FROM mb_pruned.mb_recording_lookup(ARRAY(SELECT DISTINCT recording_mbid FROM tracks))
    )
    SELECT r.mbid::text AS mbid, ($1::text::uuid)::text AS release_mbid,
           r.title, t.track_no, r.duration_ms, t.medium_no
    FROM tracks t JOIN recordings r ON r.mbid = t.recording_mbid
    ORDER BY t.medium_no, t.track_no, r.mbid";

pub(super) const GROUP_EXISTS: &str =
    "SELECT 1 FROM mb_pruned.mb_release_group_lookup($1::text::uuid)";

pub(super) const GROUP_LOOKUP: &str = "
    SELECT mbid::text AS mbid, name, artist_mbid::text AS artist_mbid, type AS release_group_type
    FROM mb_pruned.mb_release_group_lookup($1::text::uuid)";

pub(super) const GROUP_RELEASES: &str = "
    SELECT mbid::text AS mbid, artist_mbid::text AS artist_mbid, title, release_type, year, caa_url
    FROM mb_pruned.mb_release_lookup(ARRAY(SELECT mb_pruned.mb_linked_releases($1::text::uuid, 'group')))
    ORDER BY year NULLS LAST, title, mbid LIMIT 1000";

pub(super) const ARTIST_EXISTS: &str =
    "SELECT 1 FROM mb_pruned.mb_artist_lookup(ARRAY[$1::text::uuid])";

pub(super) const ARTIST_URLS: &str = "
    SELECT a.url_mbid::text AS url_mbid, u.url, a.link_name
    FROM mb_pruned.mb_artist_urls($1::text::uuid) a
    CROSS JOIN LATERAL mb_pruned.mb_url_lookup(a.url_mbid) AS u(url)
    WHERE u.url IS NOT NULL
    ORDER BY u.url, a.link_name LIMIT 100";

pub(super) const RECORDING_EXISTS: &str =
    "SELECT 1 FROM mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid])";

pub(super) const RECORDING_VIDEOS: &str = "
    WITH related AS (
        SELECT $1::text::uuid AS mbid
        UNION ALL
        SELECT mb_pruned.mb_music_video_relatives($1::text::uuid)
    )
    SELECT DISTINCT r.mbid::text AS recording_mbid, u.url, v.link_name
    FROM related r
    CROSS JOIN LATERAL mb_pruned.mb_recording_urls(r.mbid) v
    CROSS JOIN LATERAL mb_pruned.mb_url_lookup(v.url_mbid) AS u(url)
    WHERE u.url IS NOT NULL AND v.is_video
    ORDER BY recording_mbid, u.url, v.link_name LIMIT 500";

pub(super) const RECORDING_ISRCS: &str = "
    SELECT isrc FROM mb_pruned.mb_recording_isrcs($1::text::uuid) AS c(isrc)
    ORDER BY isrc LIMIT 100";
