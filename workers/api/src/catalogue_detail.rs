//! `GET /v1/artists/{mbid}` and `GET /v1/release-groups/{mbid}`: artist and
//! album pages over the whole MusicBrainz mirror.
//!
//! Every lookup is a primary-key or `mb_release` index read (`artist_mbid`,
//! `release_group_mbid`); `mb_release_group` has no artist index, so an
//! artist's albums are found through their releases. MusicBrainz has no
//! popularity data: top tracks are the ones the caller can already play,
//! then the recordings of the artist's earliest Album-type releases. The
//! candidates are the first few editions of each album group: every edition of
//! a prolific artist would crowd a published album out, but editions share only
//! some recordings, so one is not enough. Candidates carry no titles; only the
//! ten shown are read from `mb_recording` and `mb_release`, because joining all
//! of them there is most of a first visit's time.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use tokio_postgres::{
    types::{ToSql, Type},
    Error,
};

use crate::{
    catalogue::{release_art_path, Playable},
    catalogue_search::{album, artist, AlbumHit, ArtistHit, TrackHit},
    postgres::PgQuery,
};

const TOP_TRACKS: usize = 10;

const ARTIST_SQL: &str = "SELECT mbid::text AS mbid, name, type, country::text AS country \
     FROM mb_artist WHERE mbid = $1::text::uuid";
const ARTIST_ALBUMS_SQL: &str =
    "SELECT g.mbid::text AS mbid, g.name AS title, g.\"type\" AS type, \
     h.year, g.artist_mbid::text AS artist_mbid, a.name AS artist \
     FROM (SELECT r.release_group_mbid AS gid, min(r.year) AS year FROM mb_release r \
       WHERE r.artist_mbid = $1::text::uuid AND r.release_group_mbid IS NOT NULL \
       GROUP BY r.release_group_mbid) h \
     JOIN mb_release_group g ON g.mbid = h.gid LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid \
     WHERE g.\"type\" IS NOT NULL \
     ORDER BY h.year DESC NULLS LAST, g.name ASC, g.mbid ASC LIMIT 100";
const ARTIST_TRACKS_SQL: &str = "WITH ed AS (SELECT mbid, year, release_type, \
         row_number() OVER (PARTITION BY COALESCE(release_group_mbid, mbid) \
           ORDER BY year ASC NULLS LAST, mbid ASC) AS n \
       FROM mb_release WHERE artist_mbid = $1::text::uuid), \
       rel AS MATERIALIZED (SELECT mbid, year, \
         row_number() OVER (ORDER BY (release_type = 'Album') DESC NULLS LAST, \
           year ASC NULLS LAST, mbid ASC) AS ord FROM ed WHERE n <= 3 ORDER BY ord LIMIT 150) \
     SELECT t.recording_mbid::text AS mbid, rel.mbid::text AS release_mbid, rel.year \
     FROM rel JOIN mb_track t ON t.release_mbid = rel.mbid \
     ORDER BY rel.ord ASC, t.medium_no ASC, t.track_no ASC LIMIT 2000";
const TITLES_SQL: &str = "SELECT w.recording AS mbid, rec.title, rec.duration_ms, \
     rel.title AS release_title \
     FROM unnest($1::text[], $2::text[]) AS w(recording, release) \
     JOIN mb_recording rec ON rec.mbid = w.recording::uuid \
     JOIN mb_release rel ON rel.mbid = w.release::uuid";

/// What a shown track still needs from the mirror: its title and length and
/// its release's title, by recording.
pub type Titles = HashMap<String, (String, Option<i32>, String)>;
const GROUP_SQL: &str = "SELECT g.mbid::text AS mbid, g.name AS title, g.\"type\" AS type, \
     (SELECT min(r.year) FROM mb_release r WHERE r.release_group_mbid = g.mbid) AS year, \
     g.artist_mbid::text AS artist_mbid, a.name AS artist \
     FROM mb_release_group g LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid \
     WHERE g.mbid = COALESCE((SELECT release_group_mbid FROM mb_release WHERE mbid = $1::text::uuid), \
       $1::text::uuid)";
