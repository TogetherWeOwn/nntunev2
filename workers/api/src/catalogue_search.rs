//! `GET /v1/search`: popularity-ranked search over the MusicBrainz mirror.
//!
//! Hits come from the `mb_search_*` views (migration 0077), scored by trigram
//! similarity of the title and "title artist" text plus the log of the
//! entity's release count. Entities below the views' release-count cut-offs
//! are not searchable: the whole-mirror trigram search that once filled short
//! pages took seconds. Each statement scores the 300 most released names that
//! start with the query, read from the covering prefix indexes without visiting
//! the heap (a trigram match costs a random heap read per row, ~0.7 ms cold);
//! trigram matches join them only where the `.sql` file says. The handler adds
//! `available`.
//!
//! `q` may carry tags (see [`Filters`]); they narrow the same views and the
//! rest of `q` is the free text. A kind a tag cannot describe yields no rows:
//! `track:` has no artists or albums, `label:`, `year:` and `tag:new` have no
//! artists. A genre belongs to an artist, so `genre:` keeps the artist's albums
//! and tracks too.

use futures_util::future::{try_join3, try_join4};
use serde::{Deserialize, Serialize};
use tokio_postgres::{
    types::{ToSql, Type},
    Error, Row,
};

use crate::{
    catalogue::release_art_path,
    catalogue_credit::{Credit, Credited, CreditedArtist},
    handlers::StoreError,
    postgres::PgQuery,
};

mod filters;
pub use filters::Filters;

const SEARCH_MAX_LIMIT: usize = 25;
/// A `playable=1` search reads this many of the best matches, keeps the ones the caller can
/// play and trims to `limit`. The playable lookup then covers only those recordings, never the
/// whole catalogue, and the read is the same cached one every caller shares.
pub(crate) const PLAYABLE_WINDOW: usize = 100;
const ARTISTS_SQL: &str = include_str!("catalogue_search/artists.sql");
const ALBUMS_SQL: &str = include_str!("catalogue_search/albums.sql");
const TRACKS_SQL: &str = include_str!("catalogue_search/tracks.sql");
const RECORDINGS_SQL: &str = include_str!("catalogue_search/recordings.sql");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    /// The whole query as typed, tags included.
    pub q: String,
    /// `q` without its tags.
    pub text: String,
    pub filters: Filters,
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
        let mut key = url::form_urlencoded::Serializer::new(String::new());
        key.append_pair("q", &self.text)
            .append_pair("kinds", &kinds)
            .append_pair("limit", &self.limit.to_string());
        let Filters {
            artist,
            album,
            track,
            genre,
            label,
            years,
            new,
        } = &self.filters;
        for (name, value) in [
            ("artist", artist),
            ("album", album),
            ("track", track),
            ("genre", genre),
            ("label", label),
        ] {
            if let Some(value) = value {
                key.append_pair(name, value);
            }
        }
        if let Some((from, to)) = years {
            key.append_pair("years", &format!("{from}-{to}"));
        }
        if *new {
            key.append_pair("new", "1");
        }
        key.finish()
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
    let (filters, text) = Filters::split(&q);
    (1..=SEARCH_MAX_LIMIT)
        .contains(&limit)
        .then(|| SearchQuery {
            artists: wants("artist"),
            albums: wants("album"),
            tracks: wants("track"),
            limit,
            playable,
            q,
            text,
            filters,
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
    /// Applied per request after the shared cache, never stored in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit: Option<bool>,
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
        self.available = playable.contains(&self.mbid);
        self.track_id = playable.track_id(&self.mbid, self.release_mbid.as_deref());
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

#[derive(Clone, Copy)]
enum Kind {
    Artists,
    Albums,
    Tracks,
}

impl Kind {
    fn statement(self) -> &'static str {
        match self {
            Self::Artists => ARTISTS_SQL,
            Self::Albums => ALBUMS_SQL,
            Self::Tracks => TRACKS_SQL,
        }
    }
}

/// `%value%` as an ILIKE pattern, punctuation as `_` like [`like_pattern`].
fn contains(value: &str) -> String {
    format!("%{}%", like_pattern(value))
}

async fn run<T>(
    db: &impl PgQuery,
    wanted: bool,
    kind: Kind,
    query: &SearchQuery,
    only: Option<&[String]>,
    hit: fn(&Row) -> Result<T, Error>,
) -> Result<Vec<T>, StoreError> {
    if !wanted {
        return Ok(Vec::new());
    }
    let bound = i64::try_from(query.limit).map_err(|_| StoreError)?;
    let pattern = like_pattern(&query.text);
    let filters = &query.filters;
    let [artist, album, track] = [&filters.artist, &filters.album, &filters.track]
        .map(|value| value.as_deref().map(contains));
    let (from, to) = filters.years.map_or((None, None), |(from, to)| {
        (Some(i32::from(from)), Some(i32::from(to)))
    });
    // With a tag the text may sit anywhere in "title artist": the tag has
    // already cut the candidates down.
    let wide = (!filters.is_empty() && !query.text.is_empty()).then(|| contains(&query.text));
    let new = filters.new;
    // A genre or label is a whole name, so no `%`.
    let [genre, label] =
        [&filters.genre, &filters.label].map(|value| value.as_deref().map(like_pattern));
    let base = [
        (&query.text as &(dyn ToSql + Sync), Type::TEXT),
        (&bound, Type::INT8),
        (&pattern, Type::TEXT),
        (&only, Type::TEXT_ARRAY),
    ];
    let own: Vec<(&(dyn ToSql + Sync), Type)> = match kind {
        Kind::Artists => vec![
            (&artist, Type::TEXT),
            (&wide, Type::TEXT),
            (&genre, Type::TEXT),
        ],
        Kind::Albums => vec![
            (&artist, Type::TEXT),
            (&album, Type::TEXT),
            (&from, Type::INT4),
            (&to, Type::INT4),
            (&new, Type::BOOL),
            (&wide, Type::TEXT),
            (&genre, Type::TEXT),
            (&label, Type::TEXT),
        ],
        Kind::Tracks => vec![
            (&artist, Type::TEXT),
            (&album, Type::TEXT),
            (&track, Type::TEXT),
            (&from, Type::INT4),
            (&to, Type::INT4),
            (&new, Type::BOOL),
            (&wide, Type::TEXT),
            (&genre, Type::TEXT),
            (&label, Type::TEXT),
        ],
    };
    let params: Vec<_> = base.into_iter().chain(own).collect();
    db.query_typed(kind.statement(), &params)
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

pub(crate) fn track(row: &Row) -> Result<TrackHit, Error> {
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
        explicit: None,
    })
}

