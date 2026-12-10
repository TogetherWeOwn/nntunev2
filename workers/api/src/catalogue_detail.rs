//! `GET /v1/artists/{mbid}` and `GET /v1/release-groups/{mbid}`: artist and
//! album pages over the whole MusicBrainz mirror.
//!
//! Every lookup is a primary-key or `mb_release` index read (`artist_mbid`,
//! `release_group_mbid`); `mb_release_group` has no artist index, so an
//! artist's albums are found through their releases. Each edition of an album
//! (the rule below) is its own card on the artist page, opened by one of its
//! releases and showing that release's cover. MusicBrainz has no
//! popularity data: top tracks are the ones the caller can already play,
//! then the recordings of the artist's earliest Album-type releases. The
//! candidates are the first few editions of each album group: every edition of
//! a prolific artist would crowd a published album out, but editions share only
//! some recordings, so one is not enough. Candidates carry no titles; only the
//! ten shown are read from `mb_recording` and `mb_release`, because joining all
//! of them there is most of a first visit's time.
//!
//! An album page shows one edition of its release group. Releases with the
//! same tracklist in the same year are pressings of one edition (country
//! reprints, CD and digital). Anything else is its own edition, listed under
//! "versions" and opened by its release id: another tracklist, or the same one
//! reissued in a later year, which may be remastered. A release without a year
//! cannot be shown to match, so it stands alone.
//! MusicBrainz gives a remaster the original's recording MBIDs, so an edition
//! never plays a copy published under another edition of the same album.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use serde::{Deserialize, Serialize};
use tokio_postgres::{
    types::{ToSql, Type},
    Error,
};

use crate::{
    catalogue::{display_title, display_title_join, release_art_path, Audio, Playable},
    catalogue_credit::{Credit, Credited, Credits},
    catalogue_search::{album, artist, playable_first, AlbumHit, ArtistHit, TrackHit},
    play_counts::Plays,
    postgres::PgQuery,
};

const TOP_TRACKS: usize = 10;

pub(crate) const ARTIST_SQL: &str =
    "SELECT mbid::text AS mbid, name, type, country::text AS country \
     FROM mb_artist WHERE mbid = $1::text::uuid";
