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

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use serde::Serialize;
use tokio_postgres::{
    types::{ToSql, Type},
    Error,
};

use crate::{
    catalogue::{display_title, display_title_join, release_art_path, Playable},
    catalogue_credit::{Credit, Credited},
    catalogue_search::{album, artist, playable_first, AlbumHit, ArtistHit, TrackHit},
    play_counts::Plays,
    postgres::PgQuery,
};

const TOP_TRACKS: usize = 10;

pub(crate) const ARTIST_SQL: &str =
    "SELECT mbid::text AS mbid, name, type, country::text AS country \
     FROM mb_artist WHERE mbid = $1::text::uuid";
// Only the newest 200 groups (with ties) are joined to `mb_release_group`; a
// prolific artist has up to thousands. They hold the newest 100 typed ones
// unless 100 or more of them are untyped or missing there, and then the list is
// only shorter, never different. `$2` is the recordings the caller can play, or
// NULL for every album: only groups holding one stay, with their full year.
const ARTIST_ALBUMS_SQL: &str =
    "SELECT g.mbid::text AS mbid, g.name AS title, g.\"type\" AS type, \
     h.year, g.artist_mbid::text AS artist_mbid, a.name AS artist \
     FROM (SELECT gid, year FROM (SELECT r.release_group_mbid AS gid, min(r.year) AS year, \
         rank() OVER (ORDER BY min(r.year) DESC NULLS LAST) AS rk FROM mb_release r \
       WHERE r.artist_mbid = $1::text::uuid AND r.release_group_mbid IS NOT NULL \
         AND ($2::text[] IS NULL OR r.release_group_mbid IN (SELECT r2.release_group_mbid \
           FROM mb_track t JOIN mb_release r2 ON r2.mbid = t.release_mbid \
           WHERE t.recording_mbid = ANY($2::text[]::uuid[]))) \
       GROUP BY r.release_group_mbid) x WHERE rk <= 200) h \
     JOIN mb_release_group g ON g.mbid = h.gid LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid \
     WHERE g.\"type\" IS NOT NULL \
     ORDER BY h.year DESC NULLS LAST, g.name ASC, g.mbid ASC LIMIT 100";
pub(crate) const ARTIST_TRACKS_SQL: &str = "WITH ed AS (SELECT mbid, year, release_type, \
         row_number() OVER (PARTITION BY COALESCE(release_group_mbid, mbid) \
           ORDER BY year ASC NULLS LAST, mbid ASC) AS n \
       FROM mb_release WHERE artist_mbid = $1::text::uuid), \
       rel AS MATERIALIZED (SELECT mbid, year, \
         row_number() OVER (ORDER BY (release_type = 'Album') DESC NULLS LAST, \
           year ASC NULLS LAST, mbid ASC) AS ord FROM ed WHERE n <= 3 ORDER BY ord LIMIT 150) \
     SELECT t.recording_mbid::text AS mbid, rel.mbid::text AS release_mbid, rel.year \
     FROM rel JOIN mb_track t ON t.release_mbid = rel.mbid \
     ORDER BY rel.ord ASC, t.medium_no ASC, t.track_no ASC LIMIT 2000";
// One "recording release" string per shown track, not two arrays: a second
// array's code pushed the browser playback Worker over its Wasm ceiling.
// The artist's playable recordings, on the earliest release that holds each.
const ARTIST_PLAYABLE_TRACKS_SQL: &str = "SELECT mbid, release_mbid, year FROM \
       (SELECT DISTINCT ON (t.recording_mbid) t.recording_mbid::text AS mbid, \
         t.release_mbid::text AS release_mbid, r.year \
       FROM mb_track t JOIN mb_release r ON r.mbid = t.release_mbid \
       WHERE r.artist_mbid = $1::text::uuid AND t.recording_mbid = ANY($2::text[]::uuid[]) \
       ORDER BY t.recording_mbid, (r.release_type = 'Album') DESC NULLS LAST, \
         r.year ASC NULLS LAST, r.mbid ASC) p \
     ORDER BY year ASC NULLS LAST, release_mbid ASC, mbid ASC LIMIT 2000";
