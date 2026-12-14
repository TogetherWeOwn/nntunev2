//! The delivered disc and track list against the expected one, on controlled
//! releases: a single, an EP, a double album with a repeated title, and a
//! clean and an explicit edition of one album.

use nntune_music_source::{FileId, Isrc, JobFile};

use super::{AlbumMatch, Mirror, PgMirror};

const SINGLE: &str = "c0c0c0c0-0000-4000-8000-0000000000b1";
const EP: &str = "c0c0c0c0-0000-4000-8000-0000000000e1";
const DOUBLE: &str = "c0c0c0c0-0000-4000-8000-0000000000d1";
const EXPLICIT: &str = "c0c0c0c0-0000-4000-8000-0000000000f1";
const CLEAN: &str = "c0c0c0c0-0000-4000-8000-0000000000f3";

async fn mirror() -> PgMirror<tokio_postgres::Client> {
    let client = super::postgres_tests::connect().await;
    let id = |n: &str| format!("c0c0c0c0-0000-4000-8000-000000000{n}");
    let mut sql = format!(
        "INSERT INTO mb_artist (mbid, name) VALUES ('{}', 'Controlled Artist') ON CONFLICT DO NOTHING;
         INSERT INTO mb_release_group (mbid, name) VALUES ('{b}', 'One'), ('{e}', 'Four'),
           ('{d}', 'Two Sides'), ('{g}', 'Edition') ON CONFLICT DO NOTHING;
         INSERT INTO mb_release (mbid, artist_mbid, title, release_group_mbid, year) VALUES
           ('{SINGLE}', '{a}', 'One', '{b}', 2024), ('{EP}', '{a}', 'Four', '{e}', 2024),
           ('{DOUBLE}', '{a}', 'Two Sides', '{d}', 2024),
           ('{EXPLICIT}', '{a}', 'Edition', '{g}', 2024), ('{CLEAN}', '{a}', 'Edition', '{g}', 2024)
         ON CONFLICT DO NOTHING;",
        id("0a1"),
        a = id("0a1"),
        b = id("0b2"),
        e = id("0e2"),
        d = id("0d2"),
        g = id("0f2"),
    );
    // (release, disc, track, recording, title, isrc)
    let tracks = [
        (SINGLE, 1, 1, "b11", "One", "QZC0C2400001"),
        (EP, 1, 1, "e11", "First", "QZC0C2400011"),
        (EP, 1, 2, "e12", "Second", "QZC0C2400012"),
        (EP, 1, 3, "e13", "Third", "QZC0C2400013"),
        (EP, 1, 4, "e14", "Fourth", "QZC0C2400014"),
        (DOUBLE, 1, 1, "d11", "Intro", "QZC0C2400021"),
        (DOUBLE, 1, 2, "d12", "Side A", "QZC0C2400022"),
        (DOUBLE, 2, 1, "d21", "Intro", "QZC0C2400023"),
        (DOUBLE, 2, 2, "d22", "Side B", "QZC0C2400024"),
        (EXPLICIT, 1, 1, "f11", "Word", "QZC0C2400031"),
        (EXPLICIT, 1, 2, "f12", "Shared", "QZC0C2400033"),
        (CLEAN, 1, 1, "f31", "Word", "QZC0C2400032"),
        (CLEAN, 1, 2, "f12", "Shared", "QZC0C2400033"),
    ];
    for (release, disc, track, recording, title, isrc) in tracks {
        let recording = id(recording);
        sql += &format!(
            "INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms)
               VALUES ('{recording}', '{release}', '{title}', 200000) ON CONFLICT DO NOTHING;
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
               VALUES ('{release}', '{recording}', {disc}, {track}) ON CONFLICT DO NOTHING;
             INSERT INTO mb_recording_isrc (recording_mbid, isrc)
               VALUES ('{recording}', '{isrc}') ON CONFLICT DO NOTHING;"
        );
    }
    client.batch_execute(&sql).await.unwrap();
    PgMirror::new(client)
}

fn at(disc: u32, track: u32, isrc: &str) -> JobFile {
    JobFile {
        file_id: FileId::parse(&format!("{disc:02}-{track:02}.flac")).unwrap(),
        isrc: Some(Isrc::parse(isrc).unwrap()),
        upc: None,
        disc_number: Some(disc),
        track_number: Some(track),
        duration_ms: Some(200_000),
        bytes: Some(1024),
        sha256: None,
    }
}

fn whole(release: &str, positions: &[(u32, u32)], same_edition: bool) -> Option<AlbumMatch> {
    Some(AlbumMatch {
        release_mbid: release.into(),
        positions: positions.to_vec(),
        same_edition,
    })
}

#[tokio::test]
async fn every_expected_position_must_arrive_as_its_own_recording_and_edition() {
    let mirror = mirror().await;
    let check = async |release: &str, files: &[JobFile]| {
        mirror.album_files_match(release, files).await.unwrap()
    };

    // A one-track single is complete when its only track arrives.
    let single = [at(1, 1, "QZC0C2400001")];
    assert_eq!(check(SINGLE, &single).await, whole(SINGLE, &[(1, 1)], true));
    assert_eq!(check(SINGLE, &[]).await, None);

    // An EP missing one position is refused even though every file is valid.
    let ep = [1, 2, 3, 4].map(|n| at(1, n, &format!("QZC0C24000{}", 10 + n)));
    let four = [(1, 1), (1, 2), (1, 3), (1, 4)];
    assert_eq!(check(EP, &ep).await, whole(EP, &four, true));
    let gap = [ep[0].clone(), ep[1].clone(), ep[3].clone()];
    assert_eq!(check(EP, &gap).await, None);

    // Both discs open with "Intro": the first disc's recording cannot fill the second.
    let sides = [
        at(1, 1, "QZC0C2400021"),
        at(1, 2, "QZC0C2400022"),
        at(2, 1, "QZC0C2400023"),
        at(2, 2, "QZC0C2400024"),
    ];
    let both = [(1, 1), (1, 2), (2, 1), (2, 2)];
    assert_eq!(check(DOUBLE, &sides).await, whole(DOUBLE, &both, true));
    let mut same_title = sides.clone();
    same_title[2] = at(2, 1, "QZC0C2400021");
    assert_eq!(check(DOUBLE, &same_title).await, None);
    let mut one_disc = sides.clone();
    one_disc[2] = at(1, 3, "QZC0C2400023");
    one_disc[3] = at(1, 4, "QZC0C2400024");
    assert_eq!(check(DOUBLE, &one_disc).await, None);

    // A clean edition is never filled from the explicit one.
    let explicit = [at(1, 1, "QZC0C2400031"), at(1, 2, "QZC0C2400033")];
    let clean = [at(1, 1, "QZC0C2400032"), at(1, 2, "QZC0C2400033")];
    let two = [(1, 1), (1, 2)];
    assert_eq!(check(CLEAN, &clean).await, whole(CLEAN, &two, true));
    // The explicit delivery is recognised as the explicit edition, never as
    // the clean one: a release request fails it and a clean recording is absent.
    assert_eq!(check(CLEAN, &explicit).await, whole(EXPLICIT, &two, false));
    assert_eq!(check(EXPLICIT, &clean).await, whole(CLEAN, &two, false));
}
