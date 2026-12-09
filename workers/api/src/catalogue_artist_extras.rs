//! `GET /v1/artists/{mbid}/extras`, `/pick` and `/sections/{section}`: what
//! the artist page adds under its top tracks. Each is its own read, so a slow
//! or failing one never hides the others.
//!
//! Only CC0 mirror data is read; MusicBrainz tags, genres and ratings are
//! CC BY-NC-SA and never are. "Fans also like" is therefore the artists who
//! share recording credits with this one. `mb_recording_credit` has no index
//! on `artist_mbid` yet (PARITY-MB-DATA wishlist): until it has one, a loaded
//! table makes the two credit reads scan it. Credits are capped at `CREDITS`
//! recordings, in recording order, so a prolific artist costs a bounded join.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use tokio_postgres::{types::Type, Error};

use crate::{
    catalogue::{release_art_path, Playable},
    catalogue_detail::{param, Titles, ARTIST_SQL, ARTIST_TRACKS_SQL},
    catalogue_search::{album, artist, AlbumHit, ArtistHit, TrackHit},
    postgres::PgQuery,
};

const SHOW_ALL: usize = 100;
const CREDITS: i64 = 5000;
const PICK_CANDIDATES: usize = 300;

const LINKS_SQL: &str = "SELECT l.link_name, u.url FROM mb_artist_url l \
     JOIN mb_url u ON u.mbid = l.url_mbid WHERE l.artist_mbid = $1::text::uuid \
     ORDER BY l.link_name, u.url LIMIT 100";
// Groups holding a recording this artist is credited on, minus their own
// releases and groups. `$3` bounds the credited recordings, `$2` the rows.
const APPEARS_ON_SQL: &str = "WITH credited AS (SELECT recording_mbid FROM mb_recording_credit \
       WHERE artist_mbid = $1::text::uuid ORDER BY recording_mbid LIMIT $3), \
     editions AS (SELECT DISTINCT t.release_mbid FROM credited c \
       JOIN mb_track t ON t.recording_mbid = c.recording_mbid), \
     groups AS (SELECT r.release_group_mbid AS gid, min(r.year) AS year FROM editions e \
       JOIN mb_release r ON r.mbid = e.release_mbid \
       WHERE r.release_group_mbid IS NOT NULL AND r.artist_mbid IS DISTINCT FROM $1::text::uuid \
       GROUP BY r.release_group_mbid) \
     SELECT g.mbid::text AS mbid, g.name AS title, g.\"type\" AS type, h.year, \
       g.artist_mbid::text AS artist_mbid, a.name AS artist \
     FROM groups h JOIN mb_release_group g ON g.mbid = h.gid \
     LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid \
     WHERE g.artist_mbid IS DISTINCT FROM $1::text::uuid \
     ORDER BY h.year DESC NULLS LAST, g.name ASC, g.mbid ASC LIMIT $2";
// Co-credited artists by distinct shared recordings. The second read of
// `mb_recording_credit` is by its primary key (recording, position).
const FANS_SQL: &str = "WITH mine AS (SELECT recording_mbid FROM mb_recording_credit \
       WHERE artist_mbid = $1::text::uuid ORDER BY recording_mbid LIMIT $3) \
     SELECT a.mbid::text AS mbid, a.name, a.type, a.country::text AS country \
     FROM (SELECT o.artist_mbid, count(DISTINCT o.recording_mbid) AS shared FROM mine \
         JOIN mb_recording_credit o ON o.recording_mbid = mine.recording_mbid \
         WHERE o.artist_mbid <> $1::text::uuid GROUP BY o.artist_mbid) s \
     JOIN mb_artist a ON a.mbid = s.artist_mbid \
     ORDER BY s.shared DESC, a.name ASC, a.mbid ASC LIMIT $2";
