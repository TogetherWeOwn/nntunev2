use futures_util::future::{try_join, try_join3, try_join4};
use serde::{Deserialize, Serialize};
use tokio_postgres::{
    error::SqlState,
    types::{ToSql, Type},
    Error, Row,
};
use unicode_normalization::UnicodeNormalization;

use crate::{
    catalogue::{release_art_path, Audio, Playable, ReleasePosition, TrackTitles},
    catalogue_credit::{Credit, Credited, CreditedArtist},
    handlers::StoreError,
    postgres::{MirrorQuery, PgQuery},
};

mod filters;
pub use filters::Filters;
#[cfg(all(test, feature = "postgres-tests"))]
mod postgres_tests;

const SEARCH_MAX_LIMIT: usize = 25;
pub(crate) const PLAYABLE_WINDOW: usize = 100;
/// Of those, the artists a `playable=1` search checks for something to play.
pub(crate) const PLAYABLE_ARTISTS: usize = SEARCH_MAX_LIMIT;

// These search queries use whole-line -- comments for documentation and inline
// /* ... */ markers to select query variants. Only the latter ship to the Worker.
// Keep each SQL literal on one line so a line of data cannot look like a comment.
const fn search_sql<const N: usize>(source: &str) -> ([u8; N], usize) {
    let mut input = source.as_bytes();
    let mut output = [0; N];
    let mut used = 0;
    while !input.is_empty() {
        let mut end = 0;
        while end < input.len() && input[end] != b'\n' {
            end += 1;
        }
        let (line, rest) = input.split_at(if end < input.len() { end + 1 } else { end });
        input = rest;
        if !matches!(line.trim_ascii_start(), [b'-', b'-', ..]) {
            let (_, tail) = output.split_at_mut(used);
            tail.split_at_mut(line.len()).0.copy_from_slice(line);
            used += line.len();
        }
    }
    (output, used)
}

macro_rules! search_statement {
    ($source:expr) => {{
        const SOURCE: &str = $source;
        const SQL: ([u8; SOURCE.len()], usize) = search_sql(SOURCE);
        match std::str::from_utf8(SQL.0.split_at(SQL.1).0) {
            Ok(sql) => sql,
            Err(_) => panic!("invalid SQL"),
        }
    }};
}

const ARTISTS_SQL: &str = search_statement!(include_str!("catalogue_search/artists.sql"));
const ALBUMS_SQL: &str = search_statement!(include_str!("catalogue_search/albums.sql"));
const UNICODE_ALBUMS_SQL: &str =
    search_statement!(include_str!("catalogue_search/albums_unicode.sql"));
const TRACKS_SQL: &str = search_statement!(include_str!("catalogue_search/tracks.sql"));
/// The word similarity a row needs to match. A kind's strict rows are the answer when they fill a
/// page, its loose ones otherwise.
const STRICT: &str = "0.8";
const LOOSE: &str = "0.6";
/// This many distinct words seldom fill a page at [`STRICT`]. Repeats add little selectivity.
/// Every strict match is also a loose one, so a short loose page needs no strict read.
const LONG_SEARCH_WORDS: usize = 5;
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

/// Collapse whitespace and compose accents before counting code points and parsing tags.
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
    /// Disc and track on `release_mbid`: of the copy that plays, or of a row found by that
    /// edition's own title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<(i16, i16)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) other_prints: Vec<OtherPrint>,
}

impl Credited for TrackHit {
    fn recording(&self) -> Option<&str> {
        Some(&self.mbid)
    }

    fn set_credit(&mut self, credit: Credit) {
        (self.artists, self.artist_credit) = (credit.artists, credit.artist_credit);
    }
}

/// Other copies with the very same printed title. Cached with the mirror row,
/// consumed when the caller's audio is known and never sent in the response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OtherPrint {
    pub release_mbid: String,
    pub position: (i16, i16),
    pub release: Option<String>,
    pub year: Option<i16>,
    pub group_mbid: Option<String>,
}

