//! An edition is one release. MusicBrainz gives pressings, disc layouts, clean
//! and explicit versions and remasters the same recording MBIDs, so a release
//! plays only a copy published under it at that disc and track.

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
    catalogue::{display_title_join, release_art_path, track_title, Audio, Playable},
    catalogue_credit::{Credit, Credited, Credits},
    catalogue_search::{album, artist, playable_first, AlbumHit, ArtistHit, TrackHit},
    play_counts::Plays,
    postgres::PgQuery,
};

const TOP_TRACKS: usize = 10;

pub(crate) const ARTIST_SQL: &str =
    "SELECT mbid::text AS mbid, name, type, country::text AS country \
     FROM mb_artist WHERE mbid = $1::text::uuid";
const ARTIST_ALBUMS_SQL: &str = include_str!("artist_albums.sql");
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
const ARTIST_RECORDINGS_SQL: &str = "SELECT t.recording_mbid::text AS mbid \
     FROM mb_release r JOIN mb_track t ON t.release_mbid = r.mbid \
     WHERE r.artist_mbid = $1::text::uuid LIMIT $2";
const ARTIST_RELEASES_SQL: &str = "SELECT mbid::text AS mbid FROM mb_release \
     WHERE artist_mbid = $1::text::uuid LIMIT $2";
const ARTIST_SHARED_RECORDINGS_SQL: &str = "SELECT DISTINCT t.recording_mbid::text AS mbid \
     FROM mb_release r JOIN mb_track t ON t.release_mbid = r.mbid \
     WHERE r.artist_mbid = $1::text::uuid AND EXISTS ( \
       SELECT FROM mb_track o JOIN mb_release s ON s.mbid = o.release_mbid \
       WHERE o.recording_mbid = t.recording_mbid AND s.artist_mbid IS DISTINCT FROM r.artist_mbid) \
     LIMIT $2";

// More than $4 rows are too many to sort for one page, and then this finds none.
const ARTIST_SONG_PAGE_SQL: &str = "WITH songs AS MATERIALIZED (SELECT t.recording_mbid \
       FROM mb_release r JOIN mb_track t ON t.release_mbid = r.mbid \
       WHERE r.artist_mbid = $1::text::uuid LIMIT $4 + 1) \
     SELECT recording_mbid::text AS mbid FROM songs WHERE (SELECT count(*) FROM songs) <= $4 \
     GROUP BY recording_mbid ORDER BY recording_mbid LIMIT $2 OFFSET $3";

// Blocks go by release, so each reads only its own share of the rows and sorts none.
const ARTIST_SONG_BLOCK_SQL: &str = "SELECT t.recording_mbid::text AS mbid \
     FROM mb_release r JOIN mb_track t ON t.release_mbid = r.mbid \
     WHERE r.artist_mbid = $1::text::uuid AND uuid_hash(r.mbid) & ($4::int8 - 1) = $3::int8 LIMIT $2";

/// A list of what an artist has out, for finding what a member holds of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArtistList {
    /// The songs on their releases.
    Songs,
    /// One of the `SONG_PAGES` pages of all their songs, for an artist with more than
    /// `Songs` holds.
    SongPage(usize),
    /// The songs on one of `SONG_BLOCKS` shares of their releases, for an artist with
    /// too many songs for `SongPage`.
    SongBlock(usize),
    Releases,
    /// Their songs that are also on another artist's release. A copy of any other
    /// song can only be on one of their own releases, or on one the mirror doesn't know.
    SharedSongs,
}

impl ArtistList {
    pub(crate) fn slug(self) -> &'static str {
        match self {
            Self::Songs => "artist-recordings",
            Self::SongPage(page) => SONG_PAGE_SLUGS[page],
            Self::SongBlock(block) => SONG_BLOCK_SLUGS[block],
            Self::Releases => "artist-releases",
            Self::SharedSongs => "artist-shared-recordings",
        }
    }

    fn sql(self) -> &'static str {
        match self {
            Self::Songs => ARTIST_RECORDINGS_SQL,
            Self::SongPage(_) => ARTIST_SONG_PAGE_SQL,
            Self::SongBlock(_) => ARTIST_SONG_BLOCK_SQL,
            Self::Releases => ARTIST_RELEASES_SQL,
            Self::SharedSongs => ARTIST_SHARED_RECORDINGS_SQL,
        }
    }
}

