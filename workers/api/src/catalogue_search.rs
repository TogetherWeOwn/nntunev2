//! `GET /v1/search`: trigram search over the whole MusicBrainz mirror.
//!
//! Albums are release groups reached through `mb_release.title` (no index
//! on `mb_release_group.name`); tracks carry the artist of their canonical
//! release (`mb_recording_artist` is empty). The handler adds `available`.

use serde::Serialize;
use tokio_postgres::{types::Type, Error, Row};

use crate::{catalogue::release_art_path, handlers::StoreError, postgres::PgQuery};

const SEARCH_MAX_LIMIT: usize = 25;
/// `pg_trgm.similarity_threshold` floors as in `workers/mb`: a floor that fills
/// the page is exact, and higher floors let the GIN index skip rechecks.
const SEARCH_FLOORS: [&str; 4] = ["0.7", "0.5", "0.4", "0.3"];

const ARTISTS_SQL: &str = "SELECT mbid::text AS mbid, name, type, country::text AS country \
     FROM mb_artist WHERE name % $1 \
     ORDER BY similarity(name, $1) DESC, name ASC, mbid ASC LIMIT $2";
const ALBUMS_SQL: &str = "SELECT g.mbid::text AS mbid, g.name AS title, g.\"type\" AS type, \
     h.year, g.artist_mbid::text AS artist_mbid, a.name AS artist \
     FROM (SELECT r.release_group_mbid AS gid, max(similarity(r.title, $1)) AS score, \
       min(r.year) AS year FROM mb_release r \
       WHERE r.title % $1 AND r.release_group_mbid IS NOT NULL \
       GROUP BY r.release_group_mbid ORDER BY score DESC, gid ASC LIMIT $2) h \
     JOIN mb_release_group g ON g.mbid = h.gid LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid \
     ORDER BY h.score DESC, g.name ASC, g.mbid ASC";
const TRACKS_SQL: &str =
    "SELECT h.mbid::text AS mbid, h.title, rel.artist_mbid::text AS artist_mbid, \
     a.name AS artist, h.release_mbid::text AS release_mbid, rel.title AS release_title, \
     rel.year, h.duration_ms \
     FROM (SELECT mbid, title, release_mbid, duration_ms, similarity(title, $1) AS score \
       FROM mb_recording WHERE title % $1 ORDER BY score DESC, title ASC, mbid ASC LIMIT $2) h \
     LEFT JOIN mb_release rel ON rel.mbid = h.release_mbid \
     LEFT JOIN mb_artist a ON a.mbid = rel.artist_mbid \
     ORDER BY h.score DESC, h.title ASC, h.mbid ASC";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub q: String,
    pub artists: bool,
    pub albums: bool,
    pub tracks: bool,
    pub limit: usize,
}

