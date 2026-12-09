//! `GET /v1/new-releases`: release groups from the MusicBrainz mirror, newest
//! first by `year` then MBID, until the mirror has full release dates
//! (PARITY-MB-DATA).
//!
//! `mb_release` has no year index, so a global feed cannot sort six million
//! releases. It reads the last few calendar years one year at a time, in
//! release-group order, and keeps the groups whose earliest release is that
//! year; a followed-artists feed uses `mb_release_artist_covering_idx`, sorts,
//! and shows the same years. The handler adds `available`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use tokio_postgres::{types::Type, Error};

use crate::{
    catalogue::{is_catalogue_mbid, Playable},
    catalogue_search::{album, AlbumHit},
    postgres::PgQuery,
};

const SCAN_SQL: &str = include_str!("catalogue_new_releases/scan.sql");
const RESOLVE_SQL: &str = include_str!("catalogue_new_releases/resolve.sql");
const FOLLOWED_SQL: &str = include_str!("catalogue_new_releases/followed.sql");
const RECORDINGS_SQL: &str = include_str!("catalogue_new_releases/recordings.sql");

pub const MAX_ARTISTS: usize = 50;
const DEFAULT_LIMIT: usize = 30;
const MAX_LIMIT: usize = 60;
/// Both feeds cover this many calendar years, ending with the current one.
const RECENT_YEARS: i16 = 3;
/// Release groups read from one year per round, and rounds per request: a
/// year holds about 200,000, and a cold read costs about 10 ms per group. A
/// round reads twice what the page still lacks, between these bounds: nearly
/// every group with a release in the year is new in it, so reading 200 for a
/// page of 30 only made a cold request slower.
const SCAN_MIN: usize = 40;
const SCAN_GROUPS: usize = 200;
const SCAN_ROUNDS: usize = 5;
const NIL: &str = "00000000-0000-0000-0000-000000000000";
const CURSOR_VERSION: &str = "n1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    All,
    Album,
    Single,
    Ep,
}

impl Kind {
    fn types(self) -> Vec<&'static str> {
        match self {
            Self::All => vec!["Album", "Single", "EP"],
            Self::Album => vec!["Album"],
            Self::Single => vec!["Single"],
            Self::Ep => vec!["EP"],
        }
    }
}

/// Where a page resumes: after this release group among those first released
/// in `year`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub year: i16,
    pub mbid: String,
}

impl Cursor {
    pub fn encode(&self) -> String {
        crate::b64::encode(format!("{CURSOR_VERSION}:{}:{}", self.year, self.mbid).as_bytes())
    }