/// Prefer the ranked print, then its identical alternatives in release and position
/// order. A recording-level hit without a position retains its usual fallback.
pub(crate) fn playable_copy<'a, 'p>(
    playable: &'a Playable,
    mbid: &str,
    release: Option<&str>,
    position: Option<(i16, i16)>,
    others: &'p [OtherPrint],
) -> Option<(&'a Audio, Option<&'p OtherPrint>)> {
    let (Some(release), Some(at)) = (release, position) else {
        return playable.audio(mbid, release).map(|copy| (copy, None));
    };
    let placed = |release, (medium_no, track_no)| {
        ReleasePosition {
            recording: mbid,
            release,
            medium_no,
            track_no,
        }
        .audio(playable)
    };
    if let Some(copy) = placed(release, at) {
        return Some((copy, None));
    }
    others.iter().find_map(|print| {
        placed(&print.release_mbid, print.position).map(|copy| (copy, Some(print)))
    })
}

#[derive(Clone, Copy)]
pub(crate) enum TitleSource {
    SearchMatch,
    PlayingCopy,
}

impl TrackHit {
    pub fn set_playable(&mut self, playable: &Playable) {
        let others = std::mem::take(&mut self.other_prints);
        let selected = playable_copy(
            playable,
            &self.mbid,
            self.release_mbid.as_deref(),
            self.position,
            &others,
        );
        self.available = selected.is_some();
        self.track_id = selected.and_then(|(copy, _)| copy.track_id.clone());
        if let Some((_, Some(print))) = selected {
            self.release_mbid = Some(print.release_mbid.clone());
            self.art_url = release_art_path(&print.release_mbid);
            self.release.clone_from(&print.release);
            self.year = print.year;
            self.position = Some(print.position);
        }
    }

    /// [`Self::set_playable`], and shows the release, cover and place of the copy that plays.
    /// A release other than the row's has no title until [`Self::set_title`].
    pub(crate) fn show_playing(&mut self, playable: &crate::catalogue::Playable) {
        let edition = self.position.is_some();
        self.set_playable(playable);
        if edition {
            return;
        }
        let playing = playable.audio(&self.mbid, self.release_mbid.as_deref());
        if let Some(release) = playing.and_then(|a| a.release.clone()) {
            self.position = playing.and_then(|a| a.position);
            if self.release_mbid.as_ref() != Some(&release) {
                (self.release, self.year) = (None, None);
                self.art_url = release_art_path(&release);
                self.release_mbid = Some(release);
            }
        }
    }

    /// A release the catalogue does not know gives the song no album, cover or place.
    pub(crate) fn set_title(&mut self, titles: &crate::catalogue_detail::Titles) {
        self.apply_titles(titles, TitleSource::PlayingCopy);
    }

