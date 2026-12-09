//! The mirror reads behind `GET /v1/radio`: the seeds' profiles and one row
//! per asked-for recording (its earliest album release, as the artist page
//! picks it), each with what [`crate::radio`] ranks on.

use std::{collections::HashMap, sync::OnceLock};

use futures_util::future::try_join3;
use tokio_postgres::{types::Type, Error, Row};

use crate::{
    catalogue::{display_title, display_title_join, with_artist_join, TrackDbRow},
    postgres::PgQuery,
    radio::{Candidate, Features, Kind, Pool, ResolvedSeed, Seed},
};

const ARTISTS_SQL: &str = "SELECT a.mbid::text AS mbid, a.name AS title, \
     a.type AS artist_type, a.country::text AS country, \
     (SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY r.year) \
       FROM mb_release r WHERE r.artist_mbid = a.mbid)::smallint AS year \
     FROM mb_artist a WHERE a.mbid = ANY($1::text[]::uuid[])";
const ALBUMS_SQL: &str = "SELECT s.mbid, g.mbid::text AS release_group_mbid, g.name AS title, \
     a.name AS artist, g.artist_mbid::text AS artist_mbid, a.type AS artist_type, \
     a.country::text AS country, \
     (SELECT min(r.year) FROM mb_release r WHERE r.release_group_mbid = g.mbid) AS year \
     FROM unnest($1::text[]) AS s(mbid) \
     JOIN mb_release_group g ON g.mbid = COALESCE( \
       (SELECT release_group_mbid FROM mb_release WHERE mbid = s.mbid::uuid), s.mbid::uuid) \
     LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid";

fn songs_sql() -> &'static str {
    static SQL: OnceLock<String> = OnceLock::new();
    with_artist_join(
        &SQL,
        concat!(
            "SELECT t.release_mbid::text AS release_mbid, t.recording_mbid::text AS recording_mbid, ",
            display_title!(),
            " AS title, rec.duration_ms, t.medium_no, t.track_no, r.title AS release_title, \
     ra.mbid::text AS artist_mbid, a.name AS artist_name, r.year, \
     r.release_group_mbid::text AS release_group_mbid, a.type AS artist_type, \
     a.country::text AS country \
     FROM (SELECT DISTINCT ON (t.recording_mbid) t.* FROM mb_track t \
       JOIN mb_release r ON r.mbid = t.release_mbid \
       WHERE t.recording_mbid = ANY($1::text[]::uuid[]) \
       ORDER BY t.recording_mbid, (r.release_type = 'Album') DESC NULLS LAST, \
         r.year ASC NULLS LAST, r.mbid ASC, t.medium_no ASC, t.track_no ASC) t \
     JOIN mb_recording rec ON rec.mbid = t.recording_mbid \
     JOIN mb_release r ON r.mbid = t.release_mbid",
            display_title_join!()
        ),
        "ORDER BY t.recording_mbid ASC",
    )
}

async fn rows(db: &impl PgQuery, sql: &str, mbids: &[String]) -> Result<Vec<Row>, Error> {
    if mbids.is_empty() {
        return Ok(Vec::new());
    }
    db.query_typed(sql, &[(&mbids, Type::TEXT_ARRAY)]).await
}

fn song(row: &Row) -> Result<Candidate, Error> {
    Ok(Candidate {
        track: TrackDbRow {
            release_mbid: row.try_get("release_mbid")?,
            recording_mbid: row.try_get("recording_mbid")?,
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
    })
}

fn profile(
    row: &Row,
    artist_mbid: Option<String>,
    group: Option<String>,
) -> Result<Features, Error> {
    Ok(Features {
        artist_mbid,
        release_group_mbid: group,
        year: row.try_get("year")?,
        country: row.try_get("country")?,
        artist_type: row.try_get("artist_type")?,
    })
}

fn ids(seeds: &[Seed], kind: Kind) -> Vec<String> {
    seeds
        .iter()
        .filter(|seed| seed.kind == kind)
        .map(|seed| seed.mbid.clone())
        .collect()
}

/// Read the seeds and the songs of `recordings` (plus the track seeds) on one
/// mirror transaction; `None` when a seed is not in the mirror.
pub(crate) async fn read(
    db: &impl PgQuery,
    seeds: &[Seed],
    recordings: &[String],
) -> Result<Option<Pool>, Error> {
    let tracks = ids(seeds, Kind::Track);
    let wanted: Vec<String> = recordings.iter().chain(&tracks).cloned().collect();
    let (songs, artists, albums) = try_join3(
        rows(db, songs_sql(), &wanted),
        rows(db, ARTISTS_SQL, &ids(seeds, Kind::Artist)),
        rows(db, ALBUMS_SQL, &ids(seeds, Kind::Album)),
    )
    .await?;
    let candidates = songs.iter().map(song).collect::<Result<Vec<_>, _>>()?;
    let mut found: HashMap<(Kind, String), ResolvedSeed> = HashMap::new();
    for row in &artists {
        let mbid: String = row.try_get("mbid")?;
        let title: String = row.try_get("title")?;
        let features = profile(row, Some(mbid.clone()), None)?;
        let seed = Seed {
            kind: Kind::Artist,
            mbid: mbid.clone(),
        };
        found.insert(
            (Kind::Artist, mbid),
            ResolvedSeed {
                seed,
                title,
                artist: None,
                features,
            },
        );
    }
    for row in &albums {
        let mbid: String = row.try_get("mbid")?;
        let features = profile(
            row,
            row.try_get("artist_mbid")?,
            row.try_get("release_group_mbid")?,
        )?;
        let seed = Seed {
            kind: Kind::Album,
            mbid: mbid.clone(),
        };
        let title = row.try_get("title")?;
        let artist = row.try_get("artist")?;
        found.insert(
            (Kind::Album, mbid),
            ResolvedSeed {
                seed,
                title,
                artist,
                features,
            },
        );
    }
    for c in candidates
        .iter()
        .filter(|c| tracks.contains(&c.track.recording_mbid))
    {
        let mbid = c.track.recording_mbid.clone();
        let seed = Seed {
            kind: Kind::Track,
            mbid: mbid.clone(),
        };
        let (title, artist) = (c.track.title.clone(), c.track.artist_name.clone());
        found.insert(
            (Kind::Track, mbid),
            ResolvedSeed {
                seed,
                title,
                artist,
                features: c.features.clone(),
            },
        );
    }
    let resolved: Option<Vec<ResolvedSeed>> = seeds
        .iter()
        .map(|seed| found.remove(&(seed.kind, seed.mbid.clone())))
        .collect();
    Ok(resolved.map(|seeds| Pool { seeds, candidates }))
}