/// The recordings among `mbids` that the mirror knows, as search hits.
pub(crate) async fn recordings(
    db: &impl PgQuery,
    mbids: &[String],
) -> Result<Vec<TrackHit>, StoreError> {
    db.query_typed(RECORDINGS_SQL, &[(&mbids, Type::TEXT_ARRAY)])
        .await
        .map_err(|_| StoreError)?
        .iter()
        .map(track)
        .collect::<Result<_, _>>()
        .map_err(|_| StoreError)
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
    if !query.text.chars().any(char::is_alphanumeric) && query.filters.is_empty() {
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
    let several = query.text.contains(' ');
    let filters = &query.filters;
    let wants_artists = query.artists && filters.fits_artists();
    let wants_albums = query.albums && filters.fits_albums();
    let wants_tracks = query.tracks && filters.fits_tracks(&query.text);
    let (_, artists, albums, tracks) = try_join4(
        word_floor(db, several.then_some("0.8")),
        run(
            db,
            wants_artists,
            Kind::Artists,
            query,
            artists_only,
            artist,
        ),
        run(db, wants_albums, Kind::Albums, query, albums_only, album),
        run(db, wants_tracks, Kind::Tracks, query, tracks_only, track),
    )
    .await?;
    let mut results = SearchResults {
        artists,
        albums,
        tracks,
    };
    // A widened `playable=1` page must not run the second pass for rows nobody will see.
    let page = query.limit.min(SEARCH_MAX_LIMIT);
    let short_albums = wants_albums && results.albums.len() < page;
    let short_tracks = wants_tracks && results.tracks.len() < page;
    if several && (short_albums || short_tracks) {
        let (_, albums, tracks) = try_join3(
            word_floor(db, Some("0.6")),
            run(db, short_albums, Kind::Albums, query, albums_only, album),
            run(db, short_tracks, Kind::Tracks, query, tracks_only, track),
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