// A card per edition, by the album page's rule (see `GROUP_EDITIONS_SQL`), for
// the newest 200 groups (with ties) and at most 500 cards, the web's `ROW_LIMIT`.
// Only those groups are joined to `mb_release_group`; a prolific artist has up
// to thousands. A card is the edition's first release, so `reissue` marks one
// dated after its group's earliest edition. `$2` is the recordings the caller
// can play, or NULL for every edition: only groups and editions holding one stay.
const ARTIST_ALBUMS_SQL: &str =
    "WITH grp AS (SELECT g.mbid, g.name, g.\"type\", g.artist_mbid, h.year \
       FROM (SELECT gid, year FROM (SELECT r.release_group_mbid AS gid, min(r.year) AS year, \
           rank() OVER (ORDER BY min(r.year) DESC NULLS LAST) AS rk FROM mb_release r \
         WHERE r.artist_mbid = $1::text::uuid AND r.release_group_mbid IS NOT NULL \
           AND ($2::text[] IS NULL OR r.release_group_mbid IN (SELECT r2.release_group_mbid \
             FROM mb_track t JOIN mb_release r2 ON r2.mbid = t.release_mbid \
             WHERE t.recording_mbid = ANY($2::text[]::uuid[]))) \
         GROUP BY r.release_group_mbid) x WHERE rk <= 200) h \
       JOIN mb_release_group g ON g.mbid = h.gid WHERE g.\"type\" IS NOT NULL \
       ORDER BY h.year DESC NULLS LAST, g.name ASC, g.mbid ASC LIMIT 200), \
     rel AS (SELECT r.release_group_mbid AS gid, r.mbid, r.title, r.year, \
         array_agg(t.recording_mbid ORDER BY t.medium_no, t.track_no) AS rec \
       FROM mb_release r JOIN mb_track t ON t.release_mbid = r.mbid \
       WHERE r.release_group_mbid IN (SELECT mbid FROM grp) \
       GROUP BY r.release_group_mbid, r.mbid, r.title, r.year), \
     ed AS (SELECT gid, rec, min(mbid::text) AS release_mbid, min(year) AS year, \
         (array_agg(title ORDER BY length(title) DESC, mbid ASC))[1] AS title, \
         min(min(year)) OVER (PARTITION BY gid) AS first_year, \
         row_number() OVER (PARTITION BY gid ORDER BY min(year) ASC NULLS LAST, min(mbid::text)) = 1 AS original \
       FROM rel GROUP BY gid, rec, COALESCE(year::text, mbid::text)) \
     SELECT grp.mbid::text AS mbid, ed.title, grp.\"type\" AS type, ed.year, \
       grp.artist_mbid::text AS artist_mbid, a.name AS artist, ed.release_mbid, \
       cardinality(ed.rec) AS track_count, COALESCE(ed.year > ed.first_year, false) AS reissue, ed.original \
     FROM ed JOIN grp ON grp.mbid = ed.gid LEFT JOIN mb_artist a ON a.mbid = grp.artist_mbid \
     WHERE $2::text[] IS NULL OR ed.rec && $2::text[]::uuid[] \
     ORDER BY grp.year DESC NULLS LAST, grp.name ASC, grp.mbid ASC, \
       ed.year ASC NULLS LAST, ed.release_mbid ASC LIMIT 500";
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
// The recordings on the artist's own releases, so a playable-only page asks the private
// catalogue about these and not the other way round. The limit counts track rows, not
// recordings: the join streams, so a "Various Artists"-sized release list stops early
// instead of sorting every row, and a normal artist (Taylor Swift: 27k rows) fits whole.
const ARTIST_RECORDINGS_SQL: &str = "SELECT t.recording_mbid::text AS mbid \
     FROM mb_release r JOIN mb_track t ON t.release_mbid = r.mbid \
     WHERE r.artist_mbid = $1::text::uuid LIMIT 50000";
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
// Every release of the group, grouped into editions, then the tracks of each
// edition's first release: up to 200 whole editions and 6000 tracks, the
// edition of `$2` (the id the page was opened by) first. Its longest title
// names an edition: "Clayman (20th Anniversary Edition)" over a plain
// "Clayman". The first row also lists every release of the group, so a copy on
// an edition past the cut still counts as the album's.
// Warm this is 1-9 ms on the mirror; a 216-release group reads 380 ms cold.
const GROUP_EDITIONS_SQL: &str = concat!(
    "WITH rel AS (SELECT r.mbid, r.title, r.year, i.country, \
         array_agg(t.recording_mbid ORDER BY t.medium_no, t.track_no) AS recordings \
       FROM mb_release r JOIN mb_track t ON t.release_mbid = r.mbid \
       LEFT JOIN mb_release_info i ON i.release_mbid = r.mbid \
       WHERE r.release_group_mbid = $1::text::uuid GROUP BY r.mbid, r.title, r.year, i.country), \
     ed AS (SELECT array_agg(mbid::text ORDER BY mbid ASC) AS releases, min(year) AS year, \
         (array_agg(title ORDER BY length(title) DESC, mbid ASC))[1] AS title, \
         array_remove(array_agg(DISTINCT country::text), NULL) AS countries, \
         cardinality(recordings) AS n, row_number() OVER (ORDER BY bool_or(mbid = $2::text::uuid) DESC, \
           min(year) ASC NULLS LAST, cardinality(recordings), min(mbid::text)) AS k \
       FROM rel GROUP BY recordings, COALESCE(year::text, mbid::text)), \
     kept AS (SELECT * FROM (SELECT ed.*, sum(n) OVER (ORDER BY k) AS upto FROM ed) e \
       WHERE k = 1 OR (k <= 200 AND upto <= 6000)) \
     SELECT kept.releases, kept.year, kept.title AS edition, kept.countries, \
       CASE WHEN row_number() OVER () = 1 THEN (SELECT array_agg(mbid::text) FROM rel) END AS album, \
       t.recording_mbid::text AS mbid, ",
    display_title!(),
    " AS title, rec.duration_ms, t.medium_no, t.track_no \
     FROM kept JOIN mb_track t ON t.release_mbid = kept.releases[1]::uuid \
     JOIN mb_recording rec ON rec.mbid = t.recording_mbid",
    display_title_join!(),
    " ORDER BY kept.year ASC NULLS LAST, kept.releases[1], t.medium_no, t.track_no"
);
// The same editions as `GROUP_EDITIONS_SQL`, for many groups at once and with the
// recordings of each edition in place of its tracks' titles: only the album
// page's choice of cover reads it, so the grouping, the cap and the order must
// stay identical to that statement.
const GROUPS_EDITIONS_SQL: &str = "WITH rel AS (SELECT r.release_group_mbid AS gid, r.mbid, r.year, \
         array_agg(t.recording_mbid ORDER BY t.medium_no, t.track_no) AS recordings \
       FROM mb_release r JOIN mb_track t ON t.release_mbid = r.mbid \
       WHERE r.release_group_mbid = ANY($1::text[]::uuid[]) GROUP BY r.release_group_mbid, r.mbid, r.year), \
     ed AS (SELECT gid, array_agg(mbid::text ORDER BY mbid ASC) AS releases, min(year) AS year, \
         recordings, cardinality(recordings) AS n, row_number() OVER (PARTITION BY gid \
           ORDER BY min(year) ASC NULLS LAST, cardinality(recordings), min(mbid::text)) AS k \
       FROM rel GROUP BY gid, recordings, COALESCE(year::text, mbid::text)), \
     kept AS (SELECT * FROM (SELECT ed.*, sum(n) OVER (PARTITION BY gid ORDER BY k) AS upto FROM ed) e \
       WHERE k = 1 OR (k <= 200 AND upto <= 6000)) \
     SELECT kept.gid::text AS gid, kept.releases, kept.year, kept.recordings::text[] AS recordings, \
       CASE WHEN kept.k = 1 THEN (SELECT array_agg(mbid::text) FROM rel WHERE rel.gid = kept.gid) END AS album \
     FROM kept ORDER BY kept.gid, kept.year ASC NULLS LAST, kept.releases[1]";

