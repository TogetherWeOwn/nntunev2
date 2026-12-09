//! The reads behind `GET /v1/me/mixes`. The app database holds the member's
//! own plays and taste marks; the mirror holds what the recordings are.

use std::collections::HashMap;

use tokio_postgres::{types::Type, Error, Row};

use crate::{
    mixes::{Listen, Mark, Song, EARLY_PER_ARTIST, RECENT_PER_ARTIST},
    postgres::PgQuery,
};

/// Plays per published track from the member's newest 20,000 finished plays,
/// folded onto the recording they play. The web writes the published track id
/// (what `Track.track_id` and `/v1/plays/media/` carry) as `track_id`; ids
/// that are no published track (demo ids) fold to nothing, and so do tracks the
/// member keeps out of their taste profile (listed, or held by an excluded
/// playlist). `$2` is the start of the last 30 days.
const HISTORY_SQL: &str = "\
WITH recent AS (SELECT track_id, event, recorded_at FROM public.listen_events \
    WHERE user_id = $1 AND phase = 1 ORDER BY id DESC LIMIT 20000), \
agg AS (SELECT track_id, \
    count(*) FILTER (WHERE event = 'complete') AS plays, \
    count(*) FILTER (WHERE event = 'skip') AS skips, \
    max(recorded_at) AS last, \
    count(*) FILTER (WHERE event = 'complete' AND recorded_at >= $2) AS recent \
  FROM recent GROUP BY track_id) \
SELECT t.mbid::text AS mbid, sum(a.plays)::int8 AS plays, sum(a.skips)::int8 AS skips, \
    max(a.last) AS last, sum(a.recent)::int8 AS recent \
FROM agg a JOIN public.tracks t ON t.id = CASE WHEN a.track_id ~* \
    '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN a.track_id::uuid END \
WHERE t.mbid IS NOT NULL \
AND NOT EXISTS (SELECT 1 FROM public.taste_exclusions x WHERE x.user_id = $1 \
    AND x.kind = 'track' AND x.target_id IN (a.track_id, t.mbid::text)) \
AND NOT EXISTS (SELECT 1 FROM public.taste_exclusions x \
    JOIN public.member_playlists p ON p.user_id = x.user_id AND p.id = x.target_id \
    JOIN public.member_playlist_tracks e ON e.playlist_id = p.id \
    WHERE x.user_id = $1 AND x.kind = 'playlist' AND e.track_mbid IN (a.track_id, t.mbid::text)) \
GROUP BY t.mbid";

/// The member's likes, then what they hid, banned, disliked or snoozed. A track
/// target is a recording MBID or a published track id; a published track id
/// is folded onto its recording here, because the playable set that used to
/// resolve it is no longer read first.
const MARKS_SQL: &str = "\
WITH m AS (\
(SELECT kind, target_id, TRUE AS love, 0 AS part, created_at AS at FROM public.account_taste \
   WHERE user_id = $1 AND signal = 'love' ORDER BY created_at DESC LIMIT 500) \
UNION ALL \
(SELECT kind, target_id, FALSE, 1, updated_at FROM public.account_taste WHERE user_id = $1 \
   AND (signal IN ('dislike', 'hide', 'ban') OR (signal = 'snooze' AND snooze_until > $2)) \
   ORDER BY updated_at DESC LIMIT 1000)) \
SELECT m.kind, COALESCE(t.mbid::text, m.target_id) AS target_id, m.love \
FROM m LEFT JOIN public.tracks t ON t.id = CASE WHEN m.kind = 'track' AND m.target_id ~* \
    '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN m.target_id::uuid END \
ORDER BY m.part, m.at DESC, m.target_id";

/// One release per recording, as the artist page picks it: an Album, then the
/// earliest. The artist is the release's.
const SONGS_SQL: &str = "\
SELECT DISTINCT ON (rec.mbid) rec.mbid::text AS mbid, rec.title, rec.duration_ms, \
    r.mbid::text AS release_mbid, r.title AS release, r.year, \
    r.artist_mbid::text AS artist_mbid, a.name AS artist, a.country::text AS country, \
    t.medium_no, t.track_no \
FROM unnest($1::text[]::uuid[]) AS w(k) \
JOIN mb_recording rec ON rec.mbid = w.k \
JOIN mb_track t ON t.recording_mbid = rec.mbid \
JOIN mb_release r ON r.mbid = t.release_mbid \
LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid \
ORDER BY rec.mbid, (r.release_type = 'Album') DESC NULLS LAST, r.year ASC NULLS LAST, \
    r.mbid ASC, t.medium_no ASC, t.track_no ASC";