const GROUP_TRACKS_SQL: &str = "WITH rel AS MATERIALIZED (SELECT mbid, year FROM mb_release \
       WHERE release_group_mbid = $1::text::uuid \
       ORDER BY year ASC NULLS LAST, mbid ASC LIMIT 20) \
     SELECT rel.mbid::text AS release_mbid, t.recording_mbid::text AS mbid, \
       rec.title, rec.duration_ms, t.medium_no, t.track_no \
     FROM rel JOIN mb_track t ON t.release_mbid = rel.mbid \
     JOIN mb_recording rec ON rec.mbid = t.recording_mbid \
     ORDER BY rel.year ASC NULLS LAST, rel.mbid ASC, t.medium_no ASC, t.track_no ASC LIMIT 1500";

/// An artist with their albums and the tracks `top_tracks` ranks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistPage {
    pub artist: ArtistHit,
    pub albums: Vec<AlbumHit>,
    pub candidates: Vec<TrackHit>,
}

impl ArtistPage {
    /// Playable tracks first, then the rest in release order, up to ten.
    fn top_tracks(&self, available: &Playable) -> Vec<TrackHit> {
        let mut tracks = self.candidates.clone();
        tracks.iter_mut().for_each(|t| t.set_playable(available));
        tracks.sort_by_key(|t| !t.available);
        tracks.truncate(TOP_TRACKS);
        tracks
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AlbumInfo {
    #[serde(flatten)]
    pub hit: AlbumHit,
    pub release_mbid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AlbumTrack {
    pub mbid: String,
    pub title: String,
    pub medium_no: i16,
    pub track_no: i16,
    pub duration_ms: Option<i32>,
    pub artist: Option<String>,
    pub artist_mbid: Option<String>,
    pub release_mbid: String,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
}

/// An album with the tracks of up to 20 of its releases, earliest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumPage {
    pub album: AlbumInfo,
    pub tracks: Vec<AlbumTrack>,
}

impl AlbumPage {
    /// Keep the tracks of one representative release: the one with the most
    /// playable recordings, earliest on a tie. Editions share some recordings,
    /// so "earliest with any playable" picked an edition we never published.
    fn resolve(mut self, available: &Playable) -> Self {
        let mut playable: Vec<(&str, usize)> = Vec::new();
        for t in &mut self.tracks {
            t.available = available.contains_key(&t.mbid);
            t.track_id = available.get(&t.mbid).cloned().flatten();
            match playable.iter_mut().find(|(r, _)| *r == t.release_mbid) {
                Some((_, n)) => *n += usize::from(t.available),
                None => playable.push((&t.release_mbid, usize::from(t.available))),
            }
        }
        let pick = playable
            .iter()
            .fold(None, |best: Option<&(&str, usize)>, r| match best {
                Some(b) if b.1 >= r.1 => best,
                _ => Some(r),
            });
        self.album.release_mbid = pick.map(|(r, _)| (*r).to_owned());
        self.tracks
            .retain(|t| Some(&t.release_mbid) == self.album.release_mbid.as_ref());
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Artist,
    ReleaseGroup,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Page {
    Artist(ArtistPage),
    Album(AlbumPage),
}

impl Page {
    /// The distinct recordings whose `available` flag the response needs.
    pub fn recordings(&self) -> Vec<&str> {
        let mut mbids: Vec<&str> = match self {
            Self::Artist(page) => page.candidates.iter().map(|t| t.mbid.as_str()).collect(),
            Self::Album(page) => page.tracks.iter().map(|t| t.mbid.as_str()).collect(),
        };
        mbids.sort_unstable();
        mbids.dedup();
        mbids
    }

    /// The shown tracks whose titles are not read yet, as (recording, release):
    /// only the page's few top tracks, so the mirror's recording and release
    /// tables are read for ten rows, not for every candidate.
    pub fn untitled(&self, available: &Playable) -> Vec<(String, String)> {
        match self {
            Self::Artist(page) => page
                .top_tracks(available)
                .into_iter()
                .filter(|t| t.title.is_empty())
                .filter_map(|t| Some((t.mbid, t.release_mbid?)))
                .collect(),
            Self::Album(_) => Vec::new(),
        }
    }

    pub fn render(self, available: &Playable, titles: &Titles) -> serde_json::Value {
        match self {
            Self::Artist(page) => {
                let mut tracks = page.top_tracks(available);
                for track in &mut tracks {
                    if let Some((title, duration_ms, release)) = titles.get(&track.mbid) {
                        track.title.clone_from(title);
                        track.duration_ms = *duration_ms;
                        track.release = Some(release.clone());
                    }
                }
                tracks.retain(|t| !t.title.is_empty());
                serde_json::json!({
                    "top_tracks": tracks,
                    "artist": page.artist,
                    "albums": page.albums,
                })
            }
            Self::Album(page) => {
                let page = page.resolve(available);
                serde_json::json!({"album": page.album, "tracks": page.tracks})
            }
        }
    }
}

fn param<'a>(mbid: &'a &str) -> (&'a (dyn ToSql + Sync), Type) {
    (mbid, Type::TEXT)
}

/// Titles for the few tracks a page shows, given as (recording, release).
pub(crate) async fn titles(
    db: &impl PgQuery,
    wanted: &[(String, String)],
) -> Result<Titles, Error> {
    let (recordings, releases): (Vec<&str>, Vec<&str>) = wanted
        .iter()
        .map(|(recording, release)| (recording.as_str(), release.as_str()))
        .unzip();
    let rows = db
        .query_typed(
            TITLES_SQL,
            &[
                (&recordings, Type::TEXT_ARRAY),
                (&releases, Type::TEXT_ARRAY),
            ],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("mbid")?,
                (
                    row.try_get("title")?,
                    row.try_get("duration_ms")?,
                    row.try_get("release_title")?,
                ),
            ))
        })
        .collect()
}