/// One discography card: an edition of `hit`'s release group, opened by
/// `release_mbid`, with its own title, year and cover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistAlbum {
    #[serde(flatten)]
    pub hit: AlbumHit,
    pub release_mbid: String,
    pub track_count: i32,
    /// Dated after the group's earliest edition.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reissue: bool,
    /// The group's first edition, whatever the playable filter drops.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub original: bool,
}

/// An artist with their albums and the tracks `top_tracks` ranks. Cached as
/// [`StoredArtist`]: a candidate is only its recording, release and year.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredArtist", into = "StoredArtist")]
pub struct ArtistPage {
    pub artist: ArtistHit,
    pub albums: Vec<ArtistAlbum>,
    pub candidates: Vec<TrackHit>,
    /// The recordings monthly listeners count over: the same set whatever `playable` says.
    pub pool: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredArtist {
    artist: ArtistHit,
    albums: Vec<ArtistAlbum>,
    /// Recording, release, year.
    tracks: Vec<(String, String, Option<i16>)>,
    /// `None` when the pool is the candidates' recordings, as on a plain page.
    pool: Option<Vec<String>>,
}

impl From<ArtistPage> for StoredArtist {
    fn from(page: ArtistPage) -> Self {
        let same = page.pool.iter().eq(page.candidates.iter().map(|t| &t.mbid));
        Self {
            artist: page.artist,
            albums: page.albums,
            tracks: (page.candidates.into_iter())
                .filter_map(|t| Some((t.mbid, t.release_mbid?, t.year)))
                .collect(),
            pool: (!same).then_some(page.pool),
        }
    }
}

impl From<StoredArtist> for ArtistPage {
    fn from(stored: StoredArtist) -> Self {
        let candidates: Vec<TrackHit> = (stored.tracks.into_iter())
            .map(|(mbid, release_mbid, year)| candidate(&stored.artist, mbid, release_mbid, year))
            .collect();
        let pool = stored
            .pool
            .unwrap_or_else(|| candidates.iter().map(|t| t.mbid.clone()).collect());
        Self {
            artist: stored.artist,
            albums: stored.albums,
            candidates,
            pool,
        }
    }
}

fn candidate(
    artist: &ArtistHit,
    mbid: String,
    release_mbid: String,
    year: Option<i16>,
) -> TrackHit {
    TrackHit {
        art_url: release_art_path(&release_mbid),
        mbid,
        title: String::new(),
        artist_mbid: Some(artist.mbid.clone()),
        artist: Some(artist.name.clone()),
        artists: Vec::new(),
        artist_credit: None,
        release: None,
        year,
        duration_ms: None,
        release_mbid: Some(release_mbid),
        available: false,
        track_id: None,
        explicit: None,
    }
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumInfo {
    #[serde(flatten)]
    pub hit: AlbumHit,
    pub release_mbid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    /// Not on this edition, but another version of the album plays it: a
    /// request for it is a request for this edition.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub other_version: bool,
}

/// One version of an album: the releases sharing one tracklist and year, by
/// id, and that tracklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edition {
    pub releases: Vec<String>,
    pub title: String,
    pub year: Option<i16>,
    pub countries: Vec<String>,
    pub tracks: Vec<AlbumTrack>,
}

/// An entry of the page's "versions" list; `release_mbid` opens it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Version {
    pub release_mbid: String,
    pub title: String,
    pub year: Option<i16>,
    pub countries: Vec<String>,
    pub track_count: usize,
    pub playable_count: usize,
}

