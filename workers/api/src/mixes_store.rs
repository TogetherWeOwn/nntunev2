use std::collections::HashMap;

use tokio_postgres::{types::Type, Error, Row};

use crate::{
    catalogue::recording_artist_join,
    mixes::{Listen, Mark, Song, EARLY_PER_ARTIST, RECENT_PER_ARTIST},
    postgres::PgQuery,
};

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

// Walk the scoped references primary key in stable order. OFFSET 0 keeps each
// publication check local to one reference. Rejected rows do not consume the
// limit, so a sparse scope can still require walking all its references.
// Match private_catalogue_published_rule.sql before the caller's playback check.
const STARTERS_SQL: &str = "
SELECT published.mbid
FROM public.storage_validated_digest_references r
CROSS JOIN LATERAL (
    SELECT t.mbid::text AS mbid
    FROM public.catalogue_s3_sources s
    JOIN public.tracks t ON t.id = s.track_id
    JOIN public.storage_validated_digest_winners w USING (object_id)
    JOIN public.storage_library_namespaces n
      ON (n.id, n.environment_id) = (w.library_id, w.environment_id)
    WHERE (s.track_id, s.object_id) = (r.reference_id, r.object_id)
      AND (w.environment_id, w.library_id) = (r.environment_id, r.library_id)
      AND n.owner_id IS NULL AND s.accepted_seq > 0 AND t.mbid IS NOT NULL
      AND NOT w.quarantined AND w.deleting_at IS NULL AND w.delete_until <= clock_timestamp()
    OFFSET 0
) published
WHERE r.environment_id = $1::text::uuid AND r.library_id = $2::text::uuid
ORDER BY r.reference_id LIMIT 300";

const SONGS_SQL: &str = concat!(
    "\
SELECT DISTINCT ON (rec.mbid) rec.mbid::text AS mbid, rec.title, rec.duration_ms, \
    r.mbid::text AS release_mbid, r.title AS release, r.year, \
    ra.mbid::text AS artist_mbid, a.name AS artist, a.country::text AS country, \
    t.medium_no, t.track_no \
FROM unnest($1::text[]::uuid[]) AS w(k) \
JOIN mb_recording rec ON rec.mbid = w.k \
JOIN mb_track t ON t.recording_mbid = rec.mbid \
JOIN mb_release r ON r.mbid = t.release_mbid",
    recording_artist_join!(),
    "ORDER BY rec.mbid, (r.release_type = 'Album') DESC NULLS LAST, r.year ASC NULLS LAST, \
    r.mbid ASC, t.medium_no ASC, t.track_no ASC"
);

// A release the catalogue has no row for still answers, with nothing but the song. A release
// that does not list the song at that place answers no row.
const EDITIONS_SQL: &str = concat!(
    "\
SELECT rec.mbid::text AS mbid, rec.title, rec.duration_ms, \
    r.mbid::text AS release_mbid, r.title AS release, r.year, \
    CASE WHEN r.mbid IS NOT NULL THEN ra.mbid::text END AS artist_mbid, \
    CASE WHEN r.mbid IS NOT NULL THEN a.name END AS artist, \
    CASE WHEN r.mbid IS NOT NULL THEN a.country::text END AS country, \
    t.medium_no, t.track_no \
FROM unnest($1::text[]::uuid[], $2::text[]::uuid[], $3::smallint[], $4::smallint[]) \
    AS w(k, edition, disc, slot) \
JOIN mb_recording rec ON rec.mbid = w.k \
LEFT JOIN mb_release r ON r.mbid = w.edition \
LEFT JOIN mb_track t ON (t.release_mbid, t.medium_no, t.track_no, t.recording_mbid) = \
    (r.mbid, w.disc, w.slot, rec.mbid)",
    recording_artist_join!(),
    "WHERE r.mbid IS NULL OR t.release_mbid IS NOT NULL"
);

// Probe each artist through the release table's artist index (the LATERAL join):
// `artist_mbid = ANY(..)` over the whole table makes Postgres scan millions of rows.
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

