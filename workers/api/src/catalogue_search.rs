//! `GET /v1/search`: popularity-ranked search over the MusicBrainz mirror.
//!
//! Hits come from the `mb_search_*` views (migration 0077), scored by trigram
//! similarity of the title and "title artist" text plus the log of the
//! entity's release count. Entities below the views' release-count cut-offs
//! are not searchable: the whole-mirror trigram search that once filled short
//! pages took seconds. The handler adds `available`.

use futures_util::future::{try_join3, try_join4};
use serde::{Deserialize, Serialize};
use tokio_postgres::{types::Type, Error, Row};

use crate::{
    catalogue::release_art_path,
    catalogue_credit::{Credit, Credited, CreditedArtist},
    handlers::StoreError,
    postgres::PgQuery,
};

const SEARCH_MAX_LIMIT: usize = 25;
const ARTISTS_SQL: &str = include_str!("catalogue_search/artists.sql");
const ALBUMS_SQL: &str = include_str!("catalogue_search/albums.sql");
const TRACKS_SQL: &str = include_str!("catalogue_search/tracks.sql");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub q: String,
    pub artists: bool,
    pub albums: bool,
    pub tracks: bool,
    pub limit: usize,
    /// `playable=1`: only what the caller can play now.
    pub playable: bool,
}

impl SearchQuery {
    /// Everything [`search_mirror`] reads, and nothing about the caller.
    pub(crate) fn cache_key(&self) -> String {
        let kinds: String = [self.artists, self.albums, self.tracks]
            .map(|wanted| if wanted { '1' } else { '0' })
            .iter()
            .collect();
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", &self.q)
            .append_pair("kinds", &kinds)
            .append_pair("limit", &self.limit.to_string())
            .finish()
    }
}

/// Parse the raw query string: `q` once (2 to 100 characters, no control
/// characters), `type` any number of times (`artist`, `album`, `track`; none
/// means all), `limit` once (1 to 25, default 10), `playable` once (`1`);
/// anything else is refused.
pub fn parse_search_query(raw: &str) -> Option<SearchQuery> {
    let (mut q, mut limit, mut types, mut playable) = (None, None, Vec::new(), false);
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        match &*name {
            "q" if q.is_none() => q = Some(value.split_whitespace().collect::<Vec<_>>().join(" ")),
            "limit" if limit.is_none() && value.bytes().all(|b| b.is_ascii_digit()) => {
                limit = Some(value.parse().unwrap_or(0))
            }
            "type" if matches!(&*value, "artist" | "album" | "track") => types.push(value),
            "playable" if !playable && value == "1" => playable = true,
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
            playable,
            q,
        })
}

/// The release groups and artists that hold any of some recordings: the albums
/// and artists a playable-only read keeps.
pub(crate) struct Only {
    pub recordings: Vec<String>,
    pub groups: Vec<String>,
    pub artists: Vec<String>,
}

const ONLY_SQL: &str = "SELECT \
     coalesce(array_agg(DISTINCT r.release_group_mbid::text) \
       FILTER (WHERE r.release_group_mbid IS NOT NULL), '{}') AS groups, \
     coalesce(array_agg(DISTINCT r.artist_mbid::text) \
       FILTER (WHERE r.artist_mbid IS NOT NULL), '{}') AS artists \
     FROM mb_track t JOIN mb_release r ON r.mbid = t.release_mbid \
     WHERE t.recording_mbid = ANY($1::text[]::uuid[])";