/// A list this long is cut short: the artist has more.
pub(crate) const ARTIST_RECORDINGS_MAX: usize = 50_000;
const SONG_PAGE_SLUGS: [&str; SONG_PAGES] = [
    "artist-songs-1",
    "artist-songs-2",
    "artist-songs-3",
    "artist-songs-4",
];
pub(crate) const SONG_PAGES: usize = 4;
const SONG_BLOCK_SLUGS: [&str; SONG_BLOCKS] = [
    "artist-song-block-1",
    "artist-song-block-2",
    "artist-song-block-3",
    "artist-song-block-4",
    "artist-song-block-5",
    "artist-song-block-6",
    "artist-song-block-7",
    "artist-song-block-8",
    "artist-song-block-9",
    "artist-song-block-10",
    "artist-song-block-11",
    "artist-song-block-12",
    "artist-song-block-13",
    "artist-song-block-14",
    "artist-song-block-15",
    "artist-song-block-16",
];
/// A power of two, for the mask that picks a block.
pub(crate) const SONG_BLOCKS: usize = 16;
const ARTIST_PLAYABLE_TRACKS_SQL: &str = "SELECT mbid, release_mbid, year FROM \
       (SELECT DISTINCT ON (t.recording_mbid) t.recording_mbid::text AS mbid, \
         t.release_mbid::text AS release_mbid, r.year \
       FROM mb_track t JOIN mb_release r ON r.mbid = t.release_mbid \
       WHERE r.artist_mbid = $1::text::uuid AND t.recording_mbid = ANY($2::text[]::uuid[]) \
       ORDER BY t.recording_mbid, (r.release_type = 'Album') DESC NULLS LAST, \
         r.year ASC NULLS LAST, r.mbid ASC) p \
     ORDER BY year ASC NULLS LAST, release_mbid ASC, mbid ASC LIMIT 2000";
#[cfg(not(feature = "browser-playback-worker"))]
const PLAYLIST_ARTISTS_SQL: &str = "SELECT r.artist_mbid::text AS mbid FROM mb_track t \
     JOIN mb_release r ON r.mbid = t.release_mbid \
     WHERE t.recording_mbid = ANY($1::text[]::uuid[]) AND r.artist_mbid IS NOT NULL \
       AND r.artist_mbid <> '89ad4ac3-39f7-470e-963a-56509c546377' \
     GROUP BY r.artist_mbid ORDER BY count(DISTINCT t.recording_mbid) DESC, r.artist_mbid LIMIT 5";
// A song is titled as its first position on the release prints it.
const TITLES_SQL: &str = concat!(
    "SELECT split_part(w.k, ' ', 1) AS mbid, ",
    track_title!(),
    " AS title, rec.duration_ms, \
     rel.title AS release_title FROM unnest($1::text[]) AS w(k) \
     JOIN mb_recording rec ON rec.mbid = split_part(w.k, ' ', 1)::uuid \
     LEFT JOIN mb_release rel ON rel.mbid = split_part(w.k, ' ', 2)::uuid \
     LEFT JOIN LATERAL (SELECT * FROM mb_track WHERE release_mbid = rel.mbid \
       AND recording_mbid = rec.mbid ORDER BY medium_no, track_no LIMIT 1) t ON true",
    display_title_join!()
);

/// A song's title, length and the title of its release, if the mirror knows the release.
pub type Titles = HashMap<String, (String, Option<i32>, Option<String>)>;
const GROUP_SQL: &str = "SELECT g.mbid::text AS mbid, g.name AS title, g.\"type\" AS type, \
     (SELECT min(r.year) FROM mb_release r WHERE r.release_group_mbid = g.mbid) AS year, \
     g.artist_mbid::text AS artist_mbid, a.name AS artist \
     FROM mb_release_group g LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid \
     WHERE g.mbid = COALESCE((SELECT release_group_mbid FROM mb_release WHERE mbid = $1::text::uuid), \
       $1::text::uuid)";
