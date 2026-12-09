//! The Subsonic browse routes answered by paging the databases instead of loading a capped
//! snapshot. Track counts and playability come from the main database
//! ([`crate::private_library_browse`]); release and artist names live in the mirror, so the
//! playable releases travel to it as arrays and it sorts, filters and pages them in SQL.
//! The names a playable release lacks in the mirror default as `private_catalogue` has always
//! defaulted them.

use std::collections::HashMap;

use nntune_subsonic::browse::{AlbumList, BrowseRead, Search};
use nntune_subsonic::library::{Album, Song};
use tokio_postgres::types::Type;

use crate::{
    catalogue::{ArtistDbRow, LibraryEntry, ReleaseDbRow, TrackDbRow},
    handlers::StoreError,
    postgres::PgQuery,
    private_library_browse::{self as shared_read, Shared, TrackWindow, RELEASES_MAX},
    subsonic_dispatch::{private_catalogue, BrowsePage},
};

/// The rows a read produced, and the store answers that rows alone cannot give. `page` is `None`
/// for the capped snapshot that every other route is still served from.
#[derive(Default)]
pub(crate) struct Browse {
    pub artists: Vec<ArtistDbRow>,
    pub releases: Vec<ReleaseDbRow>,
    pub tracks: Vec<TrackDbRow>,
    pub page: Option<BrowsePage>,
    pub(crate) seconds: HashMap<String, i64>,
}

impl Browse {
    pub(crate) fn capped(rows: (Vec<ArtistDbRow>, Vec<ReleaseDbRow>, Vec<TrackDbRow>)) -> Self {
        let (artists, releases, tracks) = rows;
        Self {
            artists,
            releases,
            tracks,
            ..Self::default()
        }
    }

    fn paged() -> Self {
        Self {
            page: Some(BrowsePage::default()),
            ..Self::default()
        }
    }

    /// Put built albums and songs in the order the read returned them, with their true totals.
    pub(crate) fn arrange(&self, albums: &mut [Album], songs: &mut [Song]) {
        let position: HashMap<&str, usize> = self
            .releases
            .iter()
            .enumerate()
            .map(|(index, release)| (release.mbid.as_str(), index))
            .collect();
        for album in albums.iter_mut() {
            if let Some(seconds) = self.seconds.get(&album.id) {
                album.duration = *seconds;
            }
        }
        albums.sort_by_key(|album| position.get(album.id.as_str()).copied());
        songs.sort_by(|a, b| a.id.cmp(&b.id));
    }
}

/// The playable releases as the three parallel arrays the mirror statements unnest.
struct Playable {
    ids: Vec<String>,
    songs: Vec<i64>,
    seconds: Vec<i64>,
}

impl Playable {
    async fn load(db: &impl PgQuery, shared: &Shared<'_>) -> Result<Self, StoreError> {
        let rows = shared_read::release_stats(db, shared).await?;
        Ok(Self {
            ids: rows.iter().map(|row| row.0.clone()).collect(),
            songs: rows.iter().map(|row| row.1).collect(),
            seconds: rows.iter().map(|row| row.2).collect(),
        })
    }
}

// Playable releases with the names the mirror gives them. Text compares by bytes (`"C"`), as
// the in-memory snapshot sorted it.
macro_rules! releases {
    ($($select:literal),+) => {
        concat!(
            "WITH rel AS (SELECT p.id::text AS id, coalesce(r.title, 'Unknown Album') AS title, ",
            "coalesce(r.artist_mbid::text, 'unknown-artist') AS artist_id, ",
            "coalesce(a.name, 'Unknown Artist') AS artist, p.songs, p.seconds ",
            "FROM unnest($1::text[]::uuid[], $2::int8[], $3::int8[]) AS p(id, songs, seconds) ",
            "LEFT JOIN mb_release r ON r.mbid = p.id ",
            "LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid) ",
            $($select),+
        )
    };
}

// $4 a fragment the artist name holds, or NULL.
const ARTISTS: &str = releases!(
    "SELECT artist_id, artist, count(*) FROM rel ",
    "WHERE ($4::text IS NULL OR strpos(lower(artist), lower($4)) > 0) ",
    "GROUP BY artist_id, artist ORDER BY artist COLLATE \"C\", artist_id COLLATE \"C\" ",
    "OFFSET $5 LIMIT $6"
);

// $4 a fragment the album title or artist holds, or NULL; $5 one artist or NULL.
macro_rules! albums {
    ($order:literal) => {
        releases!(
            "SELECT id, title, artist_id, artist, songs, seconds FROM rel ",
            "WHERE ($4::text IS NULL OR strpos(lower(title), lower($4)) > 0 ",
            "OR strpos(lower(artist), lower($4)) > 0) ",
            "AND ($5::text IS NULL OR artist_id = $5) ORDER BY ",
            $order,
            " OFFSET $6 LIMIT $7"
        )
    };
}
const ALBUMS_BY_ID: &str = albums!("id COLLATE \"C\"");
const ALBUMS_BY_NAME: &str = albums!("title COLLATE \"C\", id COLLATE \"C\"");
const ALBUMS_BY_ARTIST: &str =
    albums!("artist COLLATE \"C\", title COLLATE \"C\", id COLLATE \"C\"");