impl Only {
    pub(crate) async fn read(db: &impl PgQuery, recordings: &[String]) -> Result<Self, StoreError> {
        let rows = db
            .query_typed(ONLY_SQL, &[(&recordings, Type::TEXT_ARRAY)])
            .await
            .map_err(|_| StoreError)?;
        let row = rows.first().ok_or(StoreError)?;
        Ok(Self {
            recordings: recordings.to_vec(),
            groups: row.try_get("groups").map_err(|_| StoreError)?,
            artists: row.try_get("artists").map_err(|_| StoreError)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistHit {
    pub mbid: String,
    pub name: String,
    pub r#type: Option<String>,
    pub country: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumHit {
    pub mbid: String,
    pub title: String,
    pub r#type: Option<String>,
    pub year: Option<i16>,
    pub artist_mbid: Option<String>,
    pub artist: Option<String>,
    pub art_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackHit {
    pub mbid: String,
    pub title: String,
    pub artist_mbid: Option<String>,
    pub artist: Option<String>,
    /// Every credited artist, in order; `artist` stays the release artist.
    #[serde(default)]
    pub artists: Vec<CreditedArtist>,
    /// `artists` as MusicBrainz writes them: "A, B & C".
    #[serde(default)]
    pub artist_credit: Option<String>,
    pub release_mbid: Option<String>,
    pub release: Option<String>,
    pub year: Option<i16>,
    pub duration_ms: Option<i32>,
    pub art_url: Option<String>,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
}

impl Credited for TrackHit {
    fn recording(&self) -> Option<&str> {
        Some(&self.mbid)
    }

    fn set_credit(&mut self, credit: Credit) {
        (self.artists, self.artist_credit) = (credit.artists, credit.artist_credit);
    }
}

impl TrackHit {
    pub fn set_playable(&mut self, playable: &crate::catalogue::Playable) {
        self.available = playable.contains_key(&self.mbid);
        self.track_id = playable.get(&self.mbid).cloned().flatten();
    }
}

/// Playable tracks first, each group kept in order. A stable sort on the flag
/// would add a whole sort instantiation to the browser playback Wasm.
pub(crate) fn playable_first(tracks: Vec<TrackHit>) -> Vec<TrackHit> {
    let (mut playable, rest): (Vec<_>, Vec<_>) = tracks.into_iter().partition(|t| t.available);
    playable.extend(rest);
    playable
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResults {
    pub artists: Vec<ArtistHit>,
    pub albums: Vec<AlbumHit>,
    pub tracks: Vec<TrackHit>,
}

/// `q` lowered, with punctuation as LIKE `_`: MusicBrainz stores "Anti‐Hero"
/// with U+2010 and "n’" with U+2019, so a typed "anti-hero" or "n'" must match.
/// Leading punctuation is dropped: a pattern opening with `_` scans every row.
pub(crate) fn like_pattern(q: &str) -> String {
    q.trim_start_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

async fn run<T>(
    db: &impl PgQuery,
    wanted: bool,
    statement: &str,
    query: &SearchQuery,
    only: Option<&[String]>,
    hit: fn(&Row) -> Result<T, Error>,
) -> Result<Vec<T>, StoreError> {
    if !wanted {
        return Ok(Vec::new());
    }
    let bound = i64::try_from(query.limit).map_err(|_| StoreError)?;
    let pattern = like_pattern(&query.q);
    db.query_typed(
        statement,
        &[
            (&query.q, Type::TEXT),
            (&bound, Type::INT8),
            (&pattern, Type::TEXT),
            (&only, Type::TEXT_ARRAY),
        ],
    )
    .await
    .map_err(|_| StoreError)?
    .iter()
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
    let artist_mbid: Option<String> = row.try_get("artist_mbid")?;
    let artist: Option<String> = row.try_get("artist")?;
    let Credit {
        artists,
        artist_credit,
    } = Credit::single(artist_mbid.as_deref(), artist.as_deref());
    Ok(TrackHit {
        mbid: row.try_get("mbid")?,
        title: row.try_get("title")?,
        artist_mbid,
        artist,
        artists,
        artist_credit,
        art_url: release_mbid.as_deref().and_then(release_art_path),
        release_mbid,
        release: row.try_get("release_title")?,
        year: row.try_get("year")?,
        duration_ms: row.try_get("duration_ms")?,
        available: false,
        track_id: None,
    })
}

async fn word_floor(db: &impl PgQuery, floor: Option<&str>) -> Result<(), StoreError> {
    let Some(floor) = floor else {
        return Ok(());
    };
    let set = "SELECT set_config('pg_trgm.word_similarity_threshold', $1, true)";
    db.query_typed(set, &[(&floor, Type::TEXT)])
        .await
        .map(drop)
        .map_err(|_| StoreError)
}

/// Search the kinds `query` asks for on one mirror transaction, each pass in
/// one flight: the floor is sent first, so it applies to the searches behind
/// it. Several words try a high `<%` floor first: at the 0.6 default "love me"
/// scored 14k albums and 40k tracks (1.3 s). A short page retries at the
/// default.
pub(crate) async fn search_mirror(
    db: &impl PgQuery,
    query: &SearchQuery,
    only: Option<&[String]>,
) -> Result<SearchResults, StoreError> {
    if !query.q.chars().any(char::is_alphanumeric) {
        return Ok(SearchResults::default());
    }
    let only = match only {
        Some(recordings) => Some(Only::read(db, recordings).await?),
        None => None,
    };
    let keep = |pick: fn(&Only) -> &[String]| only.as_ref().map(pick);
    let (artists_only, albums_only, tracks_only) = (
        keep(|o| &o.artists),
        keep(|o| &o.groups),
        keep(|o| &o.recordings),
    );
    let several = query.q.contains(' ');
    let (_, artists, albums, tracks) = try_join4(
        word_floor(db, several.then_some("0.8")),
        run(db, query.artists, ARTISTS_SQL, query, artists_only, artist),
        run(db, query.albums, ALBUMS_SQL, query, albums_only, album),
        run(db, query.tracks, TRACKS_SQL, query, tracks_only, track),
    )
    .await?;
    let mut results = SearchResults {
        artists,
        albums,
        tracks,
    };
    let short_albums = query.albums && results.albums.len() < query.limit;
    let short_tracks = query.tracks && results.tracks.len() < query.limit;
    if several && (short_albums || short_tracks) {
        let (_, albums, tracks) = try_join3(
            word_floor(db, Some("0.6")),
            run(db, short_albums, ALBUMS_SQL, query, albums_only, album),
            run(db, short_tracks, TRACKS_SQL, query, tracks_only, track),
        )
        .await?;
        if short_albums {
            results.albums = albums;
        }
        if short_tracks {
            results.tracks = tracks;
        }
    }
    Ok(results)
}