/// Parse the raw query string: `q` once (2 to 100 characters, no control
/// characters), `type` any number of times (`artist`, `album`, `track`; none
/// means all), `limit` once (1 to 25, default 10); anything else is refused.
pub fn parse_search_query(raw: &str) -> Option<SearchQuery> {
    let (mut q, mut limit, mut types) = (None, None, Vec::new());
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        match &*name {
            "q" if q.is_none() => q = Some(value.split_whitespace().collect::<Vec<_>>().join(" ")),
            "limit" if limit.is_none() && value.bytes().all(|b| b.is_ascii_digit()) => {
                limit = Some(value.parse().unwrap_or(0))
            }
            "type" if matches!(&*value, "artist" | "album" | "track") => types.push(value),
            _ => return None,
        }
    }
    let q =
        q.filter(|q| (2..=100).contains(&q.chars().count()) && !q.contains(char::is_control))?;
    let wants = |kind: &str| types.is_empty() || types.iter().any(|t| t == kind);
    let limit = limit.unwrap_or(10);
    (1..=SEARCH_MAX_LIMIT)
        .contains(&limit)
        .then(|| SearchQuery {
            artists: wants("artist"),
            albums: wants("album"),
            tracks: wants("track"),
            limit,
            q,
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArtistHit {
    pub mbid: String,
    pub name: String,
    pub r#type: Option<String>,
    pub country: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AlbumHit {
    pub mbid: String,
    pub title: String,
    pub r#type: Option<String>,
    pub year: Option<i16>,
    pub artist_mbid: Option<String>,
    pub artist: Option<String>,
    pub art_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrackHit {
    pub mbid: String,
    pub title: String,
    pub artist_mbid: Option<String>,
    pub artist: Option<String>,
    pub release_mbid: Option<String>,
    pub release: Option<String>,
    pub year: Option<i16>,
    pub duration_ms: Option<i32>,
    pub art_url: Option<String>,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
}

impl TrackHit {
    pub fn set_playable(&mut self, playable: &crate::catalogue::Playable) {
        self.available = playable.contains_key(&self.mbid);
        self.track_id = playable.get(&self.mbid).cloned().flatten();
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchResults {
    pub artists: Vec<ArtistHit>,
    pub albums: Vec<AlbumHit>,
    pub tracks: Vec<TrackHit>,
}

/// Run `statement` at each floor until one fills the page, else take the last
/// floor's page. The floor is transaction-local (`set_config(.., true)`).
async fn tiered<T>(
    db: &impl PgQuery,
    statement: &str,
    query: &SearchQuery,
    hit: fn(&Row) -> Result<T, Error>,
) -> Result<Vec<T>, StoreError> {
    let bound = i64::try_from(query.limit).map_err(|_| StoreError)?;
    let mut rows = Vec::new();
    for floor in SEARCH_FLOORS {
        let set = "SELECT set_config('pg_trgm.similarity_threshold', $1, true)";
        db.query_typed(set, &[(&floor, Type::TEXT)])
            .await
            .map_err(|_| StoreError)?;
        rows = db
            .query_typed(statement, &[(&query.q, Type::TEXT), (&bound, Type::INT8)])
            .await
            .map_err(|_| StoreError)?;
        if rows.len() >= query.limit {
            break;
        }
    }
    rows.iter()
        .map(hit)
        .collect::<Result<_, _>>()
        .map_err(|_| StoreError)
}

pub(crate) fn artist(row: &Row) -> Result<ArtistHit, Error> {
    Ok(ArtistHit {
        mbid: row.try_get("mbid")?,
        name: row.try_get("name")?,
        r#type: row.try_get("type")?,
        country: row.try_get("country")?,
    })
}

pub(crate) fn album(row: &Row) -> Result<AlbumHit, Error> {
    let mbid: String = row.try_get("mbid")?;
    Ok(AlbumHit {
        art_url: format!("/v1/release-groups/{mbid}/art"),
        title: row.try_get("title")?,
        r#type: row.try_get("type")?,
        year: row.try_get("year")?,
        artist_mbid: row.try_get("artist_mbid")?,
        artist: row.try_get("artist")?,
        mbid,
    })
}

fn track(row: &Row) -> Result<TrackHit, Error> {
    let release_mbid: Option<String> = row.try_get("release_mbid")?;
    Ok(TrackHit {
        mbid: row.try_get("mbid")?,
        title: row.try_get("title")?,
        artist_mbid: row.try_get("artist_mbid")?,
        artist: row.try_get("artist")?,
        art_url: release_mbid.as_deref().and_then(release_art_path),
        release_mbid,
        release: row.try_get("release_title")?,
        year: row.try_get("year")?,
        duration_ms: row.try_get("duration_ms")?,
        available: false,
        track_id: None,
    })
}

/// Search the kinds `query` asks for on one mirror transaction.
pub(crate) async fn search_mirror(
    db: &impl PgQuery,
    query: &SearchQuery,
) -> Result<SearchResults, StoreError> {
    let mut results = SearchResults::default();
    if query.artists {
        results.artists = tiered(db, ARTISTS_SQL, query, artist).await?;
    }
    if query.albums {
        results.albums = tiered(db, ALBUMS_SQL, query, album).await?;
    }
    if query.tracks {
        results.tracks = tiered(db, TRACKS_SQL, query, track).await?;
    }
    Ok(results)
}
