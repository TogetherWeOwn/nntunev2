// The Subsonic browse reads page the whole shared playable catalogue, not its newest 1,024 tracks.
// Clones of the published fixture track make a catalogue of 1,301 playable tracks over 131
// releases, inside a transaction that is rolled back. The mirror is a set of temporary tables.
use std::collections::BTreeMap;

use nntune_subsonic::browse::{AlbumList, BrowseRead, Search, Window};
use tokio_postgres::Client;

use crate::{
    private_library::shared_page,
    private_library_browse::Shared,
    private_listening::PrivateListening,
    private_playback::browser::BrowserScope,
    subsonic_browse::{read, scan_count},
};

const RELEASES: usize = 130;
const TRACKS: usize = 1_300;

fn release_id(release: usize) -> String {
    format!("cb000000-0000-4000-8000-{release:012}")
}

fn song_id(song: usize) -> String {
    format!("dd000000-0000-4000-8000-{song:012}")
}

#[derive(Clone)]
struct Album {
    id: String,
    title: String,
    artist_id: String,
    artist: String,
    songs: usize,
}

// Every tenth artist has a lowercase name, so byte order differs from case-folded order.
fn artist(artist: usize) -> (String, String) {
    let name = if artist.is_multiple_of(10) {
        format!("the Band {artist:02}")
    } else {
        format!("Artist {artist:02}")
    };
    (format!("ac000000-0000-4000-8000-{artist:012}"), name)
}

/// The playable albums as the mirror names them. Every thirteenth clone release is missing
/// from the mirror, and so are the releases the published fixtures already sit on.
fn expected_albums(published: &BTreeMap<String, usize>) -> Vec<Album> {
    let mut albums: Vec<Album> = (0..RELEASES)
        .map(|release| {
            let songs = (0..TRACKS).filter(|song| song % RELEASES == release).count();
            let known = !release.is_multiple_of(13);
            let (artist_id, artist) = if known {
                artist(release % 40)
            } else {
                ("unknown-artist".into(), "Unknown Artist".into())
            };
            let title = if known {
                format!("Album {:03}", release * 37 % RELEASES)
            } else {
                "Unknown Album".into()
            };
            Album {
                id: release_id(release),
                title,
                artist_id,
                artist,
                songs,
            }
        })
        .collect();
    albums.extend(published.iter().map(|(id, songs)| Album {
        id: id.clone(),
        title: "Unknown Album".into(),
        artist_id: "unknown-artist".into(),
        artist: "Unknown Artist".into(),
        songs: *songs,
    }));
    albums
}

fn sorted(mut albums: Vec<Album>, by: &str) -> Vec<String> {
    albums.sort_by(|a, b| match by {
        "newest" => a.id.cmp(&b.id),
        "alphabeticalByName" => (&a.title, &a.id).cmp(&(&b.title, &b.id)),
        _ => (&a.artist, &a.title, &a.id).cmp(&(&b.artist, &b.title, &b.id)),
    });
    albums.into_iter().map(|album| album.id).collect()
}