    pub(crate) fn apply_titles(
        &mut self,
        titles: &crate::catalogue_detail::Titles,
        source: TitleSource,
    ) {
        if let Some((title, duration_ms, release, recording)) = titles.get(&self.mbid) {
            match source {
                // A recording match can play from a differently named print. Its
                // position belongs to that other title, not the search result.
                TitleSource::SearchMatch if self.title == *recording && self.title != *title => {
                    self.position = None
                }
                _ => self.title.clone_from(title),
            }
            self.duration_ms = *duration_ms;
            self.release.clone_from(release);
            if release.is_none() {
                (self.release_mbid, self.art_url, self.position) = (None, None, None);
            }
        }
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

/// The marks a title is also looked up behind when the query opens with none, so `heroes` finds
/// “Heroes”. Each costs an index lookup, so this holds only those titles often open with.
const OPENINGS: &str = "\"“”„«'‘’([{<「『【《（#$¿¡*.…+-‐–—@&/~_!?♥";

/// The marks to look titles up behind, as `q` drops its own ([`searched`]): the ones `q` opens with,
/// in each of their spellings, else each of [`OPENINGS`].
pub(crate) fn openings(q: &str) -> Vec<String> {
    let typed = q.chars().take_while(|c| !c.is_alphanumeric());
    let runs = typed.fold(vec![String::new()], |runs, c| {
        // Many marks in a row stay as typed past this many spellings.
        let all = spellings(c).filter(|all| runs.len() * all.chars().count() <= 64);
        let all = all.unwrap_or_else(|| c.to_string());
        let longer = |run: &String| all.chars().map(|c| format!("{run}{c}")).collect::<Vec<_>>();
        runs.iter().flat_map(longer).collect()
    });
    if runs.iter().any(|run| !run.is_empty()) {
        return runs;
    }
    let singles = OPENINGS.chars().map(String::from);
    singles.chain(["...".to_owned()]).collect()
}

/// Whether `q` has no letter or digit ("!!!"). Its marks are then all there is to match, and it has no
/// trigrams, so a fuzzy read for it would scan everything.
pub(crate) fn only_marks(q: &str) -> bool {
    !q.chars().any(char::is_alphanumeric)
}

/// `q` as the LIKE pattern that takes its marks as typed, so one of [`only_marks`] still uses the index.
pub(crate) fn literal_pattern(q: &str) -> String {
    let mut pattern = String::new();
    for c in q.to_lowercase().chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern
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

/// Keep the first letter literal for the prefix index. `prefixes` reads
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
    needs_exact.then(|| literal_regex(&q))
}

fn literal_regex(q: &str) -> String {
    let mut pattern = String::new();
    for c in q.chars() {
        if let Some(other) = lower_variant(c) {
            pattern.push_str(&format!("(?:{c}|{other})"));
            continue;
        }
        let Some(all) = spellings(c) else {
            match c {
                'İ' => pattern.push_str("(?:İ|i\u{307})"),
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
}

#[derive(Clone, Copy)]
enum Kind {
    Artists,
    Albums,
    Tracks,
    SuggestedTracks,
}

impl Kind {
    fn statement(self, editions: Editions, pairs: Pairs, unicode: bool) -> &'static str {
        static TRACKS: [std::sync::OnceLock<String>; 2] = [const { std::sync::OnceLock::new() }; 2];
        static ALBUMS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        static UNICODE_ALBUMS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        match self {
            Self::Artists => ARTISTS_SQL,
            Self::Albums if unicode && pairs == Pairs::Read => UNICODE_ALBUMS_SQL,
            Self::Albums if unicode => {
                UNICODE_ALBUMS.get_or_init(|| crate::catalogue::cut(UNICODE_ALBUMS_SQL, "pairs"))
            }
            Self::Albums if pairs == Pairs::Read => ALBUMS_SQL,
            Self::Albums => ALBUMS.get_or_init(|| crate::catalogue::cut(ALBUMS_SQL, "pairs")),
            Self::Tracks | Self::SuggestedTracks => editions.statement(&TRACKS, TRACKS_SQL),
        }
    }
}

/// What a track read takes of edition titles: it searches them where the mirror indexes them
/// (`mb_search_edition`, tests/fixtures/mb_search_edition.sql) and the API may read that, and
/// shows the title a row's release prints, both only while the mirror vouches for its titles
/// ([`TrackTitles`]). Asked on every read the cache misses, so a change is followed at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Editions {
    Searched,
    Shown,
    Hidden,
}

impl Editions {
    pub(crate) async fn read(db: &impl PgQuery) -> Result<Self, StoreError> {
        if crate::catalogue::track_titles(db).await == TrackTitles::Recorded {
            return Ok(Self::Hidden);
        }
        let sql = "SELECT coalesce(has_table_privilege(to_regclass('public.mb_search_edition'), 'SELECT'), false)";
        let indexed: bool = (db.query_typed_one(sql, &[]).await)
            .and_then(|row| row.try_get(0))
            .map_err(|_| StoreError)?;
        Ok(if indexed { Self::Searched } else { Self::Shown })
    }

    /// `sql` as it reads: whole, without the arm between its `editions` markers, or without
    /// everything between its `titles` markers, that arm included.
    pub(crate) fn statement(
        self,
        cells: &'static [std::sync::OnceLock<String>; 2],
        sql: &'static str,
    ) -> &'static str {
        match self {
            Self::Searched => sql,
            Self::Shown => cells[0].get_or_init(|| crate::catalogue::cut(sql, "editions")),
            Self::Hidden => TrackTitles::Recorded.shown(&cells[1], sql),
        }
    }
}

/// Whether album search reads 0117's `mb_search_album_pair`: only once the mirror has it and the
/// API may read it. The deploy ships the API on merge and the mirror applies its own migrations
/// later, or drops the view first in a rollback. Asked on every read the cache misses, and again
/// when a search finds it withdrawn ([`search_as`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pairs {
    Read,
    Cut,
}

impl Pairs {
    async fn read(db: &impl PgQuery) -> Result<Self, StoreError> {
        let sql = "SELECT coalesce(has_table_privilege(to_regclass('public.mb_search_album_pair'), 'SELECT'), false)";
        let readable: bool = (db.query_typed_one(sql, &[]).await)
            .and_then(|row| row.try_get(0))
            .map_err(|_| StoreError)?;
        Ok(if readable { Self::Read } else { Self::Cut })
    }
}

/// Why a search statement failed: the mirror withdrew a view that [`Editions`] or [`Pairs`] found
/// (dropped it, or took the API's right to read it), or anything else, a timeout or cancellation
/// included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    Withdrawn,
    Other,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        let withdrawn = error.as_db_error().is_some_and(|db| {
            [SqlState::UNDEFINED_TABLE, SqlState::INSUFFICIENT_PRIVILEGE].contains(db.code())
                && ["mb_search_album_pair", "mb_search_edition"]
                    .iter()
                    .any(|view| db.message().contains(view))
        });
        if withdrawn {
            Self::Withdrawn
        } else {
            Self::Other
        }
    }
}

