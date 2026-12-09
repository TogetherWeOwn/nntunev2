//! `GET /v1/charts/{tracks,albums}/{day,week}` and `GET /v1/charts/trending`:
//! what members play, as counts only.
//!
//! Plays come from `stream_play_ledger` (server-written, one row per play),
//! minus private-session plays. A track or album shows in a day or week chart
//! only when at least [`MIN_MEMBERS`] distinct members played it; the cut is a
//! SQL `HAVING`, so smaller crowds never leave the database. The app database
//! ranks, then the mirror (a separate cluster) names the rows in the same
//! shapes `/v1/search` returns. The ranked rows are shared and cached; what
//! the caller can play is applied per request by the handler.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_postgres::{types::Type, Row};

use crate::{
    catalogue::Playable,
    catalogue_credit::{Credited, Credits},
    catalogue_search::{album, track, AlbumHit, TrackHit},
    handlers::StoreError,
    postgres::PgQuery,
};

/// Distinct members a track or album needs before a chart shows it.
pub(crate) const MIN_MEMBERS: i64 = 3;
pub(crate) const MAX_ITEMS: usize = 50;
pub(crate) const CACHE_TTL_SECS: u32 = 900;
/// Ranked past [`MAX_ITEMS`], so rows a caller cannot play can drop out.
const CANDIDATES: i64 = 100;
/// A ledger play shorter than this is a skip or a probe, not a listen.
const MIN_PLAY_SECONDS: i32 = 30;
const DAY_SECS: u64 = 86_400;
const WEEK_SECS: u64 = 7 * DAY_SECS;
const TRENDING_SECS: u64 = 14 * DAY_SECS;

const ELIGIBLE_SQL: &str = include_str!("catalogue_charts/eligible.sql");
const TRACKS_SQL: &str = include_str!("catalogue_charts/tracks.sql");
const ALBUMS_SQL: &str = include_str!("catalogue_charts/albums.sql");
const TRENDING_SQL: &str = include_str!("catalogue_charts/trending.sql");
const MIRROR_TRACKS_SQL: &str = include_str!("catalogue_charts/mirror_tracks.sql");
const MIRROR_ALBUMS_SQL: &str = include_str!("catalogue_charts/mirror_albums.sql");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chart {
    TracksDay,
    TracksWeek,
    AlbumsDay,
    AlbumsWeek,
    Trending,
}

impl Chart {
    pub fn from_path(path: &str) -> Option<Self> {
        Some(match path {
            "/v1/charts/tracks/day" => Self::TracksDay,
            "/v1/charts/tracks/week" => Self::TracksWeek,
            "/v1/charts/albums/day" => Self::AlbumsDay,
            "/v1/charts/albums/week" => Self::AlbumsWeek,
            "/v1/charts/trending" => Self::Trending,
            _ => return None,
        })
    }

    pub(crate) fn period(self) -> &'static str {
        match self {
            Self::TracksDay | Self::AlbumsDay => "day",
            Self::TracksWeek | Self::AlbumsWeek => "week",
            Self::Trending => "trending",
        }
    }

    pub(crate) fn albums(self) -> bool {
        matches!(self, Self::AlbumsDay | Self::AlbumsWeek)
    }

    fn window_secs(self) -> u64 {
        match self {
            Self::TracksDay | Self::AlbumsDay => DAY_SECS,
            Self::TracksWeek | Self::AlbumsWeek => WEEK_SECS,
            Self::Trending => TRENDING_SECS,
        }
    }

    /// The shared cache key: the same for every caller.
    pub(crate) fn cache_path(self) -> String {
        let kind = if self.albums() { "albums" } else { "tracks" };
        format!("charts/{kind}/{}", self.period())
    }
}

/// One ranked row: its plays, its search row and the recordings behind it (the
/// track itself, or an album's played tracks), which the caller's playable
/// check reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry<T> {
    pub plays: u64,
    pub hit: T,
    pub recordings: Vec<String>,
}

/// What the cache holds: no caller, no member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidates<T> {
    pub generated_at: u64,
    pub entries: Vec<Entry<T>>,
}

impl<T> Default for Candidates<T> {
    fn default() -> Self {
        Self {
            generated_at: 0,
            entries: Vec::new(),
        }
    }
}

impl<T> Candidates<T> {
    /// Every recording a caller's playable check should read, once each.
    pub(crate) fn recordings(&self) -> Vec<&str> {
        let mut all: Vec<&str> = self
            .entries
            .iter()
            .flat_map(|entry| entry.recordings.iter().map(String::as_str))
            .collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    fn keep(self, available: &Playable) -> impl Iterator<Item = Entry<T>> + use<'_, T> {
        self.entries.into_iter().filter(|entry| {
            entry
                .recordings
                .iter()
                .any(|recording| available.contains(recording))
        })
    }
}

fn response(chart: Chart, generated_at: u64, items: Vec<Value>) -> Value {
    json!({"period": chart.period(), "generated_at": generated_at, "items": items})
}