// The release artists of the given recordings, most represented first. A
// "Various Artists" compilation is not an artist to recommend from.
#[cfg(not(feature = "browser-playback-worker"))]
const PLAYLIST_ARTISTS_SQL: &str = "SELECT r.artist_mbid::text AS mbid FROM mb_track t \
     JOIN mb_release r ON r.mbid = t.release_mbid \
     WHERE t.recording_mbid = ANY($1::text[]::uuid[]) AND r.artist_mbid IS NOT NULL \
       AND r.artist_mbid <> '89ad4ac3-39f7-470e-963a-56509c546377' \
     GROUP BY r.artist_mbid ORDER BY count(DISTINCT t.recording_mbid) DESC, r.artist_mbid LIMIT 5";
const TITLES_SQL: &str = concat!(
    "SELECT split_part(w.k, ' ', 1) AS mbid, ",
    display_title!(),
    " AS title, rec.duration_ms, \
     rel.title AS release_title FROM unnest($1::text[]) AS w(k) \
     JOIN mb_recording rec ON rec.mbid = split_part(w.k, ' ', 1)::uuid \
     JOIN mb_release rel ON rel.mbid = split_part(w.k, ' ', 2)::uuid",
    display_title_join!()
);

/// What a shown track still needs from the mirror: its title and length and
/// its release's title, by recording.
pub type Titles = HashMap<String, (String, Option<i32>, String)>;
const GROUP_SQL: &str = "SELECT g.mbid::text AS mbid, g.name AS title, g.\"type\" AS type, \
     (SELECT min(r.year) FROM mb_release r WHERE r.release_group_mbid = g.mbid) AS year, \
     g.artist_mbid::text AS artist_mbid, a.name AS artist \
     FROM mb_release_group g LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid \
     WHERE g.mbid = COALESCE((SELECT release_group_mbid FROM mb_release WHERE mbid = $1::text::uuid), \
       $1::text::uuid)";
// One edition per release title and year is read before any second pressing:
// the earliest editions alone are mostly pressings of one tracklist, and miss
// the later expanded ones. 16, not more: these run longer, and a cold read has
// to stay at what the 20 earliest cost.
const GROUP_TRACKS_SQL: &str = concat!(
    "WITH rel AS MATERIALIZED (SELECT mbid, year FROM \
       (SELECT mbid, year, row_number() OVER (PARTITION BY year, title \
           ORDER BY mbid ASC) AS n \
         FROM mb_release WHERE release_group_mbid = $1::text::uuid) ed \
       ORDER BY n, year ASC NULLS LAST, mbid ASC LIMIT 16) \
     SELECT rel.mbid::text AS release_mbid, t.recording_mbid::text AS mbid, ",
    display_title!(),
    " AS title, rec.duration_ms, t.medium_no, t.track_no \
     FROM rel JOIN mb_track t ON t.release_mbid = rel.mbid \
     JOIN mb_recording rec ON rec.mbid = t.recording_mbid",
    display_title_join!(),
    " ORDER BY rel.year ASC NULLS LAST, rel.mbid ASC, t.medium_no ASC, t.track_no ASC LIMIT 1500"
);

/// An artist with their albums and the tracks `top_tracks` ranks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistPage {
    pub artist: ArtistHit,
    pub albums: Vec<AlbumHit>,
    pub candidates: Vec<TrackHit>,
    /// The recordings monthly listeners count over: the same set whatever `playable` says.
    pub pool: Vec<String>,
}

impl ArtistPage {
    /// Playable tracks first, then the rest in release order, up to ten.
    fn top_tracks(&self, available: &Playable) -> Vec<TrackHit> {
        let mut tracks = self.candidates.clone();
        tracks.iter_mut().for_each(|t| t.set_playable(available));
        let mut tracks = playable_first(tracks);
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
    /// A playable song the shown release lacks, listed after its tracks.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub other_edition: bool,
}

/// An album with the tracks of up to 16 of its releases, earliest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumPage {
    pub album: AlbumInfo,
    pub tracks: Vec<AlbumTrack>,
}