fn contains(value: &str) -> String {
    format!("%{}%", like(value, false))
}

async fn run<T, E: Into<Failure>>(
    db: &impl PgQuery,
    wanted: bool,
    statement: (Kind, Editions, Pairs),
    query: &SearchQuery,
    only: Option<&[String]>,
    hit: fn(&Row) -> Result<T, E>,
) -> Result<Vec<T>, Failure> {
    if !wanted {
        return Ok(Vec::new());
    }
    let mut rows = Vec::new();
    let mut reads = 0;
    for spelling in std::iter::once(query).chain(query.decomposed().as_ref()) {
        for pattern in prefixes(&spelling.text) {
            reads += 1;
            rows.extend(search_rows(db, statement, spelling, only, pattern).await?);
        }
    }
    if reads == 1 {
        return rows
            .iter()
            .map(|row| hit(row).map_err(Into::into))
            .collect();
    }
    Ok(ranked(db, rows, hit, |_| 0)
        .await?
        .into_iter()
        .take(query.limit)
        .collect())
}

impl SearchQuery {
    // Bind a second spelling only when necessary. Keep indexed columns untouched.
    fn decomposed(&self) -> Option<Self> {
        if self.text.is_ascii() {
            return None;
        }
        let text: String = self.text.nfd().collect();
        if text == self.text {
            return None;
        }
        Some(Self {
            text,
            ..self.clone()
        })
    }
}

pub(crate) fn prefixes(text: &str) -> impl Iterator<Item = String> {
    let pattern = if only_marks(text) {
        literal_pattern(text)
    } else {
        like_pattern(text)
    };
    let mut chars = pattern.chars();
    let alternate = chars.next().and_then(lower_variant).map(|mut other| {
        other.push_str(chars.as_str());
        other
    });
    std::iter::once(pattern).chain(alternate)
}

// Merge in SQL order, including the title before printed-title substitution. Keep the highest
// scoring edition of each recording before applying the caller's limits.
pub(crate) async fn ranked<T, E: Into<Failure>>(
    db: &impl PgQuery,
    rows: Vec<Row>,
    hit: fn(&Row) -> Result<T, E>,
    kind: fn(&T) -> u8,
) -> Result<Vec<T>, Failure> {
    let mut ranked = Vec::new();
    for row in &rows {
        let item = hit(row).map_err(Into::into)?;
        ranked.push((
            kind(&item),
            row.try_get::<_, f64>("score")?,
            row.try_get::<_, String>("sort_name")?,
            row.try_get::<_, String>("mbid")?,
            item,
        ));
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.total_cmp(&a.1)));
    // Rust byte order can disagree with the mirror's collation. Only ask for
    // collation ranks if equal scores actually need distinct names compared.
    let mut order = std::collections::HashMap::new();
    if ranked
        .windows(2)
        .any(|w| w[0].0 == w[1].0 && w[0].1.total_cmp(&w[1].1).is_eq() && w[0].2 != w[1].2)
    {
        let names: Vec<_> = ranked.iter().map(|r| r.2.as_str()).collect();
        let sql =
            "SELECT name, dense_rank() OVER (ORDER BY name) FROM unnest($1::text[]) AS names(name)";
        for row in db.query_typed(sql, &[(&names, Type::TEXT_ARRAY)]).await? {
            order.insert(row.try_get::<_, String>(0)?, row.try_get::<_, i64>(1)?);
        }
    }
    for tied in ranked.chunk_by_mut(|a, b| a.0 == b.0 && a.1.total_cmp(&b.1).is_eq()) {
        tied.sort_by(|a, b| {
            order
                .get(&a.2)
                .cmp(&order.get(&b.2))
                .then_with(|| a.3.cmp(&b.3))
        });
    }
    let mut seen = std::collections::HashSet::new();
    Ok(ranked
        .into_iter()
        .filter_map(|(kind, _, _, id, item)| seen.insert((kind, id)).then_some(item))
        .collect())
}