    /// Strict inverse of [`Self::encode`]: a cursor has exactly one spelling.
    pub fn decode(raw: &str) -> Option<Self> {
        if raw.is_empty() || raw.len() > 96 {
            return None;
        }
        let text = String::from_utf8(crate::b64::decode(raw).ok()?).ok()?;
        let mut parts = text.split(':');
        let (Some(CURSOR_VERSION), Some(year), Some(mbid), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return None;
        };
        let cursor = Self {
            year: year.parse().ok().filter(|year: &i16| *year > 0)?,
            mbid: mbid.to_owned(),
        };
        (is_lower_mbid(mbid) && cursor.encode() == raw).then_some(cursor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewReleasesQuery {
    pub kind: Kind,
    /// Sorted and distinct; empty means every artist.
    pub artists: Vec<String>,
    pub limit: usize,
    pub cursor: Option<Cursor>,
    /// The current calendar year (UTC): later releases are announcements.
    pub year_now: i16,
}

fn is_lower_mbid(raw: &str) -> bool {
    is_catalogue_mbid(raw) && !raw.bytes().any(|b| b.is_ascii_uppercase())
}

impl NewReleasesQuery {
    /// The oldest year the feed shows.
    fn floor(&self) -> i16 {
        self.year_now - (RECENT_YEARS - 1)
    }

    /// Everything [`read`] uses for the feed without `artists`, and nothing
    /// about the caller. A followed-artists feed is never cached, so its
    /// artists are not part of the key.
    pub(crate) fn cache_key(&self) -> String {
        let kind = self.kind.types().join(",");
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("kind", &kind)
            .append_pair("limit", &self.limit.to_string())
            .append_pair("year", &self.year_now.to_string())
            .append_pair(
                "cursor",
                &self.cursor.as_ref().map(Cursor::encode).unwrap_or_default(),
            )
            .finish()
    }
}

/// Parse the raw query string: `type` (`all`, `album`, `single`, `ep`;
/// default `all`), `artists` (up to 50 lowercase MBIDs, comma separated),
/// `limit` (1 to 60, default 30) and `cursor`, each at most once. `genre`
/// waits for a licence-clean genre source. `now` is Unix seconds. The error is
/// the message of the 422 answer.
pub fn parse_new_releases_query(raw: &str, now: u64) -> Result<NewReleasesQuery, &'static str> {
    const INVALID: &str = "invalid new releases query";
    let year_now = crate::ledger::period_month_for_timestamp(now)
        .get(..4)
        .and_then(|year| year.parse().ok())
        .ok_or(INVALID)?;
    let (mut kind, mut artists, mut limit, mut cursor) = (None, None, None, None);
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        match &*name {
            "type" if kind.is_none() => {
                kind = Some(match &*value {
                    "all" => Kind::All,
                    "album" => Kind::Album,
                    "single" => Kind::Single,
                    "ep" => Kind::Ep,
                    _ => return Err("type must be all, album, single or ep"),
                })
            }
            "artists" if artists.is_none() => artists = Some(value.into_owned()),
            "limit" if limit.is_none() && value.bytes().all(|b| b.is_ascii_digit()) => {
                limit = Some(value.parse().unwrap_or(0))
            }
            "cursor" if cursor.is_none() => {
                cursor = Some(Cursor::decode(&value).ok_or("invalid cursor")?)
            }
            "genre" => return Err("genre is not available yet"),
            _ => return Err(INVALID),
        }
    }
    let mut artists: Vec<String> = match artists.as_deref() {
        None | Some("") => Vec::new(),
        Some(list) => list.split(',').map(str::to_owned).collect(),
    };
    if artists.len() > MAX_ARTISTS || !artists.iter().all(|mbid| is_lower_mbid(mbid)) {
        return Err("artists must be up to 50 lowercase MBIDs");
    }
    artists.sort_unstable();
    artists.dedup();
    let limit = limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err("limit must be 1 to 60");
    }
    Ok(NewReleasesQuery {
        kind: kind.unwrap_or(Kind::All),
        artists,
        limit,
        cursor,
        year_now,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    #[serde(flatten)]
    pub hit: AlbumHit,
    pub release_mbid: Option<String>,
    /// `YYYY[-MM[-DD]]`; the mirror has only the year until PARITY-MB-DATA.
    pub release_date: Option<String>,
    /// What decides `available`; never sent.
    pub recordings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Feed {
    pub items: Vec<Release>,
    pub next: Option<String>,
}

#[derive(Serialize)]
struct Item<'a> {
    #[serde(flatten)]
    hit: &'a AlbumHit,
    release_mbid: &'a Option<String>,
    release_date: &'a Option<String>,
    available: bool,
}

impl Feed {
    /// The distinct recordings whose playability the response needs.
    pub fn recordings(&self) -> Vec<&str> {
        let mut mbids: Vec<&str> = self
            .items
            .iter()
            .flat_map(|item| item.recordings.iter().map(String::as_str))
            .collect();
        mbids.sort_unstable();
        mbids.dedup();
        mbids
    }

    /// A release is available when the caller can play any recording of it.
    pub fn render(&self, available: &Playable) -> serde_json::Value {
        let items = self
            .items
            .iter()
            .map(|item| Item {
                hit: &item.hit,
                release_mbid: &item.release_mbid,
                release_date: &item.release_date,
                available: item.recordings.iter().any(|r| available.contains(r)),
            })
            .collect::<Vec<_>>();
        serde_json::json!({"items": items, "next_cursor": self.next})
    }
}

fn release(row: &tokio_postgres::Row) -> Result<Release, Error> {
    Ok(Release {
        hit: album(row)?,
        release_mbid: row.try_get("release_mbid")?,
        release_date: None,
        recordings: Vec::new(),
    })
}

/// Read a page on one mirror transaction.
pub(crate) async fn read(db: &impl PgQuery, query: &NewReleasesQuery) -> Result<Feed, Error> {
    let (mut items, mut next) = if query.artists.is_empty() {
        recent(db, query).await?
    } else {
        followed(db, query).await?
    };
    if items.len() > query.limit {
        items.truncate(query.limit);
        next = items.last().and_then(|item| {
            Some(Cursor {
                year: item.hit.year?,
                mbid: item.hit.mbid.clone(),
            })
        });
    }
    let groups: Vec<&str> = items.iter().map(|item| item.hit.mbid.as_str()).collect();
    if !groups.is_empty() {
        let rows = db
            .query_typed(RECORDINGS_SQL, &[(&groups, Type::TEXT_ARRAY)])
            .await?;
        let mut recordings: HashMap<String, Vec<String>> = HashMap::new();
        for row in &rows {
            recordings
                .entry(row.try_get("mbid")?)
                .or_default()
                .push(row.try_get("recording")?);
        }
        for item in &mut items {
            item.recordings = recordings.remove(&item.hit.mbid).unwrap_or_default();
        }
    }
    Ok(Feed {
        items,
        next: next.as_ref().map(Cursor::encode),
    })
}

/// One more release than a page holds, so the caller knows whether another follows.
async fn followed(
    db: &impl PgQuery,
    query: &NewReleasesQuery,
) -> Result<(Vec<Release>, Option<Cursor>), Error> {
    let (year, after) = match &query.cursor {
        Some(cursor) => (cursor.year, cursor.mbid.as_str()),
        None => (i16::MAX, NIL),
    };
    let types = query.kind.types();
    let floor = query.floor();
    let limit = i64::try_from(query.limit + 1).unwrap_or(i64::MAX);
    let rows = db
        .query_typed(
            FOLLOWED_SQL,
            &[
                (&query.artists, Type::TEXT_ARRAY),
                (&query.year_now, Type::INT2),
                (&types, Type::TEXT_ARRAY),
                (&year, Type::INT2),
                (&after, Type::TEXT),
                (&limit, Type::INT8),
                (&floor, Type::INT2),
            ],
        )
        .await?;
    Ok((rows.iter().map(release).collect::<Result<_, _>>()?, None))
}

/// Scan the years from the cursor down to the floor. A short page can still
/// have a next one: the cursor then marks how far the scan got.
async fn recent(
    db: &impl PgQuery,
    query: &NewReleasesQuery,
) -> Result<(Vec<Release>, Option<Cursor>), Error> {
    let floor = query.floor();
    let (mut year, mut after) = match &query.cursor {
        Some(cursor) => (cursor.year.min(query.year_now), cursor.mbid.clone()),
        None => (query.year_now, NIL.to_owned()),
    };
    let types = query.kind.types();
    let wanted = query.limit + 1;
    let mut items: Vec<Release> = Vec::new();
    let mut rounds = 0;
    while year >= floor && items.len() < wanted {
        if rounds == SCAN_ROUNDS {
            return Ok((items, Some(Cursor { year, mbid: after })));
        }
        rounds += 1;
        let round = ((wanted - items.len()) * 2).clamp(SCAN_MIN, SCAN_GROUPS);
        let cap = i64::try_from(round).unwrap_or(i64::MAX);
        let scanned = db
            .query_typed(
                SCAN_SQL,
                &[
                    (&year, Type::INT2),
                    (&after, Type::TEXT),
                    (&cap, Type::INT8),
                ],
            )
            .await?;
        let groups = scanned
            .iter()
            .map(|row| row.try_get("mbid"))
            .collect::<Result<Vec<String>, _>>()?;
        if !groups.is_empty() {
            let limit = i64::try_from(wanted - items.len()).unwrap_or(i64::MAX);
            let rows = db
                .query_typed(
                    RESOLVE_SQL,
                    &[
                        (&year, Type::INT2),
                        (&groups, Type::TEXT_ARRAY),
                        (&types, Type::TEXT_ARRAY),
                        (&limit, Type::INT8),
                    ],
                )
                .await?;
            for row in &rows {
                items.push(release(row)?);
            }
        }
        match groups.last() {
            Some(last) if groups.len() == round => after = last.clone(),
            _ => {
                year -= 1;
                after = NIL.to_owned();
            }
        }
    }
    Ok((items, None))
}