/// The caller's chart: only rows they can play, at most [`MAX_ITEMS`].
pub(crate) fn tracks_response(
    chart: Chart,
    found: Candidates<TrackHit>,
    available: &Playable,
) -> Value {
    let generated_at = found.generated_at;
    let items = found
        .keep(available)
        .take(MAX_ITEMS)
        .enumerate()
        .map(|(index, mut entry)| {
            entry.hit.set_playable(available);
            json!({"rank": index + 1, "plays": entry.plays, "track": entry.hit})
        })
        .collect();
    response(chart, generated_at, items)
}

pub(crate) fn albums_response(
    chart: Chart,
    found: Candidates<AlbumHit>,
    available: &Playable,
) -> Value {
    let generated_at = found.generated_at;
    let items = found
        .keep(available)
        .take(MAX_ITEMS)
        .enumerate()
        .map(|(index, entry)| json!({"rank": index + 1, "plays": entry.plays, "album": entry.hit}))
        .collect();
    response(chart, generated_at, items)
}

/// Rank recordings in the app database, then name them from the mirror. A
/// recording the mirror lacks has no row to show and is dropped.
pub(crate) async fn read_tracks(
    app: &impl PgQuery,
    mirror: &impl PgQuery,
    chart: Chart,
    now: u64,
) -> Result<Candidates<TrackHit>, StoreError> {
    let sql = match chart {
        Chart::Trending => TRENDING_SQL,
        _ => TRACKS_SQL,
    };
    let ranked = ranked(app, sql, chart, now).await?;
    let mbids: Vec<String> = ranked
        .iter()
        .map(|row| row.try_get("mbid"))
        .collect::<Result<_, _>>()
        .map_err(|_| StoreError)?;
    let mut hits: Vec<TrackHit> = mirror
        .query_typed(MIRROR_TRACKS_SQL, &[(&mbids, Type::TEXT_ARRAY)])
        .await
        .map_err(|_| StoreError)?
        .iter()
        .map(track)
        .collect::<Result<_, _>>()
        .map_err(|_| StoreError)?;
    // Credits only add to a row, so a failed read leaves the release artist.
    let recordings: Vec<&str> = hits.iter().filter_map(|hit| hit.recording()).collect();
    if let Ok(credits) = Credits::read(mirror, &recordings).await {
        credits.apply(&mut hits);
    }
    let mut named: HashMap<String, TrackHit> = hits
        .into_iter()
        .map(|hit| (hit.mbid.clone(), hit))
        .collect();
    let mut entries = Vec::with_capacity(ranked.len());
    for (row, mbid) in ranked.iter().zip(mbids) {
        if let Some(hit) = named.remove(&mbid) {
            entries.push(Entry {
                plays: plays(row)?,
                recordings: vec![mbid],
                hit,
            });
        }
    }
    Ok(Candidates {
        generated_at: now,
        entries,
    })
}

/// As [`read_tracks`] for albums: releases rank in the app database; the mirror
/// maps each to its release group, and releases of one group add up.
pub(crate) async fn read_albums(
    app: &impl PgQuery,
    mirror: &impl PgQuery,
    chart: Chart,
    now: u64,
) -> Result<Candidates<AlbumHit>, StoreError> {
    let ranked = ranked(app, ALBUMS_SQL, chart, now).await?;
    let releases: Vec<String> = ranked
        .iter()
        .map(|row| row.try_get("release_mbid"))
        .collect::<Result<_, _>>()
        .map_err(|_| StoreError)?;
    let groups: HashMap<String, AlbumHit> = mirror
        .query_typed(MIRROR_ALBUMS_SQL, &[(&releases, Type::TEXT_ARRAY)])
        .await
        .map_err(|_| StoreError)?
        .iter()
        .map(|row| Ok((row.try_get("release_mbid")?, album(row)?)))
        .collect::<Result<_, tokio_postgres::Error>>()
        .map_err(|_| StoreError)?;
    let mut entries: Vec<Entry<AlbumHit>> = Vec::new();
    for (row, release) in ranked.iter().zip(&releases) {
        let Some(hit) = groups.get(release) else {
            continue;
        };
        let recordings: Vec<String> = row.try_get("recordings").map_err(|_| StoreError)?;
        match entries.iter_mut().find(|entry| entry.hit.mbid == hit.mbid) {
            Some(entry) => {
                entry.plays += plays(row)?;
                entry.recordings.extend(recordings);
            }
            None => entries.push(Entry {
                plays: plays(row)?,
                hit: hit.clone(),
                recordings,
            }),
        }
    }
    entries.sort_by(|a, b| {
        b.plays
            .cmp(&a.plays)
            .then_with(|| a.hit.mbid.cmp(&b.hit.mbid))
    });
    Ok(Candidates {
        generated_at: now,
        entries,
    })
}