async fn seed(tx: &tokio_postgres::Transaction<'_>, mirror: &Client, track: &str) {
    let base = tx
        .query_one(
            "SELECT r.environment_id::text, r.library_id::text, r.object_id::text, s.accepted_seq,
                    s.track_id::text
             FROM public.catalogue_s3_sources s
             JOIN public.storage_validated_digest_references r ON r.reference_id = s.track_id
             WHERE s.track_id = $1::text::uuid",
            &[&track],
        )
        .await
        .unwrap();
    let (environment, library, object, seq): (String, String, String, i64) =
        (base.get(0), base.get(1), base.get(2), base.get(3));
    tx.execute(
        "WITH n AS (SELECT g, ('dd000000-0000-4000-8000-' || lpad(g::text, 12, '0'))::uuid AS id
                    FROM generate_series(0, 1299) g),
         t AS (INSERT INTO public.tracks (id, mbid, release_id, title, medium_no, track_no, duration_ms)
               SELECT id, gen_random_uuid(),
                      ('cb000000-0000-4000-8000-' || lpad((g % 130)::text, 12, '0'))::uuid,
                      'Song ' || lpad(g::text, 4, '0'), 1, g / 130 + 1, 60000 + g FROM n),
         s AS (INSERT INTO public.catalogue_s3_sources (track_id, accepted_seq, object_id)
               SELECT id, $4, $3::text::uuid FROM n)
         INSERT INTO public.storage_validated_digest_references
           (environment_id, library_id, reference_id, object_id)
         SELECT $1::text::uuid, $2::text::uuid, id, $3::text::uuid FROM n",
        &[&environment, &library, &object, &seq],
    )
    .await
    .unwrap();
    // Three tracks the shared definition (or the Subsonic title limit) must leave out: no
    // playback reference, no duration, and a title wider than the limit.
    tx.execute(
        "WITH d AS (SELECT * FROM (VALUES
           ('de000000-0000-4000-8000-000000000001', 999, 'no reference', 60000, false),
           ('de000000-0000-4000-8000-000000000002', 998, 'no duration', NULL, true),
           ('de000000-0000-4000-8000-000000000003', 997, repeat('x', 9000), 60000, true)
         ) v(id, release, title, duration_ms, referenced)),
         t AS (INSERT INTO public.tracks (id, mbid, release_id, title, medium_no, track_no, duration_ms)
               SELECT id::uuid, gen_random_uuid(),
                      ('cb000000-0000-4000-8000-' || lpad(release::text, 12, '0'))::uuid,
                      title, 1, 1, duration_ms FROM d),
         s AS (INSERT INTO public.catalogue_s3_sources (track_id, accepted_seq, object_id)
               SELECT id::uuid, $4, $3::text::uuid FROM d),
         r AS (INSERT INTO public.storage_validated_digest_references
                 (environment_id, library_id, reference_id, object_id)
               SELECT $1::text::uuid, $2::text::uuid, id::uuid, $3::text::uuid FROM d WHERE referenced)
         SELECT 1",
        &[&environment, &library, &object, &seq],
    )
    .await
    .unwrap();
    mirror
        .batch_execute(
            "CREATE TEMP TABLE mb_artist (mbid uuid, name text, sort_name text, type text, country text);
             CREATE TEMP TABLE mb_release (mbid uuid, title text, release_type text, year smallint,
                                           artist_mbid uuid, release_group_mbid uuid);
             CREATE TEMP TABLE mb_recording (mbid uuid, title text, duration_ms integer);
             CREATE TEMP TABLE mb_track (release_mbid uuid, recording_mbid uuid, medium_no smallint,
                                         track_no smallint);",
        )
        .await
        .unwrap();
    for number in 0..40 {
        let (id, name) = artist(number);
        mirror
            .execute(
                "INSERT INTO mb_artist VALUES ($1::text::uuid, $2, $2, NULL, NULL)",
                &[&id, &name],
            )
            .await
            .unwrap();
    }
    for release in (0..RELEASES).filter(|release| !release.is_multiple_of(13)) {
        let (artist_id, _) = artist(release % 40);
        mirror
            .execute(
                "INSERT INTO mb_release VALUES ($1::text::uuid, $2, NULL, NULL, $3::text::uuid, NULL)",
                &[
                    &release_id(release),
                    &format!("Album {:03}", release * 37 % RELEASES),
                    &artist_id,
                ],
            )
            .await
            .unwrap();
    }
}

fn window(offset: usize, count: usize) -> Window {
    Window { offset, count }
}

fn search(query: &str, artists: Window, albums: Window, songs: Window) -> BrowseRead {
    BrowseRead::Search(Search {
        query: query.into(),
        artists,
        albums,
        songs,
    })
}