/// Read a page on one mirror transaction; `None` when the id is unknown.
pub(crate) async fn read(db: &impl PgQuery, kind: Kind, mbid: &str) -> Result<Option<Page>, Error> {
    Ok(match kind {
        Kind::Artist => artist_page(db, &mbid).await?.map(Page::Artist),
        Kind::ReleaseGroup => album_page(db, &mbid).await?.map(Page::Album),
    })
}

async fn artist_page(db: &impl PgQuery, mbid: &&str) -> Result<Option<ArtistPage>, Error> {
    let found = db.query_typed(ARTIST_SQL, &[param(mbid)]).await?;
    let Some(row) = found.first() else {
        return Ok(None);
    };
    let artist = artist(row)?;
    let albums = db.query_typed(ARTIST_ALBUMS_SQL, &[param(mbid)]).await?;
    let tracks = db.query_typed(ARTIST_TRACKS_SQL, &[param(mbid)]).await?;
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for row in &tracks {
        let recording: String = row.try_get("mbid")?;
        if !seen.insert(recording.clone()) {
            continue;
        }
        let release_mbid: String = row.try_get("release_mbid")?;
        candidates.push(TrackHit {
            art_url: release_art_path(&release_mbid),
            mbid: recording,
            title: String::new(),
            artist_mbid: Some(artist.mbid.clone()),
            artist: Some(artist.name.clone()),
            release: None,
            year: row.try_get("year")?,
            duration_ms: None,
            release_mbid: Some(release_mbid),
            available: false,
            track_id: None,
        });
    }
    let albums = albums.iter().map(album).collect::<Result<_, _>>()?;
    Ok(Some(ArtistPage {
        artist,
        albums,
        candidates,
    }))
}

/// `mbid` is a release group or one of its releases; the page names the group.
async fn album_page(db: &impl PgQuery, mbid: &&str) -> Result<Option<AlbumPage>, Error> {
    let found = db.query_typed(GROUP_SQL, &[param(mbid)]).await?;
    let Some(group) = found.first() else {
        return Ok(None);
    };
    let hit = album(group)?;
    let artist_mbid: Option<String> = group.try_get("artist_mbid")?;
    let artist: Option<String> = group.try_get("artist")?;
    let rows = db
        .query_typed(GROUP_TRACKS_SQL, &[param(&hit.mbid.as_str())])
        .await?;
    let tracks = rows
        .iter()
        .map(|row| {
            Ok(AlbumTrack {
                mbid: row.try_get("mbid")?,
                title: row.try_get("title")?,
                medium_no: row.try_get("medium_no")?,
                track_no: row.try_get("track_no")?,
                duration_ms: row.try_get("duration_ms")?,
                artist: artist.clone(),
                artist_mbid: artist_mbid.clone(),
                release_mbid: row.try_get("release_mbid")?,
                available: false,
                track_id: None,
            })
        })
        .collect::<Result<_, Error>>()?;
    Ok(Some(AlbumPage {
        album: AlbumInfo {
            hit,
            release_mbid: None,
        },
        tracks,
    }))
}