// A tag can have a different normalization from every other field in the row.
// Keep both patterns on the parameter side so the planner can use the indexes.
#[derive(Default)]
struct Tag {
    pattern: Option<String>,
    alternate: Option<String>,
    exact: Option<String>,
}

impl Tag {
    fn new(value: Option<&str>, pattern: fn(&str) -> String) -> Self {
        let Some(value) = value else {
            return Self::default();
        };
        let other: String = value.nfd().collect();
        let alternate = (other != value).then(|| pattern(&other));
        let exact = if alternate.is_some()
            && (exact_pattern(value).is_some() || exact_pattern(&other).is_some())
        {
            Some(format!(
                "(?:{}|{})",
                literal_regex(&searched(value)),
                literal_regex(&searched(&other))
            ))
        } else {
            exact_pattern(value)
        };
        Self {
            pattern: Some(pattern(value)),
            alternate,
            exact,
        }
    }
}

// Share parameter construction and the overlay query across all three hit types.
async fn search_rows(
    db: &impl PgQuery,
    (kind, editions, pairs): (Kind, Editions, Pairs),
    query: &SearchQuery,
    only: Option<&[String]>,
    pattern: String,
) -> Result<Vec<Row>, Failure> {
    let bound = i64::try_from(query.limit).map_err(|_| Failure::Other)?;
    let filters = &query.filters;
    let marks = filters.is_empty() && only_marks(&query.text);
    let text = if marks { "" } else { query.text.as_str() };
    // With a tag the text already matches anywhere (`wide`).
    let openings = if filters.is_empty() && !marks {
        openings(&query.text)
    } else {
        Vec::new()
    };
    let artist = Tag::new(filters.artist.as_deref(), contains);
    let album = Tag::new(filters.album.as_deref(), contains);
    let track = Tag::new(filters.track.as_deref(), contains);
    let genre = Tag::new(filters.genre.as_deref(), |q| like(q, false));
    let label = Tag::new(filters.label.as_deref(), |q| like(q, false));
    let (from, to) = filters.years.map_or((None, None), |(from, to)| {
        (Some(i32::from(from)), Some(i32::from(to)))
    });
    let wide = (!filters.is_empty() && !query.text.is_empty()).then(|| contains(&query.text));
    let new = filters.new;
    let text_exact = exact_pattern(&query.text);
    let base = [
        (&text as &(dyn ToSql + Sync), Type::TEXT),
        (&bound, Type::INT8),
        (&pattern, Type::TEXT),
        (&only, Type::TEXT_ARRAY),
    ];
    let prefix = matches!(kind, Kind::SuggestedTracks);
    let artist_text;
    let own: Vec<(&(dyn ToSql + Sync), Type)> = match kind {
        Kind::Artists => {
            artist_text = searched(&query.text);
            vec![
                (&artist.pattern, Type::TEXT),
                (&wide, Type::TEXT),
                (&genre.pattern, Type::TEXT),
                (&text_exact, Type::TEXT),
                (&artist.exact, Type::TEXT),
                (&genre.exact, Type::TEXT),
                (&artist_text, Type::TEXT),
                (&artist.alternate, Type::TEXT),
                (&genre.alternate, Type::TEXT),
            ]
        }
        Kind::Albums => vec![
            (&artist.pattern, Type::TEXT),
            (&album.pattern, Type::TEXT),
            (&from, Type::INT4),
            (&to, Type::INT4),
            (&new, Type::BOOL),
            (&wide, Type::TEXT),
            (&genre.pattern, Type::TEXT),
            (&label.pattern, Type::TEXT),
            (&text_exact, Type::TEXT),
            (&artist.exact, Type::TEXT),
            (&album.exact, Type::TEXT),
            (&genre.exact, Type::TEXT),
            (&label.exact, Type::TEXT),
            (&artist.alternate, Type::TEXT),
            (&album.alternate, Type::TEXT),
            (&genre.alternate, Type::TEXT),
            (&label.alternate, Type::TEXT),
        ],
        Kind::Tracks | Kind::SuggestedTracks => vec![
            (&artist.pattern, Type::TEXT),
            (&album.pattern, Type::TEXT),
            (&track.pattern, Type::TEXT),
            (&from, Type::INT4),
            (&to, Type::INT4),
            (&new, Type::BOOL),
            (&wide, Type::TEXT),
            (&genre.pattern, Type::TEXT),
            (&label.pattern, Type::TEXT),
            (&text_exact, Type::TEXT),
            (&artist.exact, Type::TEXT),
            (&album.exact, Type::TEXT),
            (&track.exact, Type::TEXT),
            (&genre.exact, Type::TEXT),
            (&label.exact, Type::TEXT),
            (&artist.alternate, Type::TEXT),
            (&album.alternate, Type::TEXT),
            (&track.alternate, Type::TEXT),
            (&genre.alternate, Type::TEXT),
            (&label.alternate, Type::TEXT),
        ],
    };
    // Ordinary album reads need neither cross-spelling rank columns nor extra tag bindings.
    let unicode = !query.text.is_ascii()
        || [&artist, &album, &genre, &label]
            .iter()
            .any(|tag| tag.alternate.is_some());
    let mut params: Vec<_> = base.into_iter().chain(own).collect();
    if matches!(kind, Kind::Albums) && !unicode {
        params.truncate(17);
    }
    params.push((&openings, Type::TEXT_ARRAY));
    if matches!(kind, Kind::Tracks | Kind::SuggestedTracks) {
        params.push((&prefix, Type::BOOL));
    }
    db.query_with_overlays(kind.statement(editions, pairs, unicode), &params)
        .await
        .map_err(Failure::from)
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
    // Only tracks.sql reads positions; the other statements sharing this have no such columns.
    let at = |name| row.try_get::<_, Option<i16>>(name).ok().flatten();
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
        position: at("medium_no").zip(at("track_no")),
        other_prints: Vec::new(),
    })
}