pub(super) async fn exercise(
    policy: &PrivateListening,
    scope: BrowserScope<'_>,
    (user, outsider, track): (&str, &str, &str),
) {
    let mut writer = super::connect().await;
    let mirror = &super::connect().await;
    let tx = writer.transaction().await.unwrap();
    let shared = Shared::new(user, policy, scope, 8 * 1024).unwrap();
    let db = &tx;
    // The fixture database already publishes a few tracks; the mirror knows none of their releases.
    let before = shared_page(db, user, policy, scope, None, 5_000)
        .await
        .unwrap()
        .unwrap();
    let mut published: BTreeMap<String, usize> = BTreeMap::new();
    for entry in &before {
        *published.entry(entry.release_mbid.clone().unwrap()).or_default() += 1;
    }
    seed(&tx, mirror, track).await;
    let albums = expected_albums(&published);
    let total = TRACKS + before.len();

    // Playable means what the shared SQL says: it also lists the over-wide title, which
    // Subsonic leaves out, and nothing else.
    let listed = shared_page(db, user, policy, scope, None, 5_000)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(listed.len(), total + 1);
    let all = scan_count(db, &shared).await.unwrap();
    assert_eq!(all.page.unwrap().songs, total);
    let outside = Shared::new(outsider, policy, scope, 8 * 1024).unwrap();
    assert_eq!(scan_count(db, &outside).await.unwrap().page.unwrap().songs, 0);
    let mut song_ids: Vec<String> = (0..TRACKS).map(song_id).collect();
    song_ids.extend(before.iter().map(|entry| entry.id.clone()));
    song_ids.sort();

    // getArtists: every artist with a playable album, by name in bytes, with its album count.
    let browse = read(db, mirror, &shared, &BrowseRead::Artists).await.unwrap();
    let mut expected: BTreeMap<(String, String), usize> = BTreeMap::new();
    for album in &albums {
        *expected
            .entry((album.artist.clone(), album.artist_id.clone()))
            .or_default() += 1;
    }
    let listed: Vec<_> = browse
        .artists
        .iter()
        .map(|a| {
            let count = browse.page.as_ref().unwrap().artist_albums[&a.mbid];
            ((a.name.clone(), a.mbid.clone()), count)
        })
        .collect();
    assert_eq!(listed, expected.into_iter().collect::<Vec<_>>());
    assert_eq!(listed.len(), 41);

    // getAlbumList2: each ordering pages through to the last album and then to nothing.
    for by in ["newest", "alphabeticalByName", "alphabeticalByArtist"] {
        let mut seen = Vec::new();
        for offset in (0..=150).step_by(50) {
            let list = BrowseRead::AlbumList(AlbumList {
                list_type: by.into(),
                size: 50,
                offset,
                from_year: None,
                to_year: None,
            });
            let page = read(db, mirror, &shared, &list).await.unwrap();
            let page_ids = page.releases.iter().map(|r| r.mbid.clone());
            seen.extend(page_ids);
            if offset == 100 {
                assert_eq!(page.releases.len(), albums.len() - 100, "{by}");
            }
        }
        assert_eq!(seen, sorted(albums.clone(), by), "{by}");
    }
    for by in ["byYear", "frequent"] {
        let list = BrowseRead::AlbumList(AlbumList {
            list_type: by.into(),
            size: 50,
            offset: 0,
            from_year: Some(1900),
            to_year: Some(2100),
        });
        assert!(read(db, mirror, &shared, &list).await.unwrap().releases.is_empty());
    }

    // search3 with the empty query reaches the last row of every kind, and every playable song
    // exactly once, so none of the three unplayable tracks appears.
    let last = search("", window(30, 20), window(120, 50), window(1_250, 100));
    let page = read(db, mirror, &shared, &last).await.unwrap();
    assert_eq!(page.artists.len(), 11);
    assert_eq!(page.releases.len(), albums.len() - 120);
    let ids: Vec<_> = page.tracks.iter().map(|t| t.recording_mbid.clone()).collect();
    assert_eq!(ids, song_ids[1_250..]);
    let mut every = Vec::new();
    for offset in [0, 500, 1_000] {
        let whole = search("", window(0, 0), window(0, 0), window(offset, 500));
        let page = read(db, mirror, &shared, &whole).await.unwrap();
        every.extend(page.tracks.iter().map(|t| t.recording_mbid.clone()));
    }
    assert_eq!(every, song_ids);

    // A fragment matches artist, album title and song title, ignoring case, with true counts.
    let fragment = search("ARTIST 07", window(0, 5), window(0, 50), window(0, 500));
    let page = read(db, mirror, &shared, &fragment).await.unwrap();
    let hits: Vec<&Album> = albums
        .iter()
        .filter(|a| a.artist.to_lowercase().contains("artist 07"))
        .collect();
    assert_eq!(page.artists.len(), 1);
    assert_eq!(page.releases.len(), hits.len());
    assert_eq!(page.tracks.len(), hits.iter().map(|a| a.songs).sum::<usize>());
    let by_title = search("song 0042", window(0, 5), window(0, 5), window(0, 5));
    let page = read(db, mirror, &shared, &by_title).await.unwrap();
    let titles: Vec<_> = page.tracks.iter().map(|t| t.title.as_str()).collect();
    assert_eq!((page.artists.len(), page.releases.len(), titles), (0, 0, vec!["Song 0042"]));
    // Releases the mirror lacks keep their default names, so they match on them.
    let unknown = search("unknown", window(0, 5), window(0, 50), window(0, 500));
    let page = read(db, mirror, &shared, &unknown).await.unwrap();
    let missing: usize = albums.iter().filter(|a| a.artist_id == "unknown-artist").map(|a| a.songs).sum();
    let unnamed = albums.iter().filter(|a| a.artist_id == "unknown-artist").count();
    let found = (page.artists.len(), page.releases.len(), page.tracks.len());
    assert_eq!(found, (1, unnamed, missing));

    // getAlbum, getArtist: one album's songs named from the mirror; an artist's albums by title.
    let one = release_id(5);
    let page = read(db, mirror, &shared, &BrowseRead::Album(one.clone())).await.unwrap();
    assert_eq!(page.tracks.len(), 10);
    assert!(page.tracks.iter().all(|t| t.release_title == format!("Album {:03}", 5 * 37 % RELEASES)));
    let page = read(db, mirror, &shared, &BrowseRead::Album(release_id(13))).await.unwrap();
    assert!(page.tracks.iter().all(|t| t.release_title == "Unknown Album"));
    for absent in [release_id(999), release_id(998), release_id(997), "Unknown".into()] {
        let page = read(db, mirror, &shared, &BrowseRead::Album(absent)).await.unwrap();
        assert!(page.tracks.is_empty() && page.releases.is_empty());
    }
    let (id, name) = artist(7);
    let page = read(db, mirror, &shared, &BrowseRead::Artist(id.clone())).await.unwrap();
    let mut mine: Vec<&Album> = albums.iter().filter(|a| a.artist_id == id).collect();
    mine.sort_by(|a, b| (&a.title, &a.id).cmp(&(&b.title, &b.id)));
    let listed: Vec<_> = page.releases.iter().map(|r| r.mbid.as_str()).collect();
    assert_eq!(listed, mine.iter().map(|a| a.id.as_str()).collect::<Vec<_>>());
    assert_eq!(page.artists[0].name, name);
    let page = read(db, mirror, &shared, &BrowseRead::Artist("unknown-artist".into()))
        .await
        .unwrap();
    assert_eq!(page.releases.len(), unnamed);
    let page = read(db, mirror, &shared, &BrowseRead::Artist("nobody".into())).await.unwrap();
    assert!(page.artists.is_empty());
    tx.rollback().await.unwrap();
}