impl AlbumPage {
    /// Show one release: the most playable tracks, then the fewest unplayable,
    /// then the earliest. With nothing playable only the date counts, or the
    /// shortest sampler would stand for the album. Playable songs from the other releases follow it. A
    /// song is its recording or its title, so one the shown release cannot play
    /// takes the playable recording in its own row.
    fn resolve(mut self, available: &Playable) -> Self {
        let mut releases: Vec<(&str, usize, usize)> = Vec::new();
        for t in &mut self.tracks {
            t.available = available.contains_key(&t.mbid);
            t.track_id = available.get(&t.mbid).cloned().flatten();
            let (playable, missing) = (usize::from(t.available), usize::from(!t.available));
            match releases.iter_mut().find(|(r, ..)| *r == t.release_mbid) {
                Some(r) => {
                    r.1 += playable;
                    r.2 += missing;
                }
                None => releases.push((&t.release_mbid, playable, missing)),
            }
        }
        self.album.release_mbid = releases
            .iter()
            .min_by_key(|(_, playable, missing)| {
                (Reverse(*playable), (*playable > 0).then_some(*missing))
            })
            .map(|(r, ..)| (*r).to_owned());
        let (mut page, others): (Vec<_>, Vec<_>) = self
            .tracks
            .into_iter()
            .partition(|t| Some(&t.release_mbid) == self.album.release_mbid.as_ref());
        let name = |t: &AlbumTrack| t.title.trim().to_lowercase();
        let mut seen: HashSet<String> = page.iter().map(|t| t.mbid.clone()).collect();
        for t in others.into_iter().filter(|t| t.available) {
            let title = name(&t);
            if !seen.insert(t.mbid.clone())
                || page.iter().any(|row| row.available && name(row) == title)
            {
                continue;
            }
            match page.iter_mut().find(|row| name(row) == title) {
                Some(row) => {
                    *row = AlbumTrack {
                        title: std::mem::take(&mut row.title),
                        medium_no: row.medium_no,
                        track_no: row.track_no,
                        ..t
                    }
                }
                None => page.push(AlbumTrack {
                    other_edition: true,
                    ..t
                }),
            }
        }
        self.tracks = page;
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

/// A row with its play count, when enough members played it.
#[derive(Serialize)]
struct Played<T> {
    #[serde(flatten)]
    row: T,
    #[serde(skip_serializing_if = "Option::is_none")]
    plays: Option<i64>,
}

#[derive(Serialize)]
struct Listened {
    #[serde(flatten)]
    hit: ArtistHit,
    #[serde(skip_serializing_if = "Option::is_none")]
    monthly_listeners: Option<i64>,
}

fn plays_of(plays: &Plays, track_id: &Option<String>) -> Option<i64> {
    track_id
        .as_ref()
        .and_then(|id| plays.tracks.get(id))
        .copied()
}

impl Page {
    /// The playable track ids a page may show a count for, and the artist's
    /// own, whose listeners make `monthly_listeners`.
    pub fn play_targets(&self, available: &Playable) -> (Vec<String>, Vec<String>) {
        let ids = |mbids: Vec<&str>| -> Vec<String> {
            mbids
                .into_iter()
                .filter_map(|mbid| available.get(mbid).cloned().flatten())
                .collect()
        };
        match self {
            Self::Artist(page) => (
                page.top_tracks(available)
                    .into_iter()
                    .filter_map(|t| t.track_id)
                    .collect(),
                ids(page.pool.iter().map(String::as_str).collect()),
            ),
            Self::Album(_) => (ids(self.recordings()), Vec::new()),
        }
    }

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

    /// The shown tracks whose titles are not read yet, each as "recording
    /// release": only the page's few top tracks, so the mirror's recording and
    /// release tables are read for ten rows, not for every candidate.
    pub fn untitled(&self, available: &Playable) -> Vec<String> {
        match self {
            Self::Artist(page) => page
                .top_tracks(available)
                .into_iter()
                .filter(|t| t.title.is_empty())
                .filter_map(|t| Some(t.mbid + " " + &t.release_mbid?))
                .collect(),
            Self::Album(_) => Vec::new(),
        }
    }

    /// `playable_only` drops an album's tracks the caller cannot play.
    pub fn render(
        self,
        available: &Playable,
        titles: &Titles,
        playable_only: bool,
        plays: &Plays,
    ) -> serde_json::Value {
        match self {
            Self::Artist(page) => {
                let mut tracks = page.top_tracks(available);
                // These are the artist's own tracks: the page does not read credits.
                let credit = Credit::single(Some(&page.artist.mbid), Some(&page.artist.name));
                for track in &mut tracks {
                    track.set_credit(credit.clone());
                    if let Some((title, duration_ms, release)) = titles.get(&track.mbid) {
                        track.title.clone_from(title);
                        track.duration_ms = *duration_ms;
                        track.release = Some(release.clone());
                    }
                }
                tracks.retain(|t| !t.title.is_empty());
                let tracks: Vec<_> = tracks
                    .into_iter()
                    .map(|t| Played {
                        plays: plays_of(plays, &t.track_id),
                        row: t,
                    })
                    .collect();
                let artist = Listened {
                    hit: page.artist,
                    monthly_listeners: plays.monthly_listeners,
                };
                serde_json::json!({
                    "top_tracks": tracks,
                    "artist": artist,
                    "albums": page.albums,
                })
            }
            Self::Album(page) => {
                let mut page = page.resolve(available);
                page.tracks.retain(|t| t.available || !playable_only);
                let tracks: Vec<_> = page
                    .tracks
                    .into_iter()
                    .map(|t| Played {
                        plays: plays_of(plays, &t.track_id),
                        row: t,
                    })
                    .collect();
                serde_json::json!({"album": page.album, "tracks": tracks})
            }
        }
    }
}

pub(crate) fn param<'a>(mbid: &'a &str) -> (&'a (dyn ToSql + Sync), Type) {
    (mbid, Type::TEXT)
}

/// Titles for the few tracks a page shows, given as "recording release".
pub(crate) async fn titles(db: &impl PgQuery, wanted: &[String]) -> Result<Titles, Error> {
    let rows = db
        .query_typed(TITLES_SQL, &[(&wanted, Type::TEXT_ARRAY)])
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

/// The artists a set of recordings is most often released by.
#[cfg(not(feature = "browser-playback-worker"))]
pub(crate) async fn playlist_artists(
    db: &impl PgQuery,
    recordings: &[String],
) -> Result<Vec<String>, Error> {
    let rows = db
        .query_typed(PLAYLIST_ARTISTS_SQL, &[(&recordings, Type::TEXT_ARRAY)])
        .await?;
    rows.iter().map(|row| row.try_get("mbid")).collect()
}

/// Read a page on one mirror transaction; `None` when the id is unknown.
pub(crate) async fn read(
    db: &impl PgQuery,
    kind: Kind,
    mbid: &str,
    only: Option<&[String]>,
) -> Result<Option<Page>, Error> {
    Ok(match kind {
        Kind::Artist => artist_page(db, &mbid, only).await?.map(Page::Artist),
        Kind::ReleaseGroup => album_page(db, &mbid).await?.map(Page::Album),
    })
}

async fn artist_page(
    db: &impl PgQuery,
    mbid: &&str,
    only: Option<&[String]>,
) -> Result<Option<ArtistPage>, Error> {
    let found = db.query_typed(ARTIST_SQL, &[param(mbid)]).await?;
    let Some(row) = found.first() else {
        return Ok(None);
    };
    let artist = artist(row)?;
    let albums = db
        .query_typed(ARTIST_ALBUMS_SQL, &[param(mbid), (&only, Type::TEXT_ARRAY)])
        .await?;
    let tracks = match only {
        Some(_) => {
            db.query_typed(
                ARTIST_PLAYABLE_TRACKS_SQL,
                &[param(mbid), (&only, Type::TEXT_ARRAY)],
            )
            .await?
        }
        None => db.query_typed(ARTIST_TRACKS_SQL, &[param(mbid)]).await?,
    };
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
            artists: Vec::new(),
            artist_credit: None,
            release: None,
            year: row.try_get("year")?,
            duration_ms: None,
            release_mbid: Some(release_mbid),
            available: false,
            track_id: None,
        });
    }
    // A playable-only page lists other recordings than the plain one; listeners count over the plain set either way.
    let pool = match only {
        None => candidates.iter().map(|t| t.mbid.clone()).collect(),
        Some(_) => {
            let rows = db.query_typed(ARTIST_TRACKS_SQL, &[param(mbid)]).await?;
            let mut pool: Vec<String> = rows
                .iter()
                .map(|r| r.try_get("mbid"))
                .collect::<Result<_, _>>()?;
            pool.sort_unstable();
            pool.dedup();
            pool
        }
    };
    let albums = albums.iter().map(album).collect::<Result<_, _>>()?;
    Ok(Some(ArtistPage {
        artist,
        albums,
        candidates,
        pool,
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
                other_edition: false,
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
