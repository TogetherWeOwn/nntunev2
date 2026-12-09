//! The app-database half of `GET /v1/radio`: the ingested recordings with
//! the facts already cached for them (migration 0099), and the upsert that
//! caches more. Nothing here touches the mirror, so both statements are fast.

use tokio_postgres::{types::Type, Error};

use crate::{
    catalogue::TrackDbRow,
    postgres::PgQuery,
    radio::{Candidate, Features},
};

/// The shared library's recordings, stable and capped, each with its cached
/// row when there is one (`filled_at` is NULL when there is not).
const INGESTED_SQL: &str = "SELECT i.mbid::text AS recording_mbid, f.filled_at, \
     f.release_mbid::text AS release_mbid, f.title, f.duration_ms, f.medium_no, f.track_no, \
     f.release_title, f.artist_mbid::text AS artist_mbid, f.artist_name, \
     f.release_group_mbid::text AS release_group_mbid, f.year, f.country, f.artist_type \
     FROM (SELECT DISTINCT mbid FROM public.tracks WHERE mbid IS NOT NULL \
       ORDER BY 1 LIMIT 20000) i \
     LEFT JOIN public.radio_track_features f ON f.recording_mbid = i.mbid \
     ORDER BY i.mbid";

const UPSERT_SQL: &str = "INSERT INTO public.radio_track_features \
     (recording_mbid, release_mbid, title, duration_ms, medium_no, track_no, release_title, \
      artist_mbid, artist_name, release_group_mbid, year, country, artist_type, filled_at) \
     SELECT u.recording_mbid, u.release_mbid, u.title, u.duration_ms, u.medium_no, u.track_no, \
      u.release_title, u.artist_mbid, u.artist_name, u.release_group_mbid, u.year, u.country, \
      u.artist_type, extract(epoch FROM now())::bigint \
     FROM unnest($1::text[]::uuid[], $2::text[]::uuid[], $3::text[], $4::int[], $5::smallint[], \
      $6::smallint[], $7::text[], $8::text[]::uuid[], $9::text[], $10::text[]::uuid[], \
      $11::smallint[], $12::text[], $13::text[]) \
      AS u(recording_mbid, release_mbid, title, duration_ms, medium_no, track_no, release_title, \
       artist_mbid, artist_name, release_group_mbid, year, country, artist_type) \
     ON CONFLICT (recording_mbid) DO UPDATE SET release_mbid = EXCLUDED.release_mbid, \
      title = EXCLUDED.title, duration_ms = EXCLUDED.duration_ms, \
      medium_no = EXCLUDED.medium_no, track_no = EXCLUDED.track_no, \
      release_title = EXCLUDED.release_title, artist_mbid = EXCLUDED.artist_mbid, \
      artist_name = EXCLUDED.artist_name, release_group_mbid = EXCLUDED.release_group_mbid, \
      year = EXCLUDED.year, country = EXCLUDED.country, artist_type = EXCLUDED.artist_type, \
      filled_at = EXCLUDED.filled_at";

/// Every ingested recording, with its cached song when it has one.
pub(crate) async fn ingested(db: &impl PgQuery) -> Result<Vec<(String, Option<Candidate>)>, Error> {
    let rows = db.query_typed(INGESTED_SQL, &[]).await?;
    rows.iter()
        .map(|row| {
            let recording_mbid: String = row.try_get("recording_mbid")?;
            let cached = match row.try_get::<_, Option<i64>>("filled_at")? {
                None => None,
                Some(_) => Some(Candidate {
                    track: TrackDbRow {
                        release_mbid: row.try_get("release_mbid")?,
                        recording_mbid: recording_mbid.clone(),
                        title: row.try_get("title")?,
                        duration_ms: row.try_get("duration_ms")?,
                        medium_no: row.try_get("medium_no")?,
                        track_no: row.try_get("track_no")?,
                        release_title: row.try_get("release_title")?,
                        artist_mbid: row.try_get("artist_mbid")?,
                        artist_name: row.try_get("artist_name")?,
                    },
                    features: Features {
                        artist_mbid: row.try_get("artist_mbid")?,
                        release_group_mbid: row.try_get("release_group_mbid")?,
                        year: row.try_get("year")?,
                        country: row.try_get("country")?,
                        artist_type: row.try_get("artist_type")?,
                    },
                }),
            };
            Ok((recording_mbid, cached))
        })
        .collect()
}

/// Cache `songs`, one statement; a song already cached is overwritten.
pub(crate) async fn store(db: &impl PgQuery, songs: &[Candidate]) -> Result<(), Error> {
    if songs.is_empty() {
        return Ok(());
    }
    // Concurrent requests upsert overlapping ids; one lock order keeps them from deadlocking.
    let mut songs: Vec<&Candidate> = songs.iter().collect();
    songs.sort_by(|a, b| a.track.recording_mbid.cmp(&b.track.recording_mbid));
    let column =
        |f: fn(&Candidate) -> Option<String>| songs.iter().map(|c| f(c)).collect::<Vec<_>>();
    let recordings = column(|c| Some(c.track.recording_mbid.clone()));
    let releases = column(|c| Some(c.track.release_mbid.clone()));
    let titles = column(|c| Some(c.track.title.clone()));
    let durations: Vec<Option<i32>> = songs.iter().map(|c| c.track.duration_ms).collect();
    let media: Vec<Option<i16>> = songs.iter().map(|c| c.track.medium_no).collect();
    let numbers: Vec<Option<i16>> = songs.iter().map(|c| c.track.track_no).collect();
    let release_titles = column(|c| Some(c.track.release_title.clone()));
    let artists = column(|c| c.track.artist_mbid.clone());
    let artist_names = column(|c| c.track.artist_name.clone());
    let groups = column(|c| c.features.release_group_mbid.clone());
    let years: Vec<Option<i16>> = songs.iter().map(|c| c.features.year).collect();
    let countries = column(|c| c.features.country.clone());
    let kinds = column(|c| c.features.artist_type.clone());
    db.execute_typed(
        UPSERT_SQL,
        &[
            (&recordings, Type::TEXT_ARRAY),
            (&releases, Type::TEXT_ARRAY),
            (&titles, Type::TEXT_ARRAY),
            (&durations, Type::INT4_ARRAY),
            (&media, Type::INT2_ARRAY),
            (&numbers, Type::INT2_ARRAY),
            (&release_titles, Type::TEXT_ARRAY),
            (&artists, Type::TEXT_ARRAY),
            (&artist_names, Type::TEXT_ARRAY),
            (&groups, Type::TEXT_ARRAY),
            (&years, Type::INT2_ARRAY),
            (&countries, Type::TEXT_ARRAY),
            (&kinds, Type::TEXT_ARRAY),
        ],
    )
    .await
    .map(|_| ())
}