#[derive(Clone, Copy)]
enum Order {
    Id,
    Name,
    Artist,
}

struct AlbumRow {
    id: String,
    title: String,
    artist_id: String,
    artist: String,
    songs: i64,
    seconds: i64,
}

impl Playable {
    async fn artists(
        &self,
        mirror: &impl PgQuery,
        contains: Option<&str>,
        offset: usize,
        count: usize,
    ) -> Result<Vec<(String, String, i64)>, StoreError> {
        let (offset, count) = (clamp(offset), clamp(count));
        let rows = mirror
            .query_typed(
                ARTISTS,
                &[
                    (&self.ids, Type::TEXT_ARRAY),
                    (&self.songs, Type::INT8_ARRAY),
                    (&self.seconds, Type::INT8_ARRAY),
                    (&contains, Type::TEXT),
                    (&offset, Type::INT8),
                    (&count, Type::INT8),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get(0).map_err(|_| StoreError)?,
                    row.try_get(1).map_err(|_| StoreError)?,
                    row.try_get(2).map_err(|_| StoreError)?,
                ))
            })
            .collect()
    }

    async fn albums(
        &self,
        mirror: &impl PgQuery,
        (contains, artist): (Option<&str>, Option<&str>),
        order: Order,
        (offset, count): (usize, usize),
    ) -> Result<Vec<AlbumRow>, StoreError> {
        let (offset, count) = (clamp(offset), clamp(count));
        let statement = match order {
            Order::Id => ALBUMS_BY_ID,
            Order::Name => ALBUMS_BY_NAME,
            Order::Artist => ALBUMS_BY_ARTIST,
        };
        let rows = mirror
            .query_typed(
                statement,
                &[
                    (&self.ids, Type::TEXT_ARRAY),
                    (&self.songs, Type::INT8_ARRAY),
                    (&self.seconds, Type::INT8_ARRAY),
                    (&contains, Type::TEXT),
                    (&artist, Type::TEXT),
                    (&offset, Type::INT8),
                    (&count, Type::INT8),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
        rows.iter()
            .map(|row| {
                Ok(AlbumRow {
                    id: row.try_get(0).map_err(|_| StoreError)?,
                    title: row.try_get(1).map_err(|_| StoreError)?,
                    artist_id: row.try_get(2).map_err(|_| StoreError)?,
                    artist: row.try_get(3).map_err(|_| StoreError)?,
                    songs: row.try_get(4).map_err(|_| StoreError)?,
                    seconds: row.try_get(5).map_err(|_| StoreError)?,
                })
            })
            .collect()
    }
}

fn clamp(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn artist_row(id: String, name: String) -> ArtistDbRow {
    ArtistDbRow {
        mbid: id,
        sort_name: name.clone(),
        name,
        artist_type: None,
        country: None,
    }
}

/// Add `albums` to `browse` as releases, in order, with their song counts and durations.
fn push_albums(browse: &mut Browse, albums: Vec<AlbumRow>) {
    let page = browse.page.get_or_insert_with(BrowsePage::default);
    for album in albums {
        page.album_songs
            .insert(album.id.clone(), usize::try_from(album.songs).unwrap_or(0));
        browse.seconds.insert(album.id.clone(), album.seconds);
        browse.releases.push(ReleaseDbRow {
            mbid: album.id,
            title: album.title,
            release_type: None,
            year: None,
            artist_mbid: Some(album.artist_id),
            artist_name: Some(album.artist),
        });
    }
}

/// Name `entries` from the mirror, as the capped snapshot does for its own tracks.
async fn name_entries(
    mirror: &impl PgQuery,
    entries: &mut [LibraryEntry],
) -> Result<(), StoreError> {
    let mut ids: Vec<String> = entries
        .iter()
        .filter_map(|entry| entry.release_mbid.clone())
        .collect();
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Ok(());
    }
    let rows = mirror
        .query_typed(
            crate::catalogue::library_releases_statement(),
            &[(&ids, Type::TEXT_ARRAY)],
        )
        .await
        .map_err(|_| StoreError)?;
    let hits = rows
        .iter()
        .map(crate::worker_entry::catalogue_library_release_from_row)
        .collect::<Result<Vec<_>, _>>()?;
    crate::catalogue::apply_release_hits(entries, hits);
    Ok(())
}

/// The tracks of `window` as song rows, named from the mirror.
async fn songs(
    db: &impl PgQuery,
    mirror: &impl PgQuery,
    shared: &Shared<'_>,
    window: TrackWindow<'_>,
) -> Result<(Vec<ArtistDbRow>, Vec<ReleaseDbRow>, Vec<TrackDbRow>), StoreError> {
    let mut entries = shared_read::tracks(db, shared, window).await?;
    name_entries(mirror, &mut entries).await?;
    Ok(private_catalogue(entries))
}

/// How many playable tracks there are. Needs no mirror.
pub(crate) async fn scan_count(
    db: &impl PgQuery,
    shared: &Shared<'_>,
) -> Result<Browse, StoreError> {
    let count = shared_read::track_count(db, shared).await?;
    let mut browse = Browse::paged();
    browse.page = Some(BrowsePage {
        songs: usize::try_from(count).map_err(|_| StoreError)?,
        ..BrowsePage::default()
    });
    Ok(browse)
}

pub(crate) async fn read(
    db: &impl PgQuery,
    mirror: &impl PgQuery,
    shared: &Shared<'_>,
    read: &BrowseRead,
) -> Result<Browse, StoreError> {
    match read {
        BrowseRead::ScanCount => scan_count(db, shared).await,
        BrowseRead::Album(id) => {
            let mut browse = Browse::paged();
            if !crate::private_library::canonical_uuid(id) {
                return Ok(browse);
            }
            let window = TrackWindow {
                offset: 0,
                limit: i64::try_from(ALBUM_TRACKS_MAX + 1).map_err(|_| StoreError)?,
                release: Some(id),
                title: None,
                releases: &[],
            };
            let (artists, releases, tracks) = songs(db, mirror, shared, window).await?;
            if tracks.len() > ALBUM_TRACKS_MAX {
                return Err(StoreError);
            }
            (browse.artists, browse.releases, browse.tracks) = (artists, releases, tracks);
            Ok(browse)
        }
        BrowseRead::Artists => {
            let mut browse = Browse::paged();
            let playable = Playable::load(db, shared).await?;
            if playable.ids.is_empty() {
                return Ok(browse);
            }
            let artists = playable.artists(mirror, None, 0, RELEASES_MAX + 1).await?;
            if artists.len() > RELEASES_MAX {
                return Err(StoreError);
            }
            let page = browse.page.get_or_insert_with(BrowsePage::default);
            for (id, name, albums) in artists {
                page.artist_albums
                    .insert(id.clone(), usize::try_from(albums).unwrap_or(0));
                browse.artists.push(artist_row(id, name));
            }
            Ok(browse)
        }
        BrowseRead::Artist(id) => {
            let mut browse = Browse::paged();
            let playable = Playable::load(db, shared).await?;
            let albums = playable
                .albums(mirror, (None, Some(id)), Order::Name, (0, RELEASES_MAX))
                .await?;
            let Some(first) = albums.first() else {
                return Ok(browse);
            };
            browse
                .artists
                .push(artist_row(first.artist_id.clone(), first.artist.clone()));
            let page = browse.page.get_or_insert_with(BrowsePage::default);
            page.artist_albums.insert(id.clone(), albums.len());
            push_albums(&mut browse, albums);
            Ok(browse)
        }
        BrowseRead::AlbumList(AlbumList {
            list_type,
            size,
            offset,
            ..
        }) => {
            let mut browse = Browse::paged();
            // The catalogue carries no release years, so byYear is empty; the other types the
            // endpoint does not serve answer with its own error.
            let order = match list_type.as_str() {
                "random" | "newest" => Order::Id,
                "alphabeticalByName" => Order::Name,
                "alphabeticalByArtist" => Order::Artist,
                _ => return Ok(browse),
            };
            let playable = Playable::load(db, shared).await?;
            let albums = playable
                .albums(mirror, (None, None), order, (*offset, *size))
                .await?;
            push_albums(&mut browse, albums);
            Ok(browse)
        }
        BrowseRead::Search(Search {
            query,
            artists,
            albums,
            songs: window,
        }) => {
            let mut browse = Browse::paged();
            let contains = (!query.is_empty()).then_some(query.as_str());
            let needs_releases =
                artists.count > 0 || albums.count > 0 || (window.count > 0 && contains.is_some());
            let playable = if needs_releases {
                Some(Playable::load(db, shared).await?)
            } else {
                None
            };
            if let Some(playable) = &playable {
                if artists.count > 0 {
                    let found = playable
                        .artists(mirror, contains, artists.offset, artists.count)
                        .await?;
                    let page = browse.page.get_or_insert_with(BrowsePage::default);
                    for (id, name, count) in found {
                        page.artist_albums
                            .insert(id.clone(), usize::try_from(count).unwrap_or(0));
                        browse.artists.push(artist_row(id, name));
                    }
                }
                if albums.count > 0 {
                    let found = playable
                        .albums(
                            mirror,
                            (contains, None),
                            Order::Name,
                            (albums.offset, albums.count),
                        )
                        .await?;
                    push_albums(&mut browse, found);
                }
            }
            if window.count > 0 {
                let matched: Vec<String> = match (&playable, contains) {
                    (Some(playable), Some(_)) => playable
                        .albums(mirror, (contains, None), Order::Id, (0, RELEASES_MAX))
                        .await?
                        .into_iter()
                        .map(|album| album.id)
                        .collect(),
                    _ => Vec::new(),
                };
                let found = TrackWindow {
                    offset: clamp(window.offset),
                    limit: clamp(window.count),
                    release: None,
                    title: contains,
                    releases: &matched,
                };
                browse.tracks = songs(db, mirror, shared, found).await?.2;
            }
            Ok(browse)
        }
    }
}

/// More tracks than one release can have; a read that finds more refuses to answer.
const ALBUM_TRACKS_MAX: usize = 1_000;