fn matched_track(row: &Row) -> Result<TrackHit, Failure> {
    let mut hit = track(row)?;
    if let Some(json) = row.try_get::<_, Option<String>>("other_prints")? {
        hit.other_prints = serde_json::from_str(&json).map_err(|_| Failure::Other)?;
    }
    Ok(hit)
}

pub(crate) async fn suggested_tracks(
    db: &impl PgQuery,
    text: String,
    limit: usize,
) -> Result<Vec<(TrackHit, Option<String>)>, StoreError> {
    let editions = Editions::read(db).await?;
    let query = SearchQuery {
        q: text.clone(),
        text,
        limit,
        filters: Filters::default(),
        artists: false,
        albums: false,
        tracks: true,
        playable: false,
    };
    run(
        db,
        true,
        (Kind::SuggestedTracks, editions, Pairs::Cut),
        &query,
        None,
        |row| Ok::<_, Failure>((matched_track(row)?, row.try_get("group_mbid")?)),
    )
    .await
    .map_err(|_| StoreError)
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

async fn word_floor(db: &impl PgQuery, floor: Option<&str>) -> Result<(), Failure> {
    let Some(floor) = floor else {
        return Ok(());
    };
    let set = "SELECT set_config('pg_trgm.word_similarity_threshold', $1, true)";
    db.query_typed(set, &[(&floor, Type::TEXT)])
        .await
        .map(drop)
        .map_err(Failure::from)
}

pub(crate) async fn search_mirror(
    db: &impl PgQuery,
    query: &SearchQuery,
    only: Option<&[String]>,
) -> Result<SearchResults, StoreError> {
    let only = match only {
        Some(recordings) => Some(Only::read(db, recordings).await?),
        None => None,
    };
    let seen = try_join(Editions::read(db), Pairs::read(db)).await?;
    search_as(db, query, only.as_ref(), seen).await
}

/// A view or its grant can disappear after inspection. Return to the savepoint
/// and retry once only if that failure coincides with a changed mirror.
/// Propagate timeouts, cancellations and unrelated errors immediately.
async fn search_as(
    db: &impl PgQuery,
    query: &SearchQuery,
    only: Option<&Only>,
    seen: (Editions, Pairs),
) -> Result<SearchResults, StoreError> {
    // Polled first, so the savepoint goes ahead of the search's statements on the connection.
    let savepoint = async {
        (db.execute_typed("SAVEPOINT search", &[]).await)
            .map(drop)
            .map_err(Failure::from)
    };
    match try_join(savepoint, search_once(db, query, only, seen)).await {
        Ok(((), found)) => return Ok(found),
        Err(Failure::Other) => return Err(StoreError),
        Err(Failure::Withdrawn) => {}
    }
    (db.execute_typed("ROLLBACK TO SAVEPOINT search", &[]).await).map_err(|_| StoreError)?;
    let now = try_join(Editions::read(db), Pairs::read(db)).await?;
    if now == seen {
        return Err(StoreError);
    }
    search_once(db, query, only, now)
        .await
        .map_err(|_| StoreError)
}

fn try_loose_first(text: &str, editions: Editions) -> bool {
    if editions == Editions::Searched || text.split(' ').count() < LONG_SEARCH_WORDS {
        return false;
    }
    text.to_lowercase()
        .split_whitespace()
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        >= LONG_SEARCH_WORDS
}

async fn search_once(
    db: &impl PgQuery,
    query: &SearchQuery,
    only: Option<&Only>,
    (editions, pairs): (Editions, Pairs),
) -> Result<SearchResults, Failure> {
    let keep = |pick: fn(&Only) -> &[String]| only.map(pick);
    let (artists_only, albums_only, tracks_only) = (
        keep(|o| &o.artists),
        keep(|o| &o.groups),
        keep(|o| &o.recordings),
    );
    let several = query.text.contains(' ');
    let loose_first = try_loose_first(&query.text, editions);
    let (first, second) = if loose_first {
        (LOOSE, STRICT)
    } else {
        (STRICT, LOOSE)
    };
    let filters = &query.filters;
    let wants_artists = query.artists && filters.fits_artists();
    let wants_albums = query.albums && filters.fits_albums();
    let wants_tracks = query.tracks && filters.fits_tracks(&query.text);
    let (_, artists, albums, tracks) = try_join4(
        word_floor(db, several.then_some(first)),
        run(
            db,
            wants_artists,
            (Kind::Artists, editions, pairs),
            query,
            artists_only,
            artist,
        ),
        run(
            db,
            wants_albums,
            (Kind::Albums, editions, pairs),
            query,
            albums_only,
            album,
        ),
        run(
            db,
            wants_tracks,
            (Kind::Tracks, editions, pairs),
            query,
            tracks_only,
            matched_track,
        ),
    )
    .await?;
    let mut results = SearchResults {
        artists,
        albums,
        tracks,
    };
    let page = query.limit.min(SEARCH_MAX_LIMIT);
    let again = |wanted: bool, found: usize| several && wanted && (found >= page) == loose_first;
    let again_albums = again(wants_albums, results.albums.len());
    let again_tracks = again(wants_tracks, results.tracks.len());
    if again_albums || again_tracks {
        let (_, albums, tracks) = try_join3(
            word_floor(db, Some(second)),
            run(
                db,
                again_albums,
                (Kind::Albums, editions, pairs),
                query,
                albums_only,
                album,
            ),
            run(
                db,
                again_tracks,
                (Kind::Tracks, editions, pairs),
                query,
                tracks_only,
                matched_track,
            ),
        )
        .await?;
        if again_albums && (!loose_first || albums.len() >= page) {
            results.albums = albums;
        }
        if again_tracks && (!loose_first || tracks.len() >= page) {
            results.tracks = tracks;
        }
    }
    Ok(results)
}

#[test]
fn loose_first_requires_five_distinct_words_without_edition_search() {
    assert!(!try_loose_first("love me love me love", Editions::Hidden));
    assert!(!try_loose_first("Love me like you love", Editions::Shown));
    assert!(try_loose_first("love me like you do", Editions::Hidden));
    assert!(try_loose_first(
        "love me like you do tonight",
        Editions::Shown
    ));
    assert!(!try_loose_first("love me like you do", Editions::Searched));
}