const GROUP_EDITIONS_SQL: &str = concat!(
    "WITH rel AS (SELECT r.mbid, r.title, r.year, i.country, count(*) AS n, \
         to_jsonb(r) ->> 'disambiguation' AS disambiguation \
       FROM mb_release r JOIN mb_track t ON t.release_mbid = r.mbid \
       LEFT JOIN mb_release_info i ON i.release_mbid = r.mbid \
       WHERE r.release_group_mbid = $1::text::uuid GROUP BY r.mbid, i.country), \
     ed AS (SELECT rel.*, row_number() OVER (ORDER BY mbid = $2::text::uuid DESC, \
         year ASC NULLS LAST, n, mbid::text) AS k FROM rel), \
     kept AS (SELECT * FROM (SELECT ed.*, sum(n) OVER (ORDER BY k) AS upto FROM ed) e \
       WHERE k = 1 OR (k <= 200 AND upto <= 6000)) \
     SELECT kept.mbid::text AS release, kept.year, kept.title AS edition, kept.disambiguation, \
       array_remove(ARRAY[kept.country::text], NULL) AS countries, t.recording_mbid::text AS mbid, ",
    track_title!(),
    " AS title, rec.duration_ms, t.medium_no, t.track_no \
     FROM kept JOIN mb_track t ON t.release_mbid = kept.mbid \
     JOIN mb_recording rec ON rec.mbid = t.recording_mbid",
    display_title_join!(),
    " ORDER BY kept.year ASC NULLS LAST, kept.mbid::text, t.medium_no, t.track_no"
);
// A group asks for its editions in display order. A release asks for its own edition only.
const GROUPS_EDITIONS_SQL: &str = "WITH rel AS (SELECT r.release_group_mbid AS gid, r.mbid, r.year, \
         array_agg(t.recording_mbid ORDER BY t.medium_no, t.track_no) AS recordings, \
         array_agg(t.medium_no ORDER BY t.medium_no, t.track_no) AS media, \
         array_agg(t.track_no ORDER BY t.medium_no, t.track_no) AS numbers \
       FROM mb_release r JOIN mb_track t ON t.release_mbid = r.mbid \
       WHERE r.release_group_mbid = ANY(ARRAY(SELECT unnest($1::text[]::uuid[]) UNION ALL \
         SELECT release_group_mbid FROM mb_release WHERE mbid = ANY($1::text[]::uuid[]))) \
       GROUP BY r.release_group_mbid, r.mbid, r.year), \
     ed AS (SELECT rel.*, cardinality(recordings) AS n, row_number() OVER (PARTITION BY gid \
           ORDER BY year ASC NULLS LAST, cardinality(recordings), mbid::text) AS k FROM rel), \
     kept AS (SELECT * FROM (SELECT ed.*, sum(n) OVER (PARTITION BY gid ORDER BY k) AS upto FROM ed) e \
       WHERE (gid = ANY($1::text[]::uuid[]) AND (k = 1 OR (k <= 200 AND upto <= 6000))) \
          OR mbid = ANY($1::text[]::uuid[])) \
     SELECT kept.gid::text AS gid, kept.mbid::text AS release, kept.year, \
       kept.recordings::text[] AS recordings, kept.media, kept.numbers \
     FROM kept ORDER BY kept.gid, kept.year ASC NULLS LAST, kept.mbid::text";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistAlbum {
    #[serde(flatten)]
    pub hit: AlbumHit,
    pub release_mbid: String,
    pub track_count: i32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reissue: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub original: bool,
    #[serde(skip)]
    pub issued: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredArtist", into = "StoredArtist")]
pub struct ArtistPage {
    pub artist: ArtistHit,
    pub albums: Vec<ArtistAlbum>,
    pub candidates: Vec<TrackHit>,
    pub pool: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredAlbum {
    #[serde(flatten)]
    album: ArtistAlbum,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    issued: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredArtist {
    artist: ArtistHit,
    albums: Vec<StoredAlbum>,
    tracks: Vec<(String, String, Option<i16>)>,
    pool: Option<Vec<String>>,
}

impl From<ArtistPage> for StoredArtist {
    fn from(page: ArtistPage) -> Self {
        let same = page.pool.iter().eq(page.candidates.iter().map(|t| &t.mbid));
        Self {
            artist: page.artist,
            albums: page
                .albums
                .into_iter()
                .map(|mut album| {
                    let issued = album.issued.take();
                    StoredAlbum { album, issued }
                })
                .collect(),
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
            albums: stored
                .albums
                .into_iter()
                .map(|StoredAlbum { mut album, issued }| {
                    album.issued = issued;
                    album
                })
                .collect(),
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
        position: None,
    }
}

impl ArtistAlbum {
    fn same_card(&self, other: &Self) -> bool {
        self.hit.mbid == other.hit.mbid
            && self.original == other.original
            && (self.original || self.hit.title.to_lowercase() == other.hit.title.to_lowercase())
    }
}

impl ArtistPage {
    /// The shared page can't know what a caller plays, so it can screen out a
    /// playable release or show a pressing that doesn't play.
    pub fn keep_playable(&mut self, playable: Vec<ArtistAlbum>) {
        for card in playable {
            match self.albums.iter_mut().find(|shown| shown.same_card(&card)) {
                Some(shown) => *shown = card,
                None => self.albums.push(card),
            }
        }
        self.albums.sort_by(|a, b| {
            b.hit
                .year
                .cmp(&a.hit.year)
                .then_with(|| b.issued.cmp(&a.issued))
                .then_with(|| a.hit.title.cmp(&b.hit.title))
                .then_with(|| a.release_mbid.cmp(&b.release_mbid))
        });
    }

    fn top_tracks(&self, available: &Playable) -> Vec<TrackHit> {
        let mut tracks = self.candidates.clone();
        for track in &mut tracks {
            track.set_playable(available);
            let playing = available.audio(&track.mbid, track.release_mbid.as_deref());
            if let Some(release) = playing.and_then(|a| a.release.clone()) {
                track.position = playing.and_then(|a| a.position);
                track.art_url = release_art_path(&release);
                track.release_mbid = Some(release);
            }
        }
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
    /// The shown edition's disambiguation belongs to this release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disambiguation: Option<String>,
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub other_version: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edition {
    pub release: String,
    pub title: String,
    pub year: Option<i16>,
    pub countries: Vec<String>,
    /// What MusicBrainz calls this release to tell it from the album's others, such as "clean".
    #[serde(default)]
    pub disambiguation: Option<String>,
    pub tracks: Vec<AlbumTrack>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Version {
    pub release_mbid: String,
    pub title: String,
    pub disambiguation: Option<String>,
    pub year: Option<i16>,
    pub countries: Vec<String>,
    pub track_count: usize,
    pub playable_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumPage {
    pub album: AlbumInfo,
    pub requested: Option<String>,
    pub editions: Vec<Edition>,
}

impl Edition {
    /// The copy this release plays for `track`.
    pub fn audio<'a>(&self, available: &'a Playable, track: &AlbumTrack) -> Option<&'a Audio> {
        let repeated = self.tracks.iter().filter(|t| t.mbid == track.mbid).nth(1);
        let position = (repeated.is_some() && track.medium_no > 0)
            .then_some((track.medium_no, track.track_no));
        available.exact(&track.mbid, &self.release, position)
    }
}

impl AlbumPage {
    /// The positions of `release` that its own page can't play, or `None` without such an edition.
    pub(crate) fn unplayable(
        &self,
        release: &str,
        available: &Playable,
    ) -> Option<Vec<&AlbumTrack>> {
        let edition =
            (self.editions.iter()).find(|e| !e.tracks.is_empty() && e.release == release)?;
        let silent = |t: &&AlbumTrack| edition.audio(available, t).is_none();
        Some(edition.tracks.iter().filter(silent).collect())
    }

    /// Whether some edition here plays one of its songs.
    pub(crate) fn plays(&self, available: &Playable) -> bool {
        (self.editions.iter()).any(|e| (e.tracks.iter()).any(|t| e.audio(available, t).is_some()))
    }

    pub fn playable_tracks(self, available: &Playable) -> HashSet<String> {
        let (_, tracks, _) = self.resolve(available);
        tracks
            .into_iter()
            .filter(|t| t.available)
            .map(|t| t.mbid)
            .collect()
    }

    fn track_mbids(&self) -> impl Iterator<Item = &str> {
        (self.editions.iter()).flat_map(|e| e.tracks.iter().map(|t| t.mbid.as_str()))
    }

    pub(crate) fn recordings(&self) -> Vec<&str> {
        let mut mbids: Vec<&str> = self.track_mbids().collect();
        mbids.sort_unstable();
        mbids.dedup();
        mbids
    }

    pub fn shown_release(self, available: &Playable) -> Option<String> {
        self.resolve(available).0.release_mbid
    }

    /// The release this album shows, and whether the caller can play a track on it.
    pub fn shown_playable(self, available: &Playable) -> (Option<String>, bool) {
        let (info, tracks, _) = self.resolve(available);
        (info.release_mbid, tracks.iter().any(|t| t.available))
    }

    fn resolve(mut self, available: &Playable) -> (AlbumInfo, Vec<AlbumTrack>, Vec<Version>) {
        let mut editions = std::mem::take(&mut self.editions);
        for edition in &mut editions {
            let marked: Vec<_> = (edition.tracks.iter())
                .map(|t| {
                    let audio = edition.audio(available, t);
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
            .and_then(|r| editions.iter().position(|e| &e.release == r));
        let shown = opened.or_else(|| {
            (0..editions.len()).min_by_key(|&i| {
                let playable = count(&editions[i]);
                let missing = editions[i].tracks.len() - playable;
                (Reverse(playable), (playable > 0).then_some(missing), i)
            })
        });
        let versions = (editions.iter())
            .map(|e| Version {
                release_mbid: e.release.clone(),
                title: e.title.clone(),
                disambiguation: e.disambiguation.clone(),
                year: e.year,
                countries: e.countries.clone(),
                track_count: e.tracks.len(),
                playable_count: count(e),
            })
            .collect();
        let Some(i) = shown else {
            return (self.album, Vec::new(), versions);
        };
        let mut edition = editions.swap_remove(i);
        let link = edition.release.clone();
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
        info.disambiguation = edition.disambiguation;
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

#[derive(Serialize)]
struct Played<T> {
    #[serde(flatten)]
    row: T,
    #[serde(skip_serializing_if = "Option::is_none")]
    plays: Option<i64>,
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

    /// Sets `explicit` on every song the page can show, from `flags`.
    pub fn mark_explicit(&mut self, flags: &crate::explicit_flag::Flags) {
        let mark = |mbid: &str| crate::explicit_flag::mark(flags, mbid);
        match self {
            Self::Artist(page) => {
                (page.candidates.iter_mut()).for_each(|t| t.explicit = mark(&t.mbid))
            }
            Self::Album(page) => (page.editions.iter_mut().flat_map(|e| e.tracks.iter_mut()))
                .for_each(|t| t.explicit = mark(&t.mbid)),
        }
    }

    pub fn recordings(&self) -> Vec<&str> {
        let mut mbids: Vec<&str> = match self {
            Self::Artist(page) => {
                let candidates = page.candidates.iter().map(|t| &t.mbid);
                candidates.chain(&page.pool).map(String::as_str).collect()
            }
            Self::Album(page) => page.track_mbids().collect(),
        };
        mbids.sort_unstable();
        mbids.dedup();
        mbids
    }

    /// The releases whose own copies the page's songs should play.
    pub fn releases(&self) -> Vec<&str> {
        match self {
            Self::Artist(page) => (page.candidates.iter())
                .filter_map(|t| t.release_mbid.as_deref())
                .collect::<HashSet<_>>()
                .into_iter()
                .collect(),
            Self::Album(page) => page.editions.iter().map(|e| e.release.as_str()).collect(),
        }
    }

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
                let credit = Credit::single(Some(&page.artist.mbid), Some(&page.artist.name));
                for track in &mut tracks {
                    track.set_credit(credit.clone());
                    if let Some((title, duration_ms, release)) = titles.get(&track.mbid) {
                        track.title.clone_from(title);
                        track.duration_ms = *duration_ms;
                        track.release.clone_from(release);
                        if release.is_none() {
                            // A copy can be on a release the mirror doesn't know, which has no page or cover.
                            (track.release_mbid, track.art_url, track.position) =
                                (None, None, None);
                        }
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
                let (album, mut tracks, mut versions) = page.resolve(available);
                if playable_only {
                    tracks.retain(|t| t.available);
                    versions.retain(|v| {
                        v.playable_count > 0 || album.release_mbid.as_ref() == Some(&v.release_mbid)
                    });
                }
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

pub(crate) async fn titles(db: &impl PgQuery, wanted: &[String]) -> Result<Titles, Error> {
    static RECORDED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let sql = (crate::catalogue::track_titles(db).await).shown(&RECORDED, TITLES_SQL);
    let rows = db.query_typed(sql, &[(&wanted, Type::TEXT_ARRAY)]).await?;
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

pub(crate) async fn read(
    db: &impl PgQuery,
    kind: Kind,
    mbid: &str,
    only: Option<&Playable>,
) -> Result<Option<Page>, Error> {
    Ok(match kind {
        Kind::Artist => artist_page(db, &mbid, only).await?.map(Page::Artist),
        Kind::ReleaseGroup => match album_mbid(db, mbid).await? {
            Some(shown) => album_page(db, &shown.as_str()).await?.map(Page::Album),
            None => None,
        },
    })
}

/// An album link names an edition (a release) or its release group, either possibly merged
/// away since it was saved. An edition resolves only as a release, never to another edition of
/// its group, so the page opens on the edition the link named.
async fn album_mbid(db: &impl PgQuery, mbid: &str) -> Result<Option<String>, Error> {
    use crate::catalogue::{current, Entity};
    match current(db, Entity::Release, mbid).await? {
        Some(release) => Ok(Some(release)),
        None => current(db, Entity::ReleaseGroup, mbid).await,
    }
}

pub(crate) async fn artist_list(
    db: &impl PgQuery,
    list: ArtistList,
    mbid: &str,
) -> Result<Vec<String>, Error> {
    let most = ARTIST_RECORDINGS_MAX as i64;
    let (skip, limit) = match list {
        ArtistList::SongPage(page) => (page as i64 * most, SONG_PAGES as i64 * most),
        ArtistList::SongBlock(block) => (block as i64, SONG_BLOCKS as i64),
        _ => (0, 0),
    };
    let rows = db
        .query_typed(
            list.sql(),
            &[
                param(&mbid),
                (&most, Type::INT8),
                (&skip, Type::INT8),
                (&limit, Type::INT8),
            ],
        )
        .await?;
    rows.iter().map(|row| row.try_get("mbid")).collect()
}

async fn artist_page(
    db: &impl PgQuery,
    mbid: &&str,
    only: Option<&Playable>,
) -> Result<Option<ArtistPage>, Error> {
    let found = db.query_typed(ARTIST_SQL, &[param(mbid)]).await?;
    let Some(row) = found.first() else {
        return Ok(None);
    };
    let artist = artist(row)?;
    let copies: Option<Vec<(&str, &Audio)>> = only.map(|playable| {
        let recordings = playable.recordings();
        let copies =
            recordings.flat_map(|id| playable.copies(id).iter().map(move |a| (id.as_str(), a)));
        copies.collect()
    });
    let scope: Option<Vec<&str>> = (copies.as_ref()).map(|c| c.iter().map(|(id, _)| *id).collect());
    let sources: Option<Vec<Option<&str>>> =
        (copies.as_ref()).map(|c| c.iter().map(|(_, a)| a.release.as_deref()).collect());
    let place = |of: fn((i16, i16)) -> i16| -> Option<Vec<Option<i16>>> {
        (copies.as_ref()).map(|c| c.iter().map(|(_, a)| a.position.map(of)).collect())
    };
    let (media, numbers) = (place(|at| at.0), place(|at| at.1));
    let albums = db
        .query_typed(
            ARTIST_ALBUMS_SQL,
            &[
                param(mbid),
                (&scope, Type::TEXT_ARRAY),
                (&sources, Type::TEXT_ARRAY),
                (&media, Type::INT2_ARRAY),
                (&numbers, Type::INT2_ARRAY),
            ],
        )
        .await?;
    let tracks = match scope {
        Some(_) => {
            db.query_typed(
                ARTIST_PLAYABLE_TRACKS_SQL,
                &[param(mbid), (&scope, Type::TEXT_ARRAY)],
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
    let pool = match scope {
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
                issued: row.try_get("issued")?,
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
                    disambiguation: None,
                },
                requested: None,
                editions: Vec::new(),
            });
        }
        let Some(page) = pages.last_mut() else {
            continue;
        };
        let release: String = row.try_get("release")?;
        let media: Vec<i16> = row.try_get("media")?;
        let numbers: Vec<i16> = row.try_get("numbers")?;
        let recordings: Vec<String> = row.try_get("recordings")?;
        let tracks = (recordings.into_iter().zip(media.into_iter().zip(numbers)))
            .map(|(mbid, (medium_no, track_no))| AlbumTrack {
                mbid,
                title: String::new(),
                medium_no,
                track_no,
                duration_ms: None,
                artist: None,
                artist_mbid: None,
                release_mbid: release.clone(),
                available: false,
                track_id: None,
                other_version: false,
                explicit: None,
            })
            .collect();
        page.editions.push(Edition {
            release,
            title: String::new(),
            year: row.try_get("year")?,
            countries: Vec::new(),
            disambiguation: None,
            tracks,
        });
    }
    Ok(pages)
}

async fn album_page(db: &impl PgQuery, mbid: &&str) -> Result<Option<AlbumPage>, Error> {
    let found = db.query_typed(GROUP_SQL, &[param(mbid)]).await?;
    let Some(group) = found.first() else {
        return Ok(None);
    };
    let hit = album(group)?;
    let artist_mbid: Option<String> = group.try_get("artist_mbid")?;
    let artist: Option<String> = group.try_get("artist")?;
    static RECORDED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let sql = (crate::catalogue::track_titles(db).await).shown(&RECORDED, GROUP_EDITIONS_SQL);
    let rows = db
        .query_typed(sql, &[param(&hit.mbid.as_str()), param(mbid)])
        .await?;
    let mut editions: Vec<Edition> = Vec::new();
    for row in &rows {
        let release: String = row.try_get("release")?;
        if editions.last().is_none_or(|e| e.release != release) {
            editions.push(Edition {
                release: release.clone(),
                title: row.try_get("edition")?,
                year: row.try_get("year")?,
                countries: row.try_get("countries")?,
                disambiguation: row.try_get("disambiguation")?,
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
            release_mbid: release,
            available: false,
            track_id: None,
            other_version: false,
            explicit: None,
        });
    }
    let requested = (!mbid.eq_ignore_ascii_case(&hit.mbid)).then(|| mbid.to_ascii_lowercase());
    Ok(Some(AlbumPage {
        album: AlbumInfo {
            hit,
            release_mbid: None,
            disambiguation: None,
        },
        requested,
        editions,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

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
            issued: Some("2008-05-01".into()),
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
                disambiguation: None,
            },
            requested: Some("e1".into()),
            editions: vec![Edition {
                release: "e1".into(),
                title: "Album".into(),
                year: Some(2001),
                countries: vec!["XW".into()],
                disambiguation: None,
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
                    explicit: None,
                }],
            }],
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
                disambiguation: None,
            },
            requested: None,
            editions: vec![Edition {
                release: "e1".into(),
                title: "Album".into(),
                year: None,
                countries: Vec::new(),
                disambiguation: None,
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
                        explicit: None,
                    })
                    .into(),
            }],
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
                    disambiguation: None,
                },
                requested: requested.map(String::from),
                editions: [OTHER, OPENED]
                    .map(|release| Edition {
                        release: release.into(),
                        title: "Album".into(),
                        year: None,
                        countries: Vec::new(),
                        disambiguation: None,
                        tracks: Vec::new(),
                    })
                    .into(),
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
    fn hiding_missing_music_also_hides_versions_with_nothing_to_play() {
        const FIRST: &str = "2db7d61a-b687-4956-b67c-105a56011bef";
        const DELUXE: &str = "1de625a1-55a5-4f8a-96f9-6d0a2a37ddcd";
        const LIVE: &str = "088345b2-2604-344d-bf53-0fc1628629b8";
        let page = |requested: Option<&str>| {
            Page::Album(AlbumPage {
                album: AlbumInfo {
                    hit: AlbumHit {
                        mbid: "group".into(),
                        title: String::new(),
                        r#type: None,
                        year: None,
                        artist_mbid: None,
                        artist: None,
                        art_url: String::new(),
                    },
                    release_mbid: None,
                    disambiguation: None,
                },
                requested: requested.map(String::from),
                editions: [(FIRST, "a"), (DELUXE, "b"), (LIVE, "c")]
                    .map(|(release, recording)| Edition {
                        release: release.into(),
                        title: String::new(),
                        year: None,
                        countries: Vec::new(),
                        disambiguation: None,
                        tracks: [recording, "z"]
                            .map(|mbid| AlbumTrack {
                                mbid: mbid.into(),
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
                                explicit: None,
                            })
                            .into(),
                    })
                    .into(),
            })
        };
        // Only the first edition has anything to play, and only one of its two songs.
        let available: Playable = [(
            "a".to_owned(),
            Audio {
                release: Some(FIRST.into()),
                track_id: None,
                position: None,
            },
        )]
        .into_iter()
        .collect();
        let listed = |requested, playable_only, copies: &Playable| {
            let rendered = page(requested).render(
                copies,
                &Default::default(),
                playable_only,
                &Default::default(),
                &Default::default(),
            );
            let versions = rendered["versions"].as_array().cloned().unwrap_or_default();
            let ids: Vec<String> = versions
                .iter()
                .map(|v| v["release_mbid"].as_str().unwrap_or_default().to_owned())
                .collect();
            (ids, rendered["album"]["release_mbid"].clone())
        };
        assert_eq!(listed(None, false, &available).0, [FIRST, DELUXE, LIVE]);
        assert_eq!(listed(None, true, &available).0, [FIRST]);
        assert_eq!(
            listed(Some(DELUXE), true, &available),
            (vec![FIRST.to_owned(), DELUXE.to_owned()], DELUXE.into())
        );
        assert_eq!(
            listed(Some(DELUXE), false, &available).0,
            [FIRST, DELUXE, LIVE]
        );
        assert_eq!(
            listed(None, true, &Playable::default()),
            (vec![FIRST.to_owned()], FIRST.into())
        );
        assert_eq!(
            listed(Some(LIVE), true, &Playable::default()),
            (vec![LIVE.to_owned()], LIVE.into())
        );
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
                disambiguation: None,
            },
            requested: None,
            editions: [
                (FIRST, &["a", "b", "c"][..]),
                (DELUXE, &["a", "b", "c", "d"][..]),
            ]
            .map(|(release, recordings)| Edition {
                release: release.into(),
                title: String::new(),
                year: None,
                countries: Vec::new(),
                disambiguation: None,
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
                        explicit: None,
                    })
                    .collect(),
            })
            .into(),
        };
        let playable = |on: &[(&str, &str)]| -> Playable {
            on.iter()
                .map(|(recording, release)| {
                    let audio = Audio {
                        release: Some((*release).into()),
                        track_id: None,
                        position: None,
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

    #[test]
    fn keep_playable_orders_same_year_cards_by_issued_date_without_exposing_it() {
        let card =
            |group: &str, release: &str, title: &str, year: Option<i16>, issued: Option<&str>| {
                ArtistAlbum {
                    hit: AlbumHit {
                        mbid: group.into(),
                        title: title.into(),
                        r#type: Some("Album".into()),
                        year,
                        artist_mbid: None,
                        artist: None,
                        art_url: format!("/v1/releases/{release}/art"),
                    },
                    release_mbid: release.into(),
                    track_count: 1,
                    reissue: false,
                    original: true,
                    issued: issued.map(String::from),
                }
            };
        let page = ArtistPage {
            artist: ArtistHit {
                mbid: "a".into(),
                name: "Artist".into(),
                r#type: None,
                country: None,
            },
            albums: vec![
                card("g1", "r1", "Worldwide", Some(2015), Some("2015-01-01")),
                card("g3", "r3", "Undated", None, None),
            ],
            candidates: Vec::new(),
            pool: Vec::new(),
        };
        // Round-trip through the cache representation to prove `issued` survives caching.
        let cached = serde_json::to_string(&Page::Artist(page)).unwrap();
        let Page::Artist(mut restored) = serde_json::from_str::<Page>(&cached).unwrap() else {
            panic!("expected artist page");
        };
        restored.keep_playable(vec![card(
            "g2",
            "r2",
            "Self Released",
            Some(2015),
            Some("2015-12-01"),
        )]);
        let titles: Vec<&str> = restored
            .albums
            .iter()
            .map(|album| album.hit.title.as_str())
            .collect();
        assert_eq!(titles, vec!["Self Released", "Worldwide", "Undated"]);

        let rendered = Page::Artist(restored).render(
            &Default::default(),
            &Default::default(),
            false,
            &Default::default(),
            &Default::default(),
        );
        assert!(rendered["albums"]
            .as_array()
            .unwrap()
            .iter()
            .all(|album| album.get("issued").is_none()));
    }
}

#[cfg(all(test, feature = "postgres-tests", not(target_arch = "wasm32")))]
mod editions_postgres_tests;
