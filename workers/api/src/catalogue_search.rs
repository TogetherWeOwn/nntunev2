use futures_util::future::{try_join3, try_join4};
use serde::{Deserialize, Serialize};
use tokio_postgres::{
    types::{ToSql, Type},
    Error, Row,
};
use unicode_normalization::UnicodeNormalization;

use crate::{
    catalogue::release_art_path,
    catalogue_credit::{Credit, Credited, CreditedArtist},
    handlers::StoreError,
    postgres::PgQuery,
};

mod filters;
pub use filters::Filters;
#[cfg(all(test, feature = "postgres-tests"))]
mod postgres_tests;

const SEARCH_MAX_LIMIT: usize = 25;
pub(crate) const PLAYABLE_WINDOW: usize = 100;
/// Of those, the artists a `playable=1` search checks for something to play.
pub(crate) const PLAYABLE_ARTISTS: usize = SEARCH_MAX_LIMIT;
const ARTISTS_SQL: &str = include_str!("catalogue_search/artists.sql");
const ALBUMS_SQL: &str = include_str!("catalogue_search/albums.sql");
const TRACKS_SQL: &str = include_str!("catalogue_search/tracks.sql");
const RECORDINGS_SQL: &str = include_str!("catalogue_search/recordings.sql");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub q: String,
    pub text: String,
    pub filters: Filters,
    pub artists: bool,
    pub albums: bool,
    pub tracks: bool,
    pub limit: usize,
    pub playable: bool,
}