/// For each artist, the songs of their three earliest albums (one edition per
/// album) and of their three newest releases since `$2`, album by album, at
/// most `$3` songs of the first kind and `$4` of the second, so a long back
/// catalogue never crowds out what is new. Playable and heard songs are told apart later, once the
/// playable lookup has answered for these candidates. Each artist is probed by
/// the release table's artist index (the `LATERAL` join); filtering the whole
/// table by `artist_mbid = ANY(..)` scans millions of rows. `rank` is the
/// artist's 1-based place in `$1`.
const MORE_SQL: &str = "\
WITH w AS (SELECT u.a, u.ord FROM unnest($1::text[]::uuid[]) WITH ORDINALITY AS u(a, ord)), \
ed AS (SELECT w.ord AS rank, x.* FROM w CROSS JOIN LATERAL ( \
    SELECT DISTINCT ON (COALESCE(r.release_group_mbid, r.mbid)) \
      r.artist_mbid, r.mbid, r.year, r.release_type \
    FROM mb_release r WHERE r.artist_mbid = w.a \
    ORDER BY COALESCE(r.release_group_mbid, r.mbid), r.year ASC NULLS LAST, r.mbid ASC) x), \
pick AS (SELECT * FROM (SELECT ed.*, 0 AS pass, row_number() OVER (PARTITION BY artist_mbid \
      ORDER BY year ASC NULLS LAST, mbid ASC) AS ord \
    FROM ed WHERE release_type = 'Album') o WHERE ord <= 3 \
  UNION ALL \
  SELECT * FROM (SELECT ed.*, 1 AS pass, row_number() OVER (PARTITION BY artist_mbid \
      ORDER BY year DESC, mbid ASC) AS ord \
    FROM ed WHERE year >= $2) f WHERE ord <= 3) \
SELECT * FROM (SELECT rec.mbid::text AS mbid, rec.title, rec.duration_ms, \
    pick.mbid::text AS release_mbid, rl.title AS release, pick.year, \
    pick.artist_mbid::text AS artist_mbid, a.name AS artist, a.country::text AS country, \
    t.medium_no, t.track_no, pick.pass, pick.rank, \
    row_number() OVER (PARTITION BY pick.artist_mbid, pick.pass ORDER BY pick.ord, \
      t.medium_no, t.track_no) AS k \
  FROM pick JOIN mb_release rl ON rl.mbid = pick.mbid \
  JOIN mb_track t ON t.release_mbid = pick.mbid \
  JOIN mb_recording rec ON rec.mbid = t.recording_mbid \
  LEFT JOIN mb_artist a ON a.mbid = pick.artist_mbid) songs \
WHERE k <= CASE pass WHEN 0 THEN $3 ELSE $4 END ORDER BY rank, pass, k";

fn count(row: &Row, column: &str) -> Result<u32, Error> {
    Ok(u32::try_from(row.try_get::<_, i64>(column)?).unwrap_or(u32::MAX))
}

pub async fn history(db: &impl PgQuery, user: &str, now: u64) -> Result<Vec<Listen>, Error> {
    let since = i64::try_from(now.saturating_sub(30 * 86_400)).unwrap_or(0);
    let rows = db
        .query_typed(HISTORY_SQL, &[(&user, Type::TEXT), (&since, Type::INT8)])
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Listen {
                mbid: row.try_get("mbid")?,
                plays: count(row, "plays")?,
                skips: count(row, "skips")?,
                last: u64::try_from(row.try_get::<_, i64>("last")?).unwrap_or(0),
                recent: count(row, "recent")?,
            })
        })
        .collect()
}

pub async fn marks(db: &impl PgQuery, user: &str, now: u64) -> Result<Vec<Mark>, Error> {
    let now = i64::try_from(now).unwrap_or(0);
    let rows = db
        .query_typed(MARKS_SQL, &[(&user, Type::TEXT), (&now, Type::INT8)])
        .await?;
    rows.iter()
        .map(|row| {
            let (kind, target): (String, String) =
                (row.try_get("kind")?, row.try_get("target_id")?);
            let release = kind == "release";
            Ok(match (row.try_get::<_, bool>("love")?, release) {
                (true, false) => Mark::LoveTrack(target),
                (true, true) => Mark::LoveRelease(target),
                (false, false) => Mark::BlockTrack(target),
                (false, true) => Mark::BlockRelease(target),
            })
        })
        .collect()
}

fn song(row: &Row) -> Result<Song, Error> {
    Ok(Song {
        mbid: row.try_get("mbid")?,
        title: row.try_get("title")?,
        artist_mbid: row.try_get("artist_mbid")?,
        artist: row.try_get("artist")?,
        country: row.try_get("country")?,
        release_mbid: row.try_get("release_mbid")?,
        release: row.try_get("release")?,
        year: row.try_get("year")?,
        duration_ms: row.try_get("duration_ms")?,
        medium_no: row.try_get("medium_no")?,
        track_no: row.try_get("track_no")?,
    })
}

/// Facts for the given recordings; one that has no mirror row is absent.
pub async fn songs(
    db: &impl PgQuery,
    recordings: &[String],
) -> Result<HashMap<String, Song>, Error> {
    let rows = db
        .query_typed(SONGS_SQL, &[(&recordings, Type::TEXT_ARRAY)])
        .await?;
    rows.iter()
        .map(|row| song(row).map(|s| (s.mbid.clone(), s)))
        .collect()
}

/// Up to [`EARLY_PER_ARTIST`] early and [`RECENT_PER_ARTIST`] recent songs of
/// each artist, artists in the order given.
pub async fn more_songs(
    db: &impl PgQuery,
    artists: &[String],
    recent_from: i16,
) -> Result<Vec<Song>, Error> {
    if artists.is_empty() {
        return Ok(Vec::new());
    }
    let early = i64::try_from(EARLY_PER_ARTIST).unwrap_or(0);
    let recent = i64::try_from(RECENT_PER_ARTIST).unwrap_or(0);
    let rows = db
        .query_typed(
            MORE_SQL,
            &[
                (&artists, Type::TEXT_ARRAY),
                (&recent_from, Type::INT2),
                (&early, Type::INT8),
                (&recent, Type::INT8),
            ],
        )
        .await?;
    rows.iter().map(song).collect()
}
