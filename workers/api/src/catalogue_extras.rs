//! Artist facts, related artists, genres, release facts and track credits,
//! read from the `mb_*` extras tables (the `load_extras.py` loader), never from
//! musicbrainz.org.
//!
//! One request enum and one reply `Value` keep these six routes behind a
//! single `Store` method, like `catalogue_detail::Kind` does for the artist
//! and album pages. Every read is a primary-key or index read, except the
//! genre list and one genre's artists, which scan that genre's rows.
//! Dates are stored as a full day plus a precision (4, 7 or 10 characters of
//! `YYYY-MM-DD`); the wire format cuts them back to that precision.

// The browser playback Worker serves no catalogue pages; its build drops the reads.
#![cfg_attr(feature = "browser-playback-worker", allow(dead_code, unused_imports))]

use std::collections::HashMap;

use futures_util::future::{try_join, try_join3};
use serde_json::{json, Value};
use tokio_postgres::{
    types::{ToSql, Type},
    Error, Row,
};

use crate::{
    catalogue::{enrichment_key, is_catalogue_mbid},
    catalogue_search::{artist, ArtistHit},
    postgres::PgQuery,
};

const RELATED_MAX: i64 = 30;
const GENRE_ARTISTS_MAX: i64 = 60;

/// MusicBrainz link-type name to the wire role; unknown names are `other`.
/// Recording-artist and work-artist relationship names share the table.
const ROLES: &[(&str, &str)] = &[
    ("performer", "performer"),
    ("performing orchestra", "performer"),
    ("concertmaster", "performer"),
    ("chorus master", "performer"),
    ("programming", "performer"),
    ("vocal", "vocal"),
    ("instrument", "instrument"),
    ("producer", "producer"),
    ("executive producer", "producer"),
    ("engineer", "engineer"),
    ("recording", "engineer"),
    ("sound", "engineer"),
    ("balance", "engineer"),
    ("audio", "engineer"),
    ("editor", "engineer"),
    ("mix", "mix"),
    ("mastering", "mastering"),
    ("remixer", "remixer"),
    ("arranger", "arranger"),
    ("instrument arranger", "arranger"),
    ("vocal arranger", "arranger"),
    ("orchestrator", "arranger"),
    ("instrumentator", "arranger"),
    ("conductor", "conductor"),
    ("composer", "composer"),
    ("lyricist", "lyricist"),
    ("librettist", "lyricist"),
    ("writer", "writer"),
];
/// The order roles are listed in; `other` is last.
const ROLE_ORDER: &[&str] = &[
    "performer",
    "vocal",
    "instrument",
    "producer",
    "engineer",
    "mix",
    "mastering",
    "remixer",
    "arranger",
    "conductor",
    "composer",
    "lyricist",
    "writer",
    "other",
];
const WRITER_ROLES: &[&str] = &["composer", "lyricist", "writer"];
/// Secondary-type names by bit, `1 << (release_group_secondary_type.id - 1)`
/// at dump 20261205.
const SECONDARY_TYPES: &[&str] = &[
    "Compilation",
    "Soundtrack",
    "Spokenword",
    "Interview",
    "Audiobook",
    "Live",
    "Remix",
    "DJ-mix",
    "Mixtape/Street",
    "Demo",
    "Audio drama",
    "Field recording",
];

fn role(name: &str) -> &'static str {
    let name = name.to_ascii_lowercase();
    ROLES
        .iter()
        .find_map(|(from, to)| (*from == name).then_some(*to))
        .unwrap_or("other")
}

/// `YYYY`, `YYYY-MM` or `YYYY-MM-DD` from a full day and its precision.
fn partial_date(day: Option<String>, precision: Option<i16>) -> Option<String> {
    let day = day?;
    let len = match precision {
        Some(4) => 4,
        Some(7) => 7,
        _ => 10,
    };
    day.get(..len).map(str::to_owned)
}

/// Keyset position after one listed artist: its name and MBID. Opaque on the
/// wire; anything that does not re-encode to the same string is refused, so a
/// forged cursor never reaches SQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    name: String,
    mbid: String,
}