async fn ranked(
    app: &impl PgQuery,
    statement: &str,
    chart: Chart,
    now: u64,
) -> Result<Vec<Row>, StoreError> {
    let since = i64::try_from(now.saturating_sub(chart.window_secs())).map_err(|_| StoreError)?;
    let sql = format!("WITH eligible AS ({ELIGIBLE_SQL}) {statement}");
    app.query_typed(
        &sql,
        &[
            (&since, Type::INT8),
            (&MIN_PLAY_SECONDS, Type::INT4),
            (&MIN_MEMBERS, Type::INT8),
            (&CANDIDATES, Type::INT8),
        ],
    )
    .await
    .map_err(|_| StoreError)
}

fn plays(row: &Row) -> Result<u64, StoreError> {
    let plays: i64 = row.try_get("plays").map_err(|_| StoreError)?;
    u64::try_from(plays).map_err(|_| StoreError)
}

#[cfg(all(test, feature = "postgres-tests"))]
mod postgres_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(mbid: &str) -> TrackHit {
        TrackHit {
            mbid: mbid.into(),
            title: "Time".into(),
            artist_mbid: None,
            artist: None,
            artists: Vec::new(),
            artist_credit: None,
            release_mbid: None,
            release: None,
            year: None,
            duration_ms: None,
            art_url: None,
            available: false,
            track_id: None,
            explicit: None,
        }
    }

    fn entry(mbid: &str, plays: u64) -> Entry<TrackHit> {
        Entry {
            plays,
            hit: hit(mbid),
            recordings: vec![mbid.into()],
        }
    }

    #[test]
    fn routes_are_exactly_the_five_chart_paths() {
        for (path, period) in [
            ("/v1/charts/tracks/day", "day"),
            ("/v1/charts/tracks/week", "week"),
            ("/v1/charts/albums/day", "day"),
            ("/v1/charts/albums/week", "week"),
            ("/v1/charts/trending", "trending"),
        ] {
            assert_eq!(Chart::from_path(path).unwrap().period(), period, "{path}");
        }
        for path in [
            "/v1/charts",
            "/v1/charts/",
            "/v1/charts/tracks",
            "/v1/charts/tracks/month",
            "/v1/charts/trending/",
            "/v1/charts/tracks/day/x",
        ] {
            assert_eq!(Chart::from_path(path), None, "{path}");
        }
    }

    #[test]
    fn the_caller_sees_only_what_they_can_play_in_rank_order() {
        let found = Candidates {
            generated_at: 7,
            entries: vec![entry("a", 9), entry("b", 5), entry("c", 3)],
        };
        let available: Playable = [("a".into(), None), ("c".into(), Some("t-c".into()))].into();
        let body = tracks_response(Chart::TracksWeek, found.clone(), &available);
        assert_eq!(body["period"], "week");
        assert_eq!(body["generated_at"], 7);
        let items = body["items"].as_array().unwrap();
        let shown: Vec<_> = items
            .iter()
            .map(|i| {
                (
                    i["rank"].as_u64().unwrap(),
                    i["plays"].as_u64().unwrap(),
                    i["track"]["mbid"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(shown, [(1, 9, "a"), (2, 3, "c")]);
        assert_eq!(items[1]["track"]["available"], true);
        assert_eq!(items[1]["track"]["track_id"], "t-c");
        // Nothing the caller can play: an empty chart, not an error.
        let none = tracks_response(Chart::TracksDay, found, &Playable::default());
        assert_eq!(none["items"], json!([]));
    }

    #[test]
    fn a_chart_is_capped_and_an_album_needs_one_playable_track() {
        let many = Candidates {
            generated_at: 1,
            entries: (0..80).map(|n| entry(&format!("r{n}"), 100 - n)).collect(),
        };
        let all: Playable = (0..80).map(|n| (format!("r{n}"), None)).collect();
        let body = tracks_response(Chart::TracksDay, many, &all);
        assert_eq!(body["items"].as_array().unwrap().len(), MAX_ITEMS);

        let album = |mbid: &str, recordings: &[&str]| Entry {
            plays: 4,
            hit: AlbumHit {
                mbid: mbid.into(),
                title: "Album".into(),
                r#type: None,
                year: None,
                artist_mbid: None,
                artist: None,
                art_url: format!("/v1/release-groups/{mbid}/art"),
            },
            recordings: recordings.iter().map(|r| r.to_string()).collect(),
        };
        let found = Candidates {
            generated_at: 1,
            entries: vec![album("g1", &["x", "y"]), album("g2", &["z"])],
        };
        let available: Playable = [("y".into(), None)].into();
        let body = albums_response(Chart::AlbumsDay, found.clone(), &available);
        assert_eq!(body["items"].as_array().unwrap().len(), 1);
        assert_eq!(body["items"][0]["album"]["mbid"], "g1");
        assert_eq!(found.recordings(), ["x", "y", "z"]);
    }

    #[test]
    fn the_cached_candidates_survive_a_round_trip() {
        let found = Candidates {
            generated_at: 5,
            entries: vec![entry("a", 3)],
        };
        let json = serde_json::to_string(&found).unwrap();
        assert_eq!(
            serde_json::from_str::<Candidates<TrackHit>>(&json).unwrap(),
            found
        );
    }
}