impl SearchQuery {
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

/// What was typed, with single spaces and in the form MusicBrainz stores (NFC): text copied from
/// a file name or a PDF can spell "é" as "e" and a combining accent, which PostgreSQL tells apart.
pub(crate) fn typed(value: &str) -> String {
    let words: Vec<&str> = value.split_whitespace().collect();
    words.join(" ").nfc().collect()
}

pub fn parse_search_query(raw: &str) -> Option<SearchQuery> {
    let (mut q, mut limit, mut types, mut playable) = (None, None, Vec::new(), false);
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        match &*name {
            "q" if q.is_none() => q = Some(typed(&value)),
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
    #[serde(default)]
    pub artists: Vec<CreditedArtist>,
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

/// Marks with several spellings: MusicBrainz stores "Anti‐Hero" with U+2010 and "n’" with
/// U+2019. Each group matches itself and no other.
const MARKS: [&str; 3] = ["-‐‑‒–—―−－", "'’‘′`´＇", "\"“”″＂"];

/// Every way to spell `c` when it is punctuation: its group of marks, else its ASCII and
/// full-width forms.
fn spellings(c: char) -> Option<String> {
    if let Some(group) = MARKS.iter().find(|group| group.contains(c)) {
        return Some((*group).to_owned());
    }
    // A full-width form sits 0xFEE0 above its ASCII one.
    let ascii = match c {
        '！'..='～' => char::from_u32(u32::from(c) - 0xFEE0)?,
        _ => c,
    };
    if !ascii.is_ascii_punctuation() {
        return None;
    }
    Some(
        [ascii, char::from_u32(u32::from(ascii) + 0xFEE0)?]
            .iter()
            .collect(),
    )
}

/// Leading punctuation is dropped: a pattern opening with `_` scans every row.
/// Keep İ distinct from a literal i plus combining dot until we build the patterns.
pub(crate) fn searched(q: &str) -> String {
    let q = q.trim_start_matches(|c: char| !c.is_alphanumeric());
    if !q.contains('İ') {
        return q.to_lowercase();
    }
    q.split('İ')
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join("İ")
}

/// PostgreSQL lowercases NFC names without recomposing them. For example, H plus
/// a line below becomes two characters, while lowercase ẖ is one.
fn lower_variant(c: char) -> Option<String> {
    if c.is_ascii() || c.to_uppercase().count() == 1 {
        return None;
    }
    // Uppercase only the base. Full uppercase turns a Greek iota subscript
    // into a separate capital iota, which cannot compose back into the vowel.
    let mut parts = std::iter::once(c).nfd();
    let lower: String = parts
        .next()?
        .to_uppercase()
        .chain(parts)
        .nfc()
        .flat_map(char::to_lowercase)
        .collect();
    (lower.chars().count() > 1 && lower.nfc().eq([c])).then_some(lower)
}

/// Keep the first letter literal for the prefix index. `prefix_hits` reads
/// both spellings when a capital and its lowercase form compose differently.
pub(crate) fn like_pattern(q: &str) -> String {
    like(q, true)
}

fn like(q: &str, indexed_prefix: bool) -> String {
    let mut pattern = String::new();
    for c in searched(q).chars() {
        // lower('İ') is i on English libc and i plus a dot on English ICU.
        // LIKE has no optional character. The exact pattern checks the original name.
        if c == 'İ' {
            pattern.push_str("i%");
        } else if (!indexed_prefix || !pattern.is_empty()) && lower_variant(c).is_some() {
            pattern.push_str("_%");
        } else {
            pattern.push(if spellings(c).is_some() { '_' } else { c });
        }
    }
    pattern
}

/// Check the original spelling so wildcards cannot match unrelated letters or marks.
pub(crate) fn exact_pattern(q: &str) -> Option<String> {
    let q = searched(q);
    let needs_exact = q
        .chars()
        .any(|c| c == 'İ' || spellings(c).is_some() || lower_variant(c).is_some());
    needs_exact.then(|| {
        let mut pattern = String::new();
        for c in q.chars() {
            if let Some(other) = lower_variant(c) {
                pattern.push_str(&format!("(?:{c}|{other})"));
                continue;
            }
            let Some(all) = spellings(c) else {
                match c {
                    'İ' => pattern.push_str("(?:İ|i\u{307}?)"),
                    'i' => pattern.push_str("[iİ]"),
                    _ => pattern.push(c),
                }
                continue;
            };
            pattern.push('[');
            for spelling in all.chars() {
                // Inside brackets a backslash keeps ASCII punctuation literal.
                if spelling.is_ascii_punctuation() {
                    pattern.push('\\');
                }
                pattern.push(spelling);
            }
            pattern.push(']');
        }
        pattern
    })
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

fn contains(value: &str) -> String {
    format!("%{}%", like(value, false))
}

async fn run<T: PartialEq>(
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
    let filters = &query.filters;
    let [artist, album, track] = [&filters.artist, &filters.album, &filters.track]
        .map(|value| value.as_deref().map(contains));
    let (from, to) = filters.years.map_or((None, None), |(from, to)| {
        (Some(i32::from(from)), Some(i32::from(to)))
    });
    let wide = (!filters.is_empty() && !query.text.is_empty()).then(|| contains(&query.text));
    let new = filters.new;
    let [genre, label] =
        [&filters.genre, &filters.label].map(|value| value.as_deref().map(|q| like(q, false)));
    let text_exact = exact_pattern(&query.text);
    let [artist_exact, album_exact, track_exact, genre_exact, label_exact] = [
        &filters.artist,
        &filters.album,
        &filters.track,
        &filters.genre,
        &filters.label,
    ]
    .map(|value| value.as_deref().and_then(exact_pattern));
    let artist_text;
    let own: Vec<(&(dyn ToSql + Sync), Type)> = match kind {
        Kind::Artists => {
            artist_text = searched(&query.text);
            vec![
                (&artist, Type::TEXT),
                (&wide, Type::TEXT),
                (&genre, Type::TEXT),
                (&text_exact, Type::TEXT),
                (&artist_exact, Type::TEXT),
                (&genre_exact, Type::TEXT),
                (&artist_text, Type::TEXT),
            ]
        }
        Kind::Albums => vec![
            (&artist, Type::TEXT),
            (&album, Type::TEXT),
            (&from, Type::INT4),
            (&to, Type::INT4),
            (&new, Type::BOOL),
            (&wide, Type::TEXT),
            (&genre, Type::TEXT),
            (&label, Type::TEXT),
            (&text_exact, Type::TEXT),
            (&artist_exact, Type::TEXT),
            (&album_exact, Type::TEXT),
            (&genre_exact, Type::TEXT),
            (&label_exact, Type::TEXT),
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
            (&text_exact, Type::TEXT),
            (&artist_exact, Type::TEXT),
            (&album_exact, Type::TEXT),
            (&track_exact, Type::TEXT),
            (&genre_exact, Type::TEXT),
            (&label_exact, Type::TEXT),
        ],
    };
    let mut found = prefix_hits(like_pattern(&query.text), hit, async |pattern| {
        let base = [
            (&query.text as &(dyn ToSql + Sync), Type::TEXT),
            (&bound, Type::INT8),
            (&pattern, Type::TEXT),
            (&only, Type::TEXT_ARRAY),
        ];
        let params: Vec<_> = base.into_iter().chain(own.iter().cloned()).collect();
        db.query_typed(kind.statement(), &params).await
    })
    .await?;
    found.truncate(query.limit);
    Ok(found)
}

/// Each prefix supplies its best candidates. A fuzzy hit can also be an exact
/// hit in the other read, so keep its highest score before applying limits.
pub(crate) async fn prefix_hits<T: PartialEq>(
    pattern: String,
    hit: fn(&Row) -> Result<T, Error>,
    read: impl AsyncFn(String) -> Result<Vec<Row>, Error>,
) -> Result<Vec<T>, StoreError> {
    let mut chars = pattern.chars();
    let alternate = chars.next().and_then(lower_variant).map(|mut other| {
        other.push_str(chars.as_str());
        other
    });
    let rows = read(pattern).await.map_err(|_| StoreError)?;
    let Some(other) = alternate else {
        return rows
            .iter()
            .map(hit)
            .collect::<Result<_, _>>()
            .map_err(|_| StoreError);
    };
    let extra = read(other).await.map_err(|_| StoreError)?;
    let mut ranked = Vec::new();
    for row in rows.iter().chain(&extra) {
        let score: f64 = row.try_get("score").map_err(|_| StoreError)?;
        ranked.push((score, hit(row).map_err(|_| StoreError)?));
    }
    // Stable sort preserves SQL ordering within each prefix on equal scores.
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut found = Vec::new();
    for (_, item) in ranked {
        if !found.contains(&item) {
            found.push(item);
        }
    }
    Ok(found)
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