// A recording qualifies only when at least 2 distinct members played it:
// the answer must never single out one member's listening. Plays marked
// private (and the owner's probe plays, marked by migration 0082) never
// count. Only the track id leaves the database, never a count or a member.
const PICK_SQL: &str = "SELECT l.track_id FROM public.stream_play_ledger AS l \
     WHERE l.track_id = ANY($1::text[]) AND l.bytes_served > 0 \
       AND NOT EXISTS (SELECT 1 FROM public.private_plays AS p \
         WHERE p.user_id = l.user_id AND p.play_key = l.idempotency_key) \
     GROUP BY l.track_id HAVING count(DISTINCT l.user_id) >= 2 \
     ORDER BY count(DISTINCT l.user_id) DESC, count(*) DESC, l.track_id ASC LIMIT 1";

// Priority order of the About links, one per kind so each label is unique;
// kinds the mirror carries that are not listed (streaming, image) are not shown.
const LINK_LABELS: [(&str, &str); 8] = [
    ("official homepage", "Official site"),
    ("social network", "Social"),
    ("bandcamp", "Bandcamp"),
    ("soundcloud", "SoundCloud"),
    ("wikipedia", "Wikipedia"),
    ("wikidata", "Wikidata"),
    ("youtube", "YouTube"),
    ("youtube music", "YouTube Music"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Section {
    AppearsOn,
    FansAlsoLike,
}

impl Section {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "appears-on" => Some(Self::AppearsOn),
            "fans-also-like" => Some(Self::FansAlsoLike),
            _ => None,
        }
    }

    fn slug(self) -> &'static str {
        match self {
            Self::AppearsOn => "appears-on",
            Self::FansAlsoLike => "fans-also-like",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route<'a> {
    Extras(&'a str),
    Pick(&'a str),
    Section(&'a str, Section),
}

/// The routes under `/v1/artists/{mbid}/`; the handler validates the id.
pub(crate) fn route(path: &str) -> Option<Route<'_>> {
    let mut parts = path.strip_prefix("/v1/artists/")?.split('/');
    let mbid = parts.next().filter(|mbid| !mbid.is_empty())?;
    match (parts.next()?, parts.next(), parts.next()) {
        ("extras", None, _) => Some(Route::Extras(mbid)),
        ("pick", None, _) => Some(Route::Pick(mbid)),
        ("sections", Some(name), None) => Section::parse(name).map(|s| Route::Section(mbid, s)),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    pub r#type: Option<String>,
    pub country: Option<String>,
    pub links: Vec<Link>,
}

/// A recording on the earliest release that holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recording {
    pub mbid: String,
    pub release_mbid: String,
    pub year: Option<i16>,
}

/// The artist's earliest recordings, on the earliest release that holds each,
/// from which the pick is chosen once the caller's playable ones are known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickCandidates {
    pub artist: ArtistHit,
    pub recordings: Vec<Recording>,
}

impl PickCandidates {
    /// The candidates the caller can play, by the track id that play opens.
    pub fn by_track_id(&self, playable: &Playable) -> HashMap<String, &Recording> {
        self.recordings
            .iter()
            .flat_map(|r| {
                let copies = playable.copies(&r.mbid).iter();
                copies.filter_map(move |a| Some((a.track_id.clone()?, r)))
            })
            .collect()
    }

    pub fn pick_hit(
        &self,
        recording: &Recording,
        track_id: String,
        titles: &Titles,
    ) -> Option<TrackHit> {
        let (title, duration_ms, release) = titles.get(&recording.mbid)?;
        Some(TrackHit {
            mbid: recording.mbid.clone(),
            title: title.clone(),
            artist_mbid: Some(self.artist.mbid.clone()),
            artist: Some(self.artist.name.clone()),
            artists: Vec::new(),
            artist_credit: None,
            release_mbid: Some(recording.release_mbid.clone()),
            release: Some(release.clone()),
            year: recording.year,
            duration_ms: *duration_ms,
            art_url: release_art_path(&recording.release_mbid),
            available: true,
            track_id: Some(track_id),
        })
    }
}

/// An empty list reads back as `Albums`, and renders the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Items {
    Albums(Vec<AlbumHit>),
    Artists(Vec<ArtistHit>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionPage {
    pub artist: ArtistHit,
    pub section: Section,
    pub items: Items,
}

impl SectionPage {
    pub fn render(self) -> serde_json::Value {
        serde_json::json!({
            "artist": self.artist,
            "section": self.section.slug(),
            "items": self.items,
        })
    }
}

fn web_url(url: &str) -> bool {
    let host = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    host.is_some_and(|host| !host.is_empty())
        && url.len() <= 2048
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// The first web URL of each known kind, in priority order.
fn links(rows: &[(String, String)]) -> Vec<Link> {
    LINK_LABELS
        .iter()
        .filter_map(|&(kind, label)| {
            let (_, url) = rows.iter().find(|(k, u)| k == kind && web_url(u))?;
            Some(Link {
                label: label.to_owned(),
                url: url.clone(),
            })
        })
        .collect()
}

async fn albums(db: &impl PgQuery, mbid: &&str, limit: usize) -> Result<Vec<AlbumHit>, Error> {
    let (limit, credits) = (i64::try_from(limit).unwrap_or(i64::MAX), CREDITS);
    let rows = db
        .query_typed(
            APPEARS_ON_SQL,
            &[param(mbid), (&limit, Type::INT8), (&credits, Type::INT8)],
        )
        .await?;
    rows.iter().map(album).collect()
}

async fn fans(db: &impl PgQuery, mbid: &&str, limit: usize) -> Result<Vec<ArtistHit>, Error> {
    let (limit, credits) = (i64::try_from(limit).unwrap_or(i64::MAX), CREDITS);
    let rows = db
        .query_typed(
            FANS_SQL,
            &[param(mbid), (&limit, Type::INT8), (&credits, Type::INT8)],
        )
        .await?;
    rows.iter().map(artist).collect()
}

/// The About card on one mirror transaction; `None` when the id is unknown.
pub(crate) async fn read_extras(db: &impl PgQuery, mbid: &str) -> Result<Option<About>, Error> {
    let mbid = &mbid;
    let found = db.query_typed(ARTIST_SQL, &[param(mbid)]).await?;
    let Some(row) = found.first() else {
        return Ok(None);
    };
    let artist = artist(row)?;
    let urls = db.query_typed(LINKS_SQL, &[param(mbid)]).await?;
    let urls = urls
        .iter()
        .map(|row| Ok((row.try_get("link_name")?, row.try_get("url")?)))
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(Some(About {
        r#type: artist.r#type,
        country: artist.country,
        links: links(&urls),
    }))
}

/// The artist's first `PICK_CANDIDATES` recordings, one each, in the order the
/// artist page lists them; `None` when the id is unknown.
pub(crate) async fn read_pick_candidates(
    db: &impl PgQuery,
    mbid: &str,
) -> Result<Option<PickCandidates>, Error> {
    let mbid = &mbid;
    let found = db.query_typed(ARTIST_SQL, &[param(mbid)]).await?;
    let Some(row) = found.first() else {
        return Ok(None);
    };
    let artist = artist(row)?;
    let rows = db.query_typed(ARTIST_TRACKS_SQL, &[param(mbid)]).await?;
    let mut seen = HashSet::new();
    let mut recordings = Vec::new();
    for row in &rows {
        let recording = Recording {
            mbid: row.try_get("mbid")?,
            release_mbid: row.try_get("release_mbid")?,
            year: row.try_get("year")?,
        };
        if seen.insert(recording.mbid.clone()) {
            recordings.push(recording);
        }
        if recordings.len() == PICK_CANDIDATES {
            break;
        }
    }
    Ok(Some(PickCandidates { artist, recordings }))
}

/// One section in full (up to 100 items); `None` when the id is unknown.
pub(crate) async fn read_section(
    db: &impl PgQuery,
    mbid: &str,
    section: Section,
) -> Result<Option<SectionPage>, Error> {
    let mbid = &mbid;
    let found = db.query_typed(ARTIST_SQL, &[param(mbid)]).await?;
    let Some(row) = found.first() else {
        return Ok(None);
    };
    let items = match section {
        Section::AppearsOn => Items::Albums(albums(db, mbid, SHOW_ALL).await?),
        Section::FansAlsoLike => Items::Artists(fans(db, mbid, SHOW_ALL).await?),
    };
    Ok(Some(SectionPage {
        artist: artist(row)?,
        section,
        items,
    }))
}

/// The track id most members played, among `track_ids`; `None` below 2 members.
pub(crate) async fn read_pick(
    db: &impl PgQuery,
    track_ids: &[String],
) -> Result<Option<String>, Error> {
    let rows = db
        .query_typed(PICK_SQL, &[(&track_ids, Type::TEXT_ARRAY)])
        .await?;
    rows.first().map(|row| row.try_get("track_id")).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_are_exactly_the_three_nested_shapes() {
        const A: &str = "/v1/artists/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        assert_eq!(route(&format!("{A}/extras")), Some(Route::Extras(&A[12..])));
        assert_eq!(route(&format!("{A}/pick")), Some(Route::Pick(&A[12..])));
        assert_eq!(
            route(&format!("{A}/sections/fans-also-like")),
            Some(Route::Section(&A[12..], Section::FansAlsoLike))
        );
        for path in [
            A,
            "/v1/artists//extras",
            &format!("{A}/extras/"),
            &format!("{A}/extras/x"),
            &format!("{A}/pick/"),
            &format!("{A}/pick/x"),
            &format!("{A}/sections"),
            &format!("{A}/sections/"),
            &format!("{A}/sections/popular"),
            &format!("{A}/sections/appears-on/x"),
            "/v1/releases/x/extras",
        ] {
            assert_eq!(route(path), None, "{path}");
        }
    }

    // The edge cache reads these back, and a read that fails is a silent miss.
    #[test]
    fn cached_extras_read_back_as_written() {
        let artist = ArtistHit {
            mbid: "a".into(),
            name: "Artist".into(),
            r#type: None,
            country: Some("GB".into()),
        };
        let fans = SectionPage {
            artist: artist.clone(),
            section: Section::FansAlsoLike,
            items: Items::Artists(vec![artist.clone()]),
        };
        let about = About {
            r#type: None,
            country: None,
            links: links(&[("wikipedia".into(), "https://en.wikipedia.org/wiki/A".into())]),
        };
        let pick = PickCandidates {
            artist,
            recordings: vec![Recording {
                mbid: "r".into(),
                release_mbid: "e".into(),
                year: Some(1970),
            }],
        };
        let read = |value: &serde_json::Value| value.to_string();
        assert_eq!(
            serde_json::from_str::<SectionPage>(&read(&serde_json::to_value(&fans).unwrap()))
                .unwrap(),
            fans
        );
        assert_eq!(
            serde_json::from_str::<About>(&read(&serde_json::to_value(&about).unwrap())).unwrap(),
            about
        );
        assert_eq!(
            serde_json::from_str::<PickCandidates>(&read(&serde_json::to_value(&pick).unwrap()))
                .unwrap(),
            pick
        );
    }

    #[test]
    fn links_keep_the_first_known_web_url_of_each_kind_in_priority_order() {
        let row = |kind: &str, url: &str| (kind.to_owned(), url.to_owned());
        let rows = vec![
            row("youtube", "https://youtube.com/@a"),
            row("youtube", "https://youtube.com/@b"),
            row("wikidata", "http://www.wikidata.org/entity/Q1"),
            row("wikipedia", "https://en.wikipedia.org/wiki/A"),
            row("wikipedia", "https://en.wikipedia.org/wiki/B"),
            row("official homepage", "javascript:alert(1)"),
            row("official homepage", "ftp://a.example/"),
            row("official homepage", "https://"),
            row("official homepage", "https://a.example/a b"),
            row("official homepage", "https://a.example/"),
            row("official homepage", "https://b.example/"),
            row("streaming", "https://stream.example/a"),
            row("image", "https://img.example/a.jpg"),
        ];
        let labels = links(&rows)
            .into_iter()
            .map(|l| (l.label, l.url))
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                ("Official site", "https://a.example/"),
                ("Wikipedia", "https://en.wikipedia.org/wiki/A"),
                ("Wikidata", "http://www.wikidata.org/entity/Q1"),
                ("YouTube", "https://youtube.com/@a"),
            ]
            .map(|(label, url)| (label.to_owned(), url.to_owned()))
        );
    }
}