impl Cursor {
    pub(crate) fn encode(&self) -> String {
        crate::b64::encode(format!("c1:{}:{}", self.mbid, self.name).as_bytes())
    }

    pub fn decode(raw: &str) -> Option<Self> {
        if raw.is_empty() || raw.len() > 1024 {
            return None;
        }
        let text = String::from_utf8(crate::b64::decode(raw).ok()?).ok()?;
        let (mbid, name) = text.strip_prefix("c1:")?.split_at_checked(36)?;
        let name = name.strip_prefix(':')?;
        let cursor = Self {
            mbid: enrichment_key(mbid)?,
            name: name.to_owned(),
        };
        (!name.is_empty() && !name.contains('\0') && cursor.encode() == raw).then_some(cursor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Extra {
    ArtistAbout(String),
    ArtistRelated {
        mbid: String,
        limit: i64,
    },
    Genres,
    GenreArtists {
        mbid: String,
        limit: i64,
        after: Option<Cursor>,
    },
    ReleaseInfo(String),
    Credits(String),
}

/// A served path, before its id or query is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route<'a> {
    ArtistAbout(&'a str),
    ArtistRelated(&'a str),
    Genres,
    GenreArtists(&'a str),
    ReleaseInfo(&'a str),
    Credits(&'a str),
}

impl<'a> Route<'a> {
    pub(crate) fn parse(path: &'a str) -> Option<Self> {
        let id = |prefix: &str, suffix: &str| {
            let rest = path.strip_prefix(prefix)?.strip_suffix(suffix)?;
            (!rest.is_empty() && !rest.contains('/')).then_some(rest)
        };
        if path == "/v1/genres" {
            return Some(Self::Genres);
        }
        id("/v1/artists/", "/about")
            .map(Self::ArtistAbout)
            .or_else(|| id("/v1/artists/", "/related").map(Self::ArtistRelated))
            .or_else(|| id("/v1/genres/", "/artists").map(Self::GenreArtists))
            .or_else(|| id("/v1/release-groups/", "/info").map(Self::ReleaseInfo))
            .or_else(|| id("/v1/tracks/", "/credits").map(Self::Credits))
    }

    pub(crate) fn id(self) -> Option<&'a str> {
        match self {
            Self::Genres => None,
            Self::ArtistAbout(id)
            | Self::ArtistRelated(id)
            | Self::GenreArtists(id)
            | Self::ReleaseInfo(id)
            | Self::Credits(id) => Some(id),
        }
    }

    /// The log-safe path: ids never reach the log.
    pub(crate) fn template(self) -> &'static str {
        match self {
            Self::ArtistAbout(_) => "/v1/artists/{mbid}/about",
            Self::ArtistRelated(_) => "/v1/artists/{mbid}/related",
            Self::Genres => "/v1/genres",
            Self::GenreArtists(_) => "/v1/genres/{mbid}/artists",
            Self::ReleaseInfo(_) => "/v1/release-groups/{mbid}/info",
            Self::Credits(_) => "/v1/tracks/{mbid}/credits",
        }
    }

    /// Whether the route reads a query string (`route_path` restores it).
    pub(crate) fn has_query(self) -> bool {
        matches!(self, Self::ArtistRelated(_) | Self::GenreArtists(_))
    }

    /// The request for a checked id and query string; `None` when the query
    /// has an unknown, repeated, empty or out-of-range parameter.
    pub(crate) fn extra(self, query: &str) -> Option<Extra> {
        let key = |id: &str| id.to_ascii_lowercase();
        match self {
            Self::ArtistAbout(id) => query.is_empty().then(|| Extra::ArtistAbout(key(id))),
            Self::ReleaseInfo(id) => query.is_empty().then(|| Extra::ReleaseInfo(key(id))),
            Self::Credits(id) => query.is_empty().then(|| Extra::Credits(key(id))),
            Self::Genres => query.is_empty().then_some(Extra::Genres),
            Self::ArtistRelated(id) => {
                let p = params(query, &["limit"])?;
                Some(Extra::ArtistRelated {
                    mbid: key(id),
                    limit: limit(&p, RELATED_MAX, 12)?,
                })
            }
            Self::GenreArtists(id) => {
                let p = params(query, &["limit", "cursor"])?;
                let after = match p.get("cursor") {
                    None => None,
                    Some(raw) => Some(Cursor::decode(raw)?),
                };
                Some(Extra::GenreArtists {
                    mbid: key(id),
                    limit: limit(&p, GENRE_ARTISTS_MAX, 30)?,
                    after,
                })
            }
        }
    }
}

fn params(query: &str, allowed: &[&str]) -> Option<HashMap<String, String>> {
    let mut found = HashMap::new();
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if !allowed.contains(&&*name)
            || value.is_empty()
            || found
                .insert(name.into_owned(), value.into_owned())
                .is_some()
        {
            return None;
        }
    }
    Some(found)
}

fn limit(p: &HashMap<String, String>, max: i64, default: i64) -> Option<i64> {
    let Some(raw) = p.get("limit") else {
        return Some(default);
    };
    let digits = raw.len() <= 3 && raw.bytes().all(|b| b.is_ascii_digit());
    raw.parse().ok().filter(|n| digits && (1..=max).contains(n))
}

type Param<'a> = (&'a (dyn ToSql + Sync), Type);

fn text_param<'a>(value: &'a (dyn ToSql + Sync)) -> Param<'a> {
    (value, Type::TEXT)
}

const ABOUT_SQL: &str = "SELECT a.mbid::text AS mbid, a.name, a.type, a.country::text AS country, \
     to_char(i.begin_date, 'YYYY-MM-DD') AS begin_date, i.begin_prec, \
     to_char(i.end_date, 'YYYY-MM-DD') AS end_date, i.end_prec, COALESCE(i.ended, false) AS ended, \
     ar.mbid::text AS area_mbid, ar.name AS area_name, ar.iso_3166_1::text AS area_iso, \
     ba.mbid::text AS begin_area_mbid, ba.name AS begin_area_name, \
     ba.iso_3166_1::text AS begin_area_iso \
     FROM mb_artist a LEFT JOIN mb_artist_info i ON i.artist_mbid = a.mbid \
     LEFT JOIN mb_area ar ON ar.mbid = i.area_mbid LEFT JOIN mb_area ba ON ba.mbid = i.begin_area_mbid \
     WHERE a.mbid = $1::text::uuid";
const ALIASES_SQL: &str = "SELECT name, locale, is_primary FROM mb_artist_alias \
     WHERE artist_mbid = $1::text::uuid ORDER BY is_primary DESC, name, locale LIMIT 20";
const GENRES_SQL: &str = "SELECT g.mbid::text AS mbid, g.name FROM mb_artist_genre ag \
     JOIN mb_genre g ON g.mbid = ag.genre_mbid WHERE ag.artist_mbid = $1::text::uuid \
     ORDER BY g.name, g.mbid LIMIT 8";
const LINKS_SQL: &str = "SELECT kind, url FROM mb_artist_link \
     WHERE artist_mbid = $1::text::uuid AND kind = 'official_site' ORDER BY url LIMIT 40";
const ARTIST_EXISTS_SQL: &str = "SELECT 1 AS one FROM mb_artist WHERE mbid = $1::text::uuid";
// Direct relations first (a person's bands, a band's members, collaborations),
// then other bands that share a member, most shared members first. At most
// 200 members are followed, so a large orchestra stays cheap.
const RELATED_SQL: &str = "WITH t AS (SELECT id, name FROM mb_link_type \
       WHERE name IN ('member of band', 'collaboration')), \
     members AS MATERIALIZED (SELECT r.source_mbid AS id FROM mb_artist_relation r \
       JOIN t ON t.id = r.link_type AND t.name = 'member of band' \
       WHERE r.target_mbid = $1::text::uuid ORDER BY r.source_mbid LIMIT 200), \
     cand AS (SELECT r.target_mbid AS other, \
         CASE t.name WHEN 'member of band' THEN 'group' ELSE 'collaboration' END AS reason, \
         CASE t.name WHEN 'member of band' THEN 1 ELSE 3 END AS rank, 1::bigint AS shared \
       FROM mb_artist_relation r JOIN t ON t.id = r.link_type WHERE r.source_mbid = $1::text::uuid \
       UNION ALL SELECT r.source_mbid, \
         CASE t.name WHEN 'member of band' THEN 'member' ELSE 'collaboration' END, \
         CASE t.name WHEN 'member of band' THEN 2 ELSE 3 END, 1::bigint \
       FROM mb_artist_relation r JOIN t ON t.id = r.link_type WHERE r.target_mbid = $1::text::uuid \
       UNION ALL SELECT r.target_mbid, 'shares_member', 4, count(*) FROM members m \
         JOIN mb_artist_relation r ON r.source_mbid = m.id \
         JOIN t ON t.id = r.link_type AND t.name = 'member of band' \
         WHERE r.target_mbid <> $1::text::uuid GROUP BY r.target_mbid), \
     best AS (SELECT DISTINCT ON (other) other, reason, rank, shared FROM cand \
       WHERE other <> $1::text::uuid ORDER BY other, rank) \
     SELECT a.mbid::text AS mbid, a.name, a.type, a.country::text AS country, best.reason \
     FROM best JOIN mb_artist a ON a.mbid = best.other \
     ORDER BY best.rank, best.shared DESC, a.name, a.mbid LIMIT $2";
const GENRE_SQL: &str = "SELECT mbid::text AS mbid, name FROM mb_genre WHERE mbid = $1::text::uuid";
const GENRE_LIST_SQL: &str = "SELECT g.mbid::text AS mbid, g.name, count(*) AS artist_count \
     FROM mb_genre g JOIN mb_artist_genre ag ON ag.genre_mbid = g.mbid \
     GROUP BY g.mbid, g.name ORDER BY g.name, g.mbid";
// The artists of one genre in name order, `$2` and `$3` the name and MBID
// after which the page starts (NULL for the first), `$4` the page size + 1.
const GENRE_ARTISTS_SQL: &str =
    "SELECT a.mbid::text AS mbid, a.name, a.type, a.country::text AS country \
     FROM mb_artist_genre ag JOIN mb_artist a ON a.mbid = ag.artist_mbid \
     WHERE ag.genre_mbid = $1::text::uuid \
       AND ($2::text IS NULL OR (a.name, a.mbid) > ($2::text, $3::text::uuid)) \
     ORDER BY a.name, a.mbid LIMIT $4";
const GROUP_SQL: &str = "SELECT g.mbid::text AS mbid, g.\"type\" AS primary_type, \
     g.artist_mbid::text AS artist_mbid, COALESCE(gi.secondary_types, 0)::smallint AS secondary_types, \
     to_char(gi.first_release_date, 'YYYY-MM-DD') AS first_date, gi.first_release_prec AS first_prec \
     FROM mb_release_group g LEFT JOIN mb_release_group_info gi ON gi.release_group_mbid = g.mbid \
     WHERE g.mbid = COALESCE((SELECT release_group_mbid FROM mb_release WHERE mbid = $1::text::uuid), \
       $1::text::uuid)";
// The release asked for when `$2` is one of the group's, else its earliest.
const RELEASE_SQL: &str =
    "SELECT r.mbid::text AS mbid, to_char(ri.release_date, 'YYYY-MM-DD') AS date, \
     ri.release_prec AS prec, ri.country::text AS country \
     FROM mb_release r LEFT JOIN mb_release_info ri ON ri.release_mbid = r.mbid \
     WHERE r.release_group_mbid = $1::text::uuid \
     ORDER BY (r.mbid = $2::text::uuid) DESC, ri.release_date ASC NULLS LAST, \
       r.year ASC NULLS LAST, r.mbid ASC LIMIT 1";
const LABELS_SQL: &str = "SELECT l.mbid::text AS mbid, l.name, rl.catalogue_number \
     FROM mb_release_label rl JOIN mb_label l ON l.mbid = rl.label_mbid \
     WHERE rl.release_mbid = $1::text::uuid ORDER BY l.name, rl.catalogue_number, l.mbid LIMIT 10";
const RECORDING_EXISTS_SQL: &str = "SELECT 1 AS one FROM mb_recording WHERE mbid = $1::text::uuid";
const CREDITS_SQL: &str = "SELECT t.name AS link, a.mbid::text AS mbid, a.name, ar.detail \
     FROM mb_artist_recording ar JOIN mb_link_type t ON t.id = ar.link_type \
     JOIN mb_artist a ON a.mbid = ar.artist_mbid \
     WHERE ar.recording_mbid = $1::text::uuid ORDER BY a.name, a.mbid, ar.link_type LIMIT 300";
const WORKS_SQL: &str =
    "SELECT w.mbid::text AS mbid, w.name, w.work_type FROM mb_recording_work rw \
     JOIN mb_work w ON w.mbid = rw.work_mbid WHERE rw.recording_mbid = $1::text::uuid \
     ORDER BY w.name, w.mbid LIMIT 10";
const WRITERS_SQL: &str = "SELECT aw.work_mbid::text AS work_mbid, t.name AS link, \
     a.mbid::text AS mbid, a.name \
     FROM mb_artist_work aw JOIN mb_link_type t ON t.id = aw.link_type \
     JOIN mb_artist a ON a.mbid = aw.artist_mbid \
     WHERE aw.work_mbid = ANY($1::text[]::uuid[]) ORDER BY a.name, a.mbid, aw.work_mbid, aw.link_type LIMIT 300";

/// `{mbid, name, iso_3166_1}` for the area columns under `prefix`, or `None`.
fn area(row: &Row, prefix: &str) -> Result<Option<Value>, Error> {
    let col = |name: &str| format!("{prefix}{name}");
    let mbid: Option<String> = row.try_get(col("mbid").as_str())?;
    mbid.map(|mbid| {
        Ok(json!({
            "mbid": mbid,
            "name": row.try_get::<_, String>(col("name").as_str())?,
            "iso_3166_1": row.try_get::<_, Option<String>>(col("iso").as_str())?,
        }))
    })
    .transpose()
}

fn name_refs(rows: &[Row]) -> Result<Vec<Value>, Error> {
    rows.iter()
        .map(|r| {
            Ok(json!({
                "mbid": r.try_get::<_, String>("mbid")?,
                "name": r.try_get::<_, String>("name")?,
            }))
        })
        .collect()
}

/// Read one answer on one mirror transaction; `None` when the id is unknown.
pub(crate) async fn read(db: &impl PgQuery, extra: &Extra) -> Result<Option<Value>, Error> {
    match extra {
        Extra::ArtistAbout(mbid) => about(db, mbid).await,
        Extra::ArtistRelated { mbid, limit } => related(db, mbid, *limit).await,
        Extra::Genres => genres(db).await,
        Extra::GenreArtists { mbid, limit, after } => {
            genre_artists(db, mbid, *limit, after.as_ref()).await
        }
        Extra::ReleaseInfo(mbid) => release_info(db, mbid).await,
        Extra::Credits(mbid) => credits(db, mbid).await,
    }
}

async fn about(db: &impl PgQuery, mbid: &str) -> Result<Option<Value>, Error> {
    let found = db.query_typed(ABOUT_SQL, &[text_param(&mbid)]).await?;
    let Some(row) = found.first() else {
        return Ok(None);
    };
    let (aliases, genres, links) = try_join3(
        db.query_typed(ALIASES_SQL, &[text_param(&mbid)]),
        db.query_typed(GENRES_SQL, &[text_param(&mbid)]),
        db.query_typed(LINKS_SQL, &[text_param(&mbid)]),
    )
    .await?;
    let aliases = aliases
        .iter()
        .map(|r| {
            let locale: String = r.try_get("locale")?;
            Ok(json!({
                "name": r.try_get::<_, String>("name")?,
                "locale": (!locale.is_empty()).then_some(locale),
                "primary": r.try_get::<_, bool>("is_primary")?,
            }))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let links = links
        .iter()
        .map(|r| {
            Ok(json!({
                "kind": r.try_get::<_, String>("kind")?,
                "url": r.try_get::<_, String>("url")?,
            }))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let begin = partial_date(row.try_get("begin_date")?, row.try_get("begin_prec")?);
    let end = partial_date(row.try_get("end_date")?, row.try_get("end_prec")?);
    Ok(Some(json!({
        "artist": artist(row)?,
        "area": area(row, "area_")?,
        "begin_area": area(row, "begin_area_")?,
        "life_span": {"begin": begin, "end": end, "ended": row.try_get::<_, bool>("ended")?},
        "aliases": aliases,
        "genres": name_refs(&genres)?,
        "links": links,
    })))
}

async fn related(db: &impl PgQuery, mbid: &str, limit: i64) -> Result<Option<Value>, Error> {
    let (known, rows) = try_join(
        db.query_typed(ARTIST_EXISTS_SQL, &[text_param(&mbid)]),
        db.query_typed(RELATED_SQL, &[text_param(&mbid), (&limit, Type::INT8)]),
    )
    .await?;
    if known.is_empty() {
        return Ok(None);
    }
    let items = rows
        .iter()
        .map(|r| Ok(json!({"artist": artist(r)?, "reason": r.try_get::<_, String>("reason")?})))
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(Some(json!({"items": items})))
}

async fn genres(db: &impl PgQuery) -> Result<Option<Value>, Error> {
    let rows = db.query_typed(GENRE_LIST_SQL, &[]).await?;
    let items = rows
        .iter()
        .map(|r| {
            Ok(json!({
                "mbid": r.try_get::<_, String>("mbid")?,
                "name": r.try_get::<_, String>("name")?,
                "artist_count": r.try_get::<_, i64>("artist_count")?,
            }))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(Some(json!({"items": items})))
}

async fn genre_artists(
    db: &impl PgQuery,
    mbid: &str,
    limit: i64,
    after: Option<&Cursor>,
) -> Result<Option<Value>, Error> {
    let found = db.query_typed(GENRE_SQL, &[text_param(&mbid)]).await?;
    let Some(genre) = found.first() else {
        return Ok(None);
    };
    let size = limit + 1;
    let (name, last) = (after.map(|c| &c.name), after.map(|c| &c.mbid));
    let mut rows = db
        .query_typed(
            GENRE_ARTISTS_SQL,
            &[
                text_param(&mbid),
                text_param(&name),
                text_param(&last),
                (&size, Type::INT8),
            ],
        )
        .await?;
    let keep = usize::try_from(limit).unwrap_or(usize::MAX);
    let more = rows.len() > keep;
    rows.truncate(keep);
    let next = match (more, rows.last()) {
        (true, Some(last)) => Some(
            Cursor {
                name: last.try_get("name")?,
                mbid: last.try_get("mbid")?,
            }
            .encode(),
        ),
        _ => None,
    };
    let items = rows
        .iter()
        .map(artist)
        .collect::<Result<Vec<ArtistHit>, _>>()?;
    Ok(Some(json!({
        "genre": {
            "mbid": genre.try_get::<_, String>("mbid")?,
            "name": genre.try_get::<_, String>("name")?,
        },
        "items": items,
        "next_cursor": next,
    })))
}

async fn release_info(db: &impl PgQuery, mbid: &str) -> Result<Option<Value>, Error> {
    let found = db.query_typed(GROUP_SQL, &[text_param(&mbid)]).await?;
    let Some(group) = found.first() else {
        return Ok(None);
    };
    let group_mbid: String = group.try_get("mbid")?;
    let artist_mbid: Option<String> = group.try_get("artist_mbid")?;
    let (releases, genres) = try_join(
        db.query_typed(RELEASE_SQL, &[text_param(&group_mbid), text_param(&mbid)]),
        db.query_typed(GENRES_SQL, &[text_param(&artist_mbid)]),
    )
    .await?;
    let release = match releases.first() {
        None => Value::Null,
        Some(r) => {
            let release_mbid: String = r.try_get("mbid")?;
            let labels = db
                .query_typed(LABELS_SQL, &[text_param(&release_mbid)])
                .await?
                .iter()
                .map(|l| {
                    let number: String = l.try_get("catalogue_number")?;
                    Ok(json!({
                        "mbid": l.try_get::<_, String>("mbid")?,
                        "name": l.try_get::<_, String>("name")?,
                        "catalogue_number": (!number.is_empty()).then_some(number),
                    }))
                })
                .collect::<Result<Vec<_>, Error>>()?;
            json!({
                "mbid": release_mbid,
                "date": partial_date(r.try_get("date")?, r.try_get("prec")?),
                "country": r.try_get::<_, Option<String>>("country")?,
                "labels": labels,
            })
        }
    };
    let bits: i16 = group.try_get("secondary_types")?;
    let secondary: Vec<&str> = SECONDARY_TYPES
        .iter()
        .enumerate()
        .filter(|(n, _)| bits & (1 << n) != 0)
        .map(|(_, name)| *name)
        .collect();
    let first: Option<String> = group.try_get("first_date")?;
    Ok(Some(json!({
        "release_group": {
            "mbid": group_mbid,
            "primary_type": group.try_get::<_, Option<String>>("primary_type")?,
            "secondary_types": secondary,
            "first_release_date": partial_date(first.clone(), group.try_get("first_prec")?),
            "first_release_sort": first,
        },
        "release": release,
        "genres": name_refs(&genres)?,
    })))
}

async fn credits(db: &impl PgQuery, mbid: &str) -> Result<Option<Value>, Error> {
    let (known, credited, works) = try_join3(
        db.query_typed(RECORDING_EXISTS_SQL, &[text_param(&mbid)]),
        db.query_typed(CREDITS_SQL, &[text_param(&mbid)]),
        db.query_typed(WORKS_SQL, &[text_param(&mbid)]),
    )
    .await?;
    if known.is_empty() {
        return Ok(None);
    }
    // One entry per person and role; a person's details in one role are joined.
    let mut people: Vec<(&str, String, String, Option<String>)> = Vec::new();
    for row in &credited {
        let role = role(&row.try_get::<_, String>("link")?);
        let (person, detail): (String, Option<String>) =
            (row.try_get("mbid")?, row.try_get("detail")?);
        match people.iter_mut().find(|p| p.0 == role && p.1 == person) {
            Some(p) => p.3 = join_detail(p.3.take(), detail),
            None => people.push((role, person, row.try_get("name")?, detail)),
        }
    }
    let roles: Vec<Value> = ROLE_ORDER
        .iter()
        .filter_map(|role| {
            let people: Vec<Value> = people
                .iter()
                .filter(|p| p.0 == *role)
                .map(|(_, mbid, name, detail)| {
                    json!({"artist": {"mbid": mbid, "name": name}, "detail": detail})
                })
                .collect();
            (!people.is_empty()).then(|| json!({"role": role, "people": people}))
        })
        .collect();
    let work_ids: Vec<String> = works
        .iter()
        .map(|w| w.try_get("mbid"))
        .collect::<Result<_, _>>()?;
    let writers = if work_ids.is_empty() {
        Vec::new()
    } else {
        db.query_typed(WRITERS_SQL, &[(&work_ids, Type::TEXT_ARRAY)])
            .await?
    };
    let works = works
        .iter()
        .map(|w| {
            let id: String = w.try_get("mbid")?;
            let mut credits = Vec::new();
            for r in &writers {
                let link = role(&r.try_get::<_, String>("link")?);
                if r.try_get::<_, String>("work_mbid")? == id && WRITER_ROLES.contains(&link) {
                    credits.push(json!({
                        "role": link,
                        "artist": {
                            "mbid": r.try_get::<_, String>("mbid")?,
                            "name": r.try_get::<_, String>("name")?,
                        },
                    }));
                }
            }
            Ok(json!({
                "mbid": id,
                "name": w.try_get::<_, String>("name")?,
                "type": w.try_get::<_, Option<String>>("work_type")?,
                "writers": credits,
            }))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(Some(
        json!({"recording_mbid": mbid, "roles": roles, "works": works}),
    ))
}

fn join_detail(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) if a.split(", ").all(|d| d != b) => Some(format!("{a}, {b}")),
        (None, b) => b,
        (a, _) => a,
    }
}

/// The route's id is a catalogue MBID, or the route has none.
pub(crate) fn id_is_valid(route: Route<'_>) -> bool {
    route.id().is_none_or(is_catalogue_mbid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_dates_keep_their_precision() {
        let day = || Some("1973-03-01".to_owned());
        assert_eq!(partial_date(day(), Some(4)).as_deref(), Some("1973"));
        assert_eq!(partial_date(day(), Some(7)).as_deref(), Some("1973-03"));
        assert_eq!(partial_date(day(), Some(10)).as_deref(), Some("1973-03-01"));
        assert_eq!(partial_date(None, Some(4)), None);
    }

    #[test]
    fn link_types_map_to_roles_and_unknown_names_are_other() {
        assert_eq!(role("Producer"), "producer");
        assert_eq!(role("mix"), "mix");
        assert_eq!(role("librettist"), "lyricist");
        assert_eq!(role("tambourine wrangler"), "other");
    }

    #[test]
    fn details_join_without_repeats() {
        let join =
            |a: Option<&str>, b: Option<&str>| join_detail(a.map(Into::into), b.map(Into::into));
        assert_eq!(
            join(Some("guitar"), Some("bass")).as_deref(),
            Some("guitar, bass")
        );
        assert_eq!(
            join(Some("guitar"), Some("guitar")).as_deref(),
            Some("guitar")
        );
        assert_eq!(join(None, Some("bass")).as_deref(), Some("bass"));
        assert_eq!(join(Some("bass"), None).as_deref(), Some("bass"));
    }

    #[test]
    fn cursors_have_one_spelling() {
        let mbid = "bbbbbbbb-0000-4000-8000-000000000001";
        let cursor = Cursor {
            name: "Sigur Rós: Ágætis".into(),
            mbid: mbid.into(),
        };
        assert_eq!(Cursor::decode(&cursor.encode()), Some(cursor.clone()));
        let raw = |text: &str| crate::b64::encode(text.as_bytes());
        for bad in [
            String::new(),
            "!!".into(),
            format!("{}=", cursor.encode()),
            raw("c2:bbbbbbbb-0000-4000-8000-000000000001:A"),
            raw("c1:not-a-uuid-not-a-uuid-not-a-uuid-xx:A"),
            raw(&format!("c1:{}:", mbid)),
            raw(&format!("c1:{}:A\0B", mbid)),
            raw(&format!("c1:{}A", mbid)),
            // An uppercase MBID has a second spelling.
            raw(&format!("c1:{}:A", mbid.to_ascii_uppercase())),
        ] {
            assert_eq!(Cursor::decode(&bad), None, "{bad}");
        }
    }

    #[test]
    fn routes_take_exactly_their_own_shape() {
        let id = "bbbbbbbb-0000-4000-8000-000000000001";
        let route = |p: &str| Route::parse(p).map(Route::template);
        assert_eq!(route("/v1/genres"), Some("/v1/genres"));
        assert_eq!(
            route(&format!("/v1/artists/{id}/about")),
            Some("/v1/artists/{mbid}/about")
        );
        for none in [
            format!("/v1/artists/{id}"),
            "/v1/artists//about".into(),
            format!("/v1/artists/{id}/about/x"),
            format!("/v1/genres/{id}"),
            "/v1/genres/".into(),
            "/v1/events".into(),
            format!("/v1/release-groups/{id}"),
            format!("/v1/release-groups/{id}/art"),
            format!("/v1/tracks/{id}"),
            format!("/v1/tracks/{id}/lyrics"),
        ] {
            assert_eq!(route(&none), None, "{none}");
        }
    }
}