/// An album with every edition of its release group, earliest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumPage {
    pub album: AlbumInfo,
    /// The release the page was opened by, when it was one.
    pub requested: Option<String>,
    pub editions: Vec<Edition>,
    /// Every release of the group, also those of editions past the cut.
    pub group: Vec<String>,
}

impl Edition {
    /// The copy this edition plays for `recording`: its own, else one from
    /// outside the album (a single, a compilation). A copy published under
    /// another edition of the album is different audio and never counts.
    pub fn audio<'a>(
        &self,
        available: &'a Playable,
        album: &HashSet<String>,
        recording: &str,
    ) -> Option<&'a Audio> {
        let copies = available.copies(recording);
        let own = |a: &&Audio| {
            a.release
                .as_ref()
                .is_some_and(|r| self.releases.contains(r))
        };
        let outside = |a: &&Audio| a.release.as_ref().is_none_or(|r| !album.contains(r));
        copies
            .iter()
            .find(own)
            .or_else(|| copies.iter().find(outside))
    }
}

impl AlbumPage {
    /// The recordings the shown edition plays.
    pub fn playable_tracks(self, available: &Playable) -> HashSet<String> {
        let (_, tracks, _) = self.resolve(available);
        tracks
            .into_iter()
            .filter(|t| t.available)
            .map(|t| t.mbid)
            .collect()
    }

    fn releases(&self) -> HashSet<String> {
        let editions = self.editions.iter().flat_map(|e| e.releases.iter());
        editions.chain(&self.group).cloned().collect()
    }

    /// Every recording of every edition, which is what the page asks about.
    fn track_mbids(&self) -> impl Iterator<Item = &str> {
        (self.editions.iter()).flat_map(|e| e.tracks.iter().map(|t| t.mbid.as_str()))
    }

    /// The distinct recordings of every edition, sorted.
    pub(crate) fn recordings(&self) -> Vec<&str> {
        let mut mbids: Vec<&str> = self.track_mbids().collect();
        mbids.sort_unstable();
        mbids.dedup();
        mbids
    }

    /// The release whose cover the page shows, opened without a release: a
    /// list card that shows it agrees with the page it opens. `None` for an
    /// album with no edition, which keeps the group's cover.
    pub fn shown_release(self, available: &Playable) -> Option<String> {
        self.resolve(available).0.release_mbid
    }