pub async fn history(db: &impl PgQuery, user: &str, now: u64) -> Result<Vec<Listen>, Error> {
    let until = i64::try_from(now).unwrap_or(i64::MAX).saturating_add(1);
    let plays = crate::play_counts::history(db, user, 0, until).await?;
    Ok(fold(&plays, now.saturating_sub(30 * 86_400)))
}

fn fold(plays: &[crate::daylist_plan::Play], since: u64) -> Vec<Listen> {
    let mut by: HashMap<&str, Listen> = HashMap::new();
    for play in plays {
        let at = u64::try_from(play.recorded_at).unwrap_or(0);
        let entry = by.entry(&play.mbid).or_insert_with(|| Listen {
            mbid: play.mbid.clone(),
            plays: 0,
            skips: 0,
            last: 0,
            recent: 0,
        });
        entry.plays = entry.plays.saturating_add(1);
        entry.last = entry.last.max(at);
        entry.recent += u32::from(at >= since);
    }
    let mut listens: Vec<Listen> = by.into_values().collect();
    listens.sort_by(|a, b| a.mbid.cmp(&b.mbid));
    listens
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

pub async fn starters(
    db: &impl PgQuery,
    environment: [u8; 16],
    library: [u8; 16],
) -> Result<Vec<String>, Error> {
    use crate::storage_digest_read::uuid_text;
    let rows = db
        .query_typed(
            STARTERS_SQL,
            &[
                (&uuid_text(environment), Type::TEXT),
                (&uuid_text(library), Type::TEXT),
            ],
        )
        .await?;
    rows.iter().map(|row| row.try_get("mbid")).collect()
}

pub async fn songs(
    db: &impl PgQuery,
    recordings: &[String],
) -> Result<HashMap<String, Song>, Error> {
    let rows = db
        .query_typed(SONGS_SQL, &[(&recordings, Type::TEXT_ARRAY)])
        .await?;
    by_recording(&rows)
}

pub async fn editions(
    db: &impl PgQuery,
    wanted: &[crate::mixes::Edition<'_>],
) -> Result<HashMap<String, Song>, Error> {
    let recordings: Vec<_> = wanted.iter().map(|e| e.recording).collect();
    let releases: Vec<_> = wanted.iter().map(|e| e.release).collect();
    let discs: Vec<_> = wanted.iter().map(|e| e.disc).collect();
    let slots: Vec<_> = wanted.iter().map(|e| e.slot).collect();
    let rows = db
        .query_typed(
            EDITIONS_SQL,
            &[
                (&recordings, Type::TEXT_ARRAY),
                (&releases, Type::TEXT_ARRAY),
                (&discs, Type::INT2_ARRAY),
                (&slots, Type::INT2_ARRAY),
            ],
        )
        .await?;
    by_recording(&rows)
}

fn by_recording(rows: &[Row]) -> Result<HashMap<String, Song>, Error> {
    rows.iter()
        .map(|row| song(row).map(|s| (s.mbid.clone(), s)))
        .collect()
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daylist_plan::Play;

    #[test]
    fn plays_fold_onto_their_recording_with_the_newest_and_the_recent_count() {
        let play = |mbid: &str, recorded_at: i64| Play {
            track_id: format!("track-{mbid}"),
            mbid: mbid.to_string(),
            recorded_at,
        };
        let plays = [
            play("b", 500),
            play("a", 900),
            play("b", 100),
            play("b", 800),
        ];
        assert_eq!(
            fold(&plays, 400),
            vec![
                Listen {
                    mbid: "a".into(),
                    plays: 1,
                    skips: 0,
                    last: 900,
                    recent: 1
                },
                Listen {
                    mbid: "b".into(),
                    plays: 3,
                    skips: 0,
                    last: 800,
                    recent: 2
                },
            ]
        );
    }
}

#[cfg(all(test, feature = "postgres-tests", not(target_arch = "wasm32")))]
#[path = "mixes_postgres_tests.rs"]
mod mixes_postgres_tests;