    /// The opened release's edition, else the one with the most playable
    /// tracks, then the fewest unplayable, then the earliest. With nothing
    /// playable only the date counts, or the shortest sampler would stand for
    /// the album.
    fn resolve(mut self, available: &Playable) -> (AlbumInfo, Vec<AlbumTrack>, Vec<Version>) {
        let album = self.releases();
        let mut editions = std::mem::take(&mut self.editions);
        for edition in &mut editions {
            let marked: Vec<_> = (edition.tracks.iter())
                .map(|t| {
                    let audio = edition.audio(available, &album, &t.mbid);
                    let elsewhere = audio.is_none() && available.contains(&t.mbid);
                    (
                        audio.is_some(),
                        audio.and_then(|a| a.track_id.clone()),
                        elsewhere,
                    )
                })
                .collect();
            for (t, (on, track_id, elsewhere)) in edition.tracks.iter_mut().zip(marked) {
                (t.available, t.track_id, t.other_version) = (on, track_id, elsewhere);
            }
        }
        let count = |e: &Edition| e.tracks.iter().filter(|t| t.available).count();
        let opened = self
            .requested
            .as_ref()
            .and_then(|r| editions.iter().position(|e| e.releases.contains(r)));
        let shown = opened.or_else(|| {
            (0..editions.len()).min_by_key(|&i| {
                let playable = count(&editions[i]);
                let missing = editions[i].tracks.len() - playable;
                (Reverse(playable), (playable > 0).then_some(missing), i)
            })
        });
        // An opened pressing keeps its own id, so the link it came from holds.
        let link = |i: usize, e: &Edition| match (opened == Some(i), &self.requested) {
            (true, Some(r)) => r.clone(),
            _ => e.releases.first().cloned().unwrap_or_default(),
        };
        let versions = (editions.iter().enumerate())
            .map(|(i, e)| Version {
                release_mbid: link(i, e),
                title: e.title.clone(),
                year: e.year,
                countries: e.countries.clone(),
                track_count: e.tracks.len(),
                playable_count: count(e),
            })
            .collect();
        let Some(i) = shown else {
            return (self.album, Vec::new(), versions);
        };
        let link = link(i, &editions[i]);
        let mut edition = editions.swap_remove(i);
        edition
            .tracks
            .iter_mut()
            .for_each(|t| t.release_mbid.clone_from(&link));
        let mut info = self.album;
        // The cover is the shown edition's, not the one Cover Art Archive
        // picks for the whole album.
        if let Some(path) = release_art_path(&link) {
            info.hit.art_url = path;
        }
        info.release_mbid = Some(link);
        (info.hit.title, info.hit.year) = (edition.title, edition.year.or(info.hit.year));
        (info, edition.tracks, versions)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Artist,
    ReleaseGroup,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Every credited artist of an album row, when the mirror holds them.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    credit: Option<Credit>,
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
            let copies = mbids.into_iter().flat_map(|mbid| available.copies(mbid));
            copies.filter_map(|a| a.track_id.clone()).collect()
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

    /// The recordings whose full artist credit the response shows.
    pub fn credit_targets(&self, available: &Playable) -> Vec<String> {
        match self {
            Self::Artist(page) => page
                .top_tracks(available)
                .into_iter()
                .map(|t| t.mbid)
                .collect(),
            Self::Album(_) => self.recordings().into_iter().map(String::from).collect(),
        }
    }

    /// The distinct recordings whose `available` flag the response needs.
    pub fn recordings(&self) -> Vec<&str> {
        let mut mbids: Vec<&str> = match self {
            Self::Artist(page) => page.candidates.iter().map(|t| t.mbid.as_str()).collect(),
            Self::Album(page) => page.track_mbids().collect(),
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
        credits: &Credits,
    ) -> serde_json::Value {
        match self {
            Self::Artist(page) => {
                let mut tracks = page.top_tracks(available);
                // The artist's own tracks; a recording with credit rows is overwritten below.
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
                credits.apply(&mut tracks);
                let tracks: Vec<_> = tracks
                    .into_iter()
                    .map(|t| Played {
                        plays: plays_of(plays, &t.track_id),
                        credit: None,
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
                let (album, mut tracks, versions) = page.resolve(available);
                tracks.retain(|t| t.available || !playable_only);
                let tracks: Vec<_> = tracks
                    .into_iter()
                    .map(|t| Played {
                        plays: plays_of(plays, &t.track_id),
                        credit: credits.get(&t.mbid).cloned(),
                        row: t,
                    })
                    .collect();
                serde_json::json!({"album": album, "tracks": tracks, "versions": versions})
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
    let mut mbids: Vec<String> = rows
        .iter()
        .map(|row| row.try_get("mbid"))
        .collect::<Result<_, _>>()?;
    mbids.sort_unstable();
    mbids.dedup();
    Ok(mbids)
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

pub(crate) async fn artist_recordings(db: &impl PgQuery, mbid: &str) -> Result<Vec<String>, Error> {
    let rows = db
        .query_typed(ARTIST_RECORDINGS_SQL, &[param(&mbid)])
        .await?;
    rows.iter().map(|row| row.try_get("mbid")).collect()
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
        candidates.push(candidate(
            &artist,
            recording,
            release_mbid,
            row.try_get("year")?,
        ));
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
    let albums = albums
        .iter()
        .map(|row| {
            let mut hit = album(row)?;
            let release_mbid: String = row.try_get("release_mbid")?;
            hit.art_url = release_art_path(&release_mbid).unwrap_or(hit.art_url);
            Ok(ArtistAlbum {
                hit,
                track_count: row.try_get("track_count")?,
                reissue: row.try_get("reissue")?,
                original: row.try_get("original")?,
                release_mbid,
            })
        })
        .collect::<Result<_, Error>>()?;
    Ok(Some(ArtistPage {
        artist,
        albums,
        candidates,
        pool,
    }))
}

/// The editions of each of `groups` as the album page builds them, without
/// titles or countries: enough to say which edition the page shows. A group the
/// mirror lacks, or one with no release holding tracks, is absent.
pub(crate) async fn group_editions(
    db: &impl PgQuery,
    groups: &[&str],
) -> Result<Vec<AlbumPage>, Error> {
    let rows = db
        .query_typed(GROUPS_EDITIONS_SQL, &[(&groups, Type::TEXT_ARRAY)])
        .await?;
    let mut pages: Vec<AlbumPage> = Vec::new();
    for row in &rows {
        let gid: String = row.try_get("gid")?;
        if pages.last().is_none_or(|p| p.album.hit.mbid != gid) {
            pages.push(AlbumPage {
                album: AlbumInfo {
                    hit: AlbumHit {
                        mbid: gid,
                        title: String::new(),
                        r#type: None,
                        year: None,
                        artist_mbid: None,
                        artist: None,
                        art_url: String::new(),
                    },
                    release_mbid: None,
                },
                requested: None,
                editions: Vec::new(),
                group: Vec::new(),
            });
        }
        let Some(page) = pages.last_mut() else {
            continue;
        };
        if let Some(album) = row.try_get::<_, Option<Vec<String>>>("album")? {
            page.group = album;
        }
        let releases: Vec<String> = row.try_get("releases")?;
        let lead = releases.first().cloned().unwrap_or_default();
        let tracks = (row.try_get::<_, Vec<String>>("recordings")?.into_iter())
            .map(|mbid| AlbumTrack {
                mbid,
                title: String::new(),
                medium_no: 0,
                track_no: 0,
                duration_ms: None,
                artist: None,
                artist_mbid: None,
                release_mbid: lead.clone(),
                available: false,
                track_id: None,
                other_version: false,
            })
            .collect();
        page.editions.push(Edition {
            releases,
            title: String::new(),
            year: row.try_get("year")?,
            countries: Vec::new(),
            tracks,
        });
    }
    Ok(pages)
}

/// `mbid` is a release group or one of its releases; the page names the group
/// and shows the edition of the release it was opened by.
async fn album_page(db: &impl PgQuery, mbid: &&str) -> Result<Option<AlbumPage>, Error> {
    let found = db.query_typed(GROUP_SQL, &[param(mbid)]).await?;
    let Some(group) = found.first() else {
        return Ok(None);
    };
    let hit = album(group)?;
    let artist_mbid: Option<String> = group.try_get("artist_mbid")?;
    let artist: Option<String> = group.try_get("artist")?;
    let rows = db
        .query_typed(
            GROUP_EDITIONS_SQL,
            &[param(&hit.mbid.as_str()), param(mbid)],
        )
        .await?;
    let (mut editions, mut group): (Vec<Edition>, Vec<String>) = (Vec::new(), Vec::new());
    for row in &rows {
        group.extend(
            row.try_get::<_, Option<Vec<String>>>("album")?
                .unwrap_or_default(),
        );
        let releases: Vec<String> = row.try_get("releases")?;
        let lead = releases.first().cloned().unwrap_or_default();
        if editions
            .last()
            .is_none_or(|e| e.releases.first() != Some(&lead))
        {
            editions.push(Edition {
                releases,
                title: row.try_get("edition")?,
                year: row.try_get("year")?,
                countries: row.try_get("countries")?,
                tracks: Vec::new(),
            });
        }
        let Some(edition) = editions.last_mut() else {
            continue;
        };
        edition.tracks.push(AlbumTrack {
            mbid: row.try_get("mbid")?,
            title: row.try_get("title")?,
            medium_no: row.try_get("medium_no")?,
            track_no: row.try_get("track_no")?,
            duration_ms: row.try_get("duration_ms")?,
            artist: artist.clone(),
            artist_mbid: artist_mbid.clone(),
            release_mbid: lead,
            available: false,
            track_id: None,
            other_version: false,
        });
    }
    let requested = (!mbid.eq_ignore_ascii_case(&hit.mbid)).then(|| mbid.to_ascii_lowercase());
    Ok(Some(AlbumPage {
        album: AlbumInfo {
            hit,
            release_mbid: None,
        },
        requested,
        editions,
        group,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    // A page the edge cache cannot read back is a silent miss, so every cached
    // shape must survive its own round trip.
    #[test]
    fn cached_pages_read_back_as_written() {
        let artist = ArtistHit {
            mbid: "a".into(),
            name: "Artist".into(),
            r#type: Some("Group".into()),
            country: None,
        };
        let candidates = vec![candidate(&artist, "r1".into(), "e1".into(), Some(1999))];
        let album = |reissue| ArtistAlbum {
            hit: AlbumHit {
                mbid: "g".into(),
                title: "Album (Deluxe)".into(),
                r#type: None,
                year: Some(2008),
                artist_mbid: None,
                artist: None,
                art_url: "/v1/releases/e1/art".into(),
            },
            release_mbid: "e1".into(),
            track_count: 14,
            reissue,
            original: !reissue,
        };
        let page = Page::Artist(ArtistPage {
            albums: vec![album(false), album(true)],
            pool: vec!["r1".into()],
            candidates: candidates.clone(),
            artist: artist.clone(),
        });
        let playable_pool = Page::Artist(ArtistPage {
            albums: Vec::new(),
            pool: vec!["r1".into(), "r2".into()],
            candidates,
            artist,
        });
        let album = Page::Album(AlbumPage {
            album: AlbumInfo {
                hit: AlbumHit {
                    mbid: "g".into(),
                    title: "Album".into(),
                    r#type: None,
                    year: Some(2001),
                    artist_mbid: None,
                    artist: None,
                    art_url: "/art".into(),
                },
                release_mbid: None,
            },
            requested: Some("e1".into()),
            editions: vec![Edition {
                releases: vec!["e1".into()],
                title: "Album".into(),
                year: Some(2001),
                countries: vec!["XW".into()],
                tracks: vec![AlbumTrack {
                    mbid: "r1".into(),
                    title: "Song".into(),
                    medium_no: 1,
                    track_no: 2,
                    duration_ms: None,
                    artist: None,
                    artist_mbid: None,
                    release_mbid: "e1".into(),
                    available: false,
                    track_id: None,
                    other_version: false,
                }],
            }],
            group: vec!["e1".into(), "e2".into()],
        });
        for page in [page, playable_pool, album] {
            let json = serde_json::to_string(&page).unwrap();
            assert_eq!(serde_json::from_str::<Page>(&json).unwrap(), page);
        }
    }

    #[test]
    fn an_album_row_shows_every_credited_artist() {
        let album = Page::Album(AlbumPage {
            album: AlbumInfo {
                hit: AlbumHit {
                    mbid: "g".into(),
                    title: "Album".into(),
                    r#type: None,
                    year: None,
                    artist_mbid: None,
                    artist: None,
                    art_url: "/art".into(),
                },
                release_mbid: None,
            },
            requested: None,
            editions: vec![Edition {
                releases: vec!["e1".into()],
                title: "Album".into(),
                year: None,
                countries: Vec::new(),
                tracks: ["r1", "r2"]
                    .map(|mbid| AlbumTrack {
                        mbid: mbid.into(),
                        title: "Song".into(),
                        medium_no: 1,
                        track_no: 1,
                        duration_ms: None,
                        artist: Some("Release Artist".into()),
                        artist_mbid: None,
                        release_mbid: "e1".into(),
                        available: false,
                        track_id: None,
                        other_version: false,
                    })
                    .into(),
            }],
            group: vec!["e1".into()],
        });
        let credits: Credits = [
            ("r1".to_owned(), "A", " feat. "),
            ("r1".to_owned(), "B", ""),
        ]
        .map(|(recording, name, join_phrase)| {
            let artist = crate::catalogue_credit::CreditedArtist {
                mbid: format!("00000000-0000-4000-8000-{:012}", name.len()),
                name: name.into(),
                join_phrase: join_phrase.into(),
            };
            (recording, artist)
        })
        .into_iter()
        .collect();
        let page = album.render(
            &Default::default(),
            &Default::default(),
            false,
            &Default::default(),
            &credits,
        );
        assert_eq!(page["tracks"][0]["artist_credit"], "A feat. B");
        assert_eq!(page["tracks"][0]["artists"][1]["name"], "B");
        assert!(page["tracks"][1].get("artist_credit").is_none());
        assert_eq!(page["tracks"][1]["artist"], "Release Artist");
    }

    #[test]
    fn the_album_cover_is_the_shown_editions_not_the_groups() {
        const GROUP: &str = "088345b2-2604-344d-bf53-0fc1628629b8";
        const OPENED: &str = "2db7d61a-b687-4956-b67c-105a56011bef";
        const OTHER: &str = "1de625a1-55a5-4f8a-96f9-6d0a2a37ddcd";
        let page = |requested: Option<&str>| {
            Page::Album(AlbumPage {
                album: AlbumInfo {
                    hit: AlbumHit {
                        mbid: GROUP.into(),
                        title: "Album".into(),
                        r#type: None,
                        year: None,
                        artist_mbid: None,
                        artist: None,
                        art_url: format!("/v1/release-groups/{GROUP}/art"),
                    },
                    release_mbid: None,
                },
                requested: requested.map(String::from),
                editions: [OTHER, OPENED]
                    .map(|release| Edition {
                        releases: vec![release.into()],
                        title: "Album".into(),
                        year: None,
                        countries: Vec::new(),
                        tracks: Vec::new(),
                    })
                    .into(),
                group: vec![OTHER.into(), OPENED.into()],
            })
        };
        let cover = |requested| {
            let rendered = page(requested).render(
                &Default::default(),
                &Default::default(),
                false,
                &Default::default(),
                &Default::default(),
            );
            rendered["album"]["art_url"].clone()
        };
        assert_eq!(cover(Some(OPENED)), format!("/v1/releases/{OPENED}/art"));
        assert_eq!(cover(None), format!("/v1/releases/{OTHER}/art"));
    }

    #[test]
    fn a_list_cover_is_the_one_the_page_renders_for_the_same_playable_set() {
        const GROUP: &str = "088345b2-2604-344d-bf53-0fc1628629b8";
        const FIRST: &str = "2db7d61a-b687-4956-b67c-105a56011bef";
        const DELUXE: &str = "1de625a1-55a5-4f8a-96f9-6d0a2a37ddcd";
        let page = AlbumPage {
            album: AlbumInfo {
                hit: AlbumHit {
                    mbid: GROUP.into(),
                    title: String::new(),
                    r#type: None,
                    year: None,
                    artist_mbid: None,
                    artist: None,
                    art_url: format!("/v1/release-groups/{GROUP}/art"),
                },
                release_mbid: None,
            },
            requested: None,
            editions: [
                (FIRST, &["a", "b", "c"][..]),
                (DELUXE, &["a", "b", "c", "d"][..]),
            ]
            .map(|(release, recordings)| Edition {
                releases: vec![release.into()],
                title: String::new(),
                year: None,
                countries: Vec::new(),
                tracks: recordings
                    .iter()
                    .map(|mbid| AlbumTrack {
                        mbid: (*mbid).into(),
                        title: String::new(),
                        medium_no: 1,
                        track_no: 1,
                        duration_ms: None,
                        artist: None,
                        artist_mbid: None,
                        release_mbid: release.into(),
                        available: false,
                        track_id: None,
                        other_version: false,
                    })
                    .collect(),
            })
            .into(),
            group: vec![FIRST.into(), DELUXE.into()],
        };
        let playable = |on: &[(&str, &str)]| -> Playable {
            on.iter()
                .map(|(recording, release)| {
                    let audio = Audio {
                        release: Some((*release).into()),
                        track_id: None,
                    };
                    ((*recording).into(), audio)
                })
                .collect()
        };
        let cases = [
            (playable(&[]), FIRST),
            (playable(&[("d", DELUXE)]), DELUXE),
            (playable(&[("a", FIRST), ("b", FIRST), ("c", FIRST)]), FIRST),
            (
                playable(&[("a", DELUXE), ("b", DELUXE), ("c", DELUXE), ("d", DELUXE)]),
                DELUXE,
            ),
        ];
        for (available, shown) in cases {
            let listed = page.clone().shown_release(&available);
            let rendered = Page::Album(page.clone()).render(
                &available,
                &Default::default(),
                false,
                &Default::default(),
                &Default::default(),
            );
            assert_eq!(listed.as_deref(), Some(shown));
            assert_eq!(
                rendered["album"]["art_url"],
                format!("/v1/releases/{shown}/art")
            );
        }
        let bare = AlbumPage {
            editions: Vec::new(),
            ..page
        };
        assert_eq!(bare.shown_release(&Playable::default()), None);
    }
}
