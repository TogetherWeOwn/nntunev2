//! One controlled catalogue read three separate ways: the delivery check that
//! decides what publishes, the album page a listener opens for the requested
//! release, and the hourly check that compares that page with the release's own
//! disc and track list. The last test drives the worker through all three.

use std::sync::LazyLock;

use futures_util::lock::{Mutex, MutexGuard};
use nntune_music_source::{FileId, HeardTrack, Isrc, JobFile, JobState, SourceId, SourceTrack};
use serde_json::Value;
use tokio_postgres::{types::Type, Client};

use super::import::Decoded;
use super::memory::{FakeIngest, MemorySource};
use super::ready_check::{edition_gaps, mirror_read, off_page, Track, REQUEST_BATCH};
use super::transitions::NOT_ON_SOURCE;
use super::{
    enqueue_request, review, run_tick, AlbumMatch, EnqueueOutcome, FulfilmentDeps,
    FulfilmentSettings, FulfilmentStore, Mirror, PgFulfilmentStore, PgMirror, Requester,
    ReviewDecision, ReviewOutcome, State, Target, TargetKind, POLL_SECS,
};
use crate::catalogue::{release_tracks_statement, track_titles, Audio, Playable};
use crate::catalogue_credit::Credits;
use crate::catalogue_detail::{self, Kind};
use crate::track_requests::{member_job_states_on, member_stage};

const ARTIST: &str = "c1c1c1c1-0000-4000-8000-000000000001";
const GUEST: &str = "c1c1c1c1-0000-4000-8000-000000000002";
const SINGLE: &str = "c1c1c1c1-0000-4000-8000-000000000b01";
const EP: &str = "c1c1c1c1-0000-4000-8000-000000000e01";
// Two same-year releases of the same two recordings: one disc, then two.
const ONE_DISC: &str = "c1c1c1c1-0000-4000-8000-000000000a01";
const TWO_DISCS: &str = "c1c1c1c1-0000-4000-8000-000000000a02";
const SWAP: &str = "c1c1c1c1-0000-4000-8000-000000000501";
const EXPLICIT: &str = "c1c1c1c1-0000-4000-8000-000000000f01";
const CLEAN: &str = "c1c1c1c1-0000-4000-8000-000000000f02";
// Explicit and clean takes of "Word", where MusicBrainz also lists the explicit
// take's code on the clean take.
const TIE_EXPLICIT: &str = "c1c1c1c1-0000-4000-8000-000000000d01";
const TIE_CLEAN: &str = "c1c1c1c1-0000-4000-8000-000000000d02";
// A single whose code MusicBrainz also lists on a compilation's recording.
const ALONE: &str = "c1c1c1c1-0000-4000-8000-000000000d21";
const COMPILATION: &str = "c1c1c1c1-0000-4000-8000-000000000d31";
// (recording, its extra code)
const TIED: [(&str, &str); 2] = [("c52", "QZC1C2400051"), ("c55", "QZC1C2400054")];
// Releases without a single code: two different "Intro" recordings a second
// apart, and one "Intro" recording heard twice.
const LOOKALIKES: &str = "c1c1c1c1-0000-4000-8000-000000000601";
const REPEAT: &str = "c1c1c1c1-0000-4000-8000-000000000701";
// Two different recordings, without a code, of exactly the same length.
const PAIR: &str = "c1c1c1c1-0000-4000-8000-000000000801";
// Uncoded explicit and clean editions of "Word" a second apart, and an uncoded
// single whose deluxe edition only adds a bonus track.
const PLAIN: &str = "c1c1c1c1-0000-4000-8000-000000000901";
const PLAIN_CLEAN: &str = "c1c1c1c1-0000-4000-8000-000000000902";
const PLAIN_SOLO: &str = "c1c1c1c1-0000-4000-8000-000000000911";
const PLAIN_DELUXE: &str = "c1c1c1c1-0000-4000-8000-000000000912";
// An edition whose own track titles differ from its recordings' titles.
const PRINTED: &str = "c1c1c1c1-0000-4000-8000-000000000a11";
// (disc, track, printed title)
const PRINTED_TITLES: [(i16, i16, &str); 3] = [
    (1, 1, "Harbour"),
    (1, 2, "Night Ledger"),
    (2, 1, "Harbour Return"),
];

// (release, group, title, type, year)
const RELEASES: [(&str, &str, &str, &str, i16); 19] = [
    (SINGLE, "b00", "One", "Single", 2024),
    (EP, "e00", "Four", "EP", 2024),
    (ONE_DISC, "a00", "Layouts", "Album", 2020),
    (TWO_DISCS, "a00", "Layouts", "Album", 2020),
    (SWAP, "500", "Intros", "Album", 2022),
    (EXPLICIT, "f00", "Edition", "Album", 2024),
    (CLEAN, "f00", "Edition", "Album", 2024),
    (TIE_EXPLICIT, "d00", "Tied", "Album", 2024),
    (TIE_CLEAN, "d00", "Tied", "Album", 2024),
    (ALONE, "d20", "Alone", "Single", 2024),
    (COMPILATION, "d30", "Hits", "Album", 2025),
    (LOOKALIKES, "600", "Intros Again", "Album", 2021),
    (REPEAT, "700", "Reprise", "Album", 2021),
    (PAIR, "800", "Pair", "Album", 2021),
    (PLAIN, "900", "Plain Word", "Album", 2023),
    (PLAIN_CLEAN, "900", "Plain Word", "Album", 2023),
    (PLAIN_SOLO, "910", "Plain Dawn", "Single", 2023),
    (PLAIN_DELUXE, "910", "Plain Dawn", "Single", 2023),
    (PRINTED, "a10", "Ledger", "Album", 2023),
];

// (release, disc, track, recording, title, isrc)
const TRACKS: [(&str, i16, i16, &str, &str, &str); 25] = [
    (SINGLE, 1, 1, "c01", "One", "QZC1C2400001"),
    (EP, 1, 1, "c11", "First", "QZC1C2400011"),
    (EP, 1, 2, "c12", "Second", "QZC1C2400012"),
    (EP, 1, 3, "c13", "Third", "QZC1C2400013"),
    (EP, 1, 4, "c14", "Fourth", "QZC1C2400014"),
    (ONE_DISC, 1, 1, "c21", "Intro", "QZC1C2000021"),
    (ONE_DISC, 1, 2, "c21", "Intro", "QZC1C2000021"),
    (TWO_DISCS, 1, 1, "c21", "Intro", "QZC1C2000021"),
    (TWO_DISCS, 2, 1, "c21", "Intro", "QZC1C2000021"),
    (SWAP, 1, 1, "c31", "Intro", "QZC1C2200031"),
    (SWAP, 2, 1, "c32", "Intro", "QZC1C2200032"),
    (EXPLICIT, 1, 1, "c41", "Word", "QZC1C2400041"),
    (EXPLICIT, 1, 2, "c43", "Shared", "QZC1C2400043"),
    (CLEAN, 1, 1, "c42", "Word", "QZC1C2400042"),
    (CLEAN, 1, 2, "c44", "Skit", "QZC1C2400044"),
    (CLEAN, 1, 3, "c43", "Shared", "QZC1C2400043"),
    (TIE_EXPLICIT, 1, 1, "c51", "Word", "QZC1C2400051"),
    (TIE_EXPLICIT, 1, 2, "c53", "Shared", "QZC1C2400053"),
    (TIE_CLEAN, 1, 1, "c52", "Word", "QZC1C2400052"),
    (TIE_CLEAN, 1, 2, "c53", "Shared", "QZC1C2400053"),
    (ALONE, 1, 1, "c54", "Alone", "QZC1C2400054"),
    (COMPILATION, 1, 1, "c55", "Alone", "QZC1C2400055"),
    (PRINTED, 1, 1, "c57", "Harbour", "QZC1C2300057"),
    (PRINTED, 1, 2, "c58", "Lantern", "QZC1C2300058"),
    (PRINTED, 2, 1, "c57", "Harbour", "QZC1C2300057"),
];

// (release, disc, track, recording, title, length)
const UNCODED: [(&str, i16, i16, &str, &str, i32); 15] = [
    (LOOKALIKES, 1, 1, "c61", "Intro", 200_000),
    (LOOKALIKES, 1, 2, "c62", "Song", 180_000),
    (LOOKALIKES, 2, 1, "c63", "Intro", 201_000),
    (REPEAT, 1, 1, "c71", "Intro", 200_000),
    (REPEAT, 1, 2, "c72", "Song", 180_000),
    (REPEAT, 2, 1, "c71", "Intro", 200_000),
    (PAIR, 1, 1, "c81", "Dawn", 200_000),
    (PAIR, 1, 2, "c82", "Dusk", 200_000),
    (PLAIN, 1, 1, "c91", "Word", 200_000),
    (PLAIN, 1, 2, "c93", "Shared", 230_000),
    (PLAIN_CLEAN, 1, 1, "c92", "Word", 201_000),
    (PLAIN_CLEAN, 1, 2, "c93", "Shared", 230_000),
    (PLAIN_SOLO, 1, 1, "c94", "Dawn", 200_000),
    (PLAIN_DELUXE, 1, 1, "c94", "Dawn", 200_000),
    (PLAIN_DELUXE, 1, 2, "c95", "Bonus", 180_000),
];

fn id(tag: &str) -> String {
    format!("c1c1c1c1-0000-4000-8000-000000000{tag}")
}

async fn catalogue() -> Client {
    let client = super::postgres_tests::connect().await;
    let mut sql = format!(
        "INSERT INTO mb_artist (mbid, name) VALUES ('{ARTIST}', 'Controlled Artist'),
           ('{GUEST}', 'Guest') ON CONFLICT DO NOTHING;"
    );
    for (release, group, title, kind, year) in RELEASES {
        let group = id(group);
        sql += &format!(
            "INSERT INTO mb_release_group (mbid, name, artist_mbid, type)
               VALUES ('{group}', '{title}', '{ARTIST}', '{kind}') ON CONFLICT DO NOTHING;
             INSERT INTO mb_release (mbid, artist_mbid, title, release_group_mbid, year)
               VALUES ('{release}', '{ARTIST}', '{title}', '{group}', {year}) ON CONFLICT DO NOTHING;"
        );
    }
    for (release, disc, track, recording, title, isrc) in TRACKS {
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
    for (release, disc, track, recording, title, length) in UNCODED {
        let recording = id(recording);
        sql += &format!(
            "INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms)
               VALUES ('{recording}', '{release}', '{title}', {length}) ON CONFLICT DO NOTHING;
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
               VALUES ('{release}', '{recording}', {disc}, {track}) ON CONFLICT DO NOTHING;"
        );
    }
    for (recording, isrc) in TIED {
        sql += &format!(
            "INSERT INTO mb_recording_isrc (recording_mbid, isrc) VALUES ('{}', '{isrc}')
               ON CONFLICT DO NOTHING;",
            id(recording),
        );
    }
    for (disc, track, title) in PRINTED_TITLES {
        sql += &format!(
            "UPDATE mb_track SET title = '{title}' WHERE release_mbid = '{PRINTED}'
               AND (medium_no, track_no) = ({disc}, {track}) AND title IS NULL;"
        );
    }
    // "Shared" is credited to two artists, in this order, on both editions.
    sql += &format!(
        "INSERT INTO mb_recording_credit (recording_mbid, position, artist_mbid, credited_name, join_phrase)
           VALUES ('{shared}', 0, '{ARTIST}', 'Controlled Artist', ' feat. '),
                  ('{shared}', 1, '{GUEST}', 'Guest', '') ON CONFLICT DO NOTHING;",
        shared = id("c43"),
    );
    // Every test seeds the same rows: read committed lets each wait for the first.
    client
        .batch_execute("SET default_transaction_isolation = 'read committed'")
        .await
        .unwrap();
    client.batch_execute(&sql).await.unwrap();
    client
}

/// Audio published at these release positions, one track row each, as the
/// catalogue's playable rows read it.
fn published(at: &[(&str, i16, i16)]) -> Playable {
    let row = |&(release, disc, track): &(&str, i16, i16)| {
        let (.., recording, _, _) = TRACKS
            .iter()
            .find(|t| (t.0, t.1, t.2) == (release, disc, track))
            .unwrap();
        let audio = Audio {
            release: Some(release.into()),
            track_id: Some(format!("{release}/{disc}.{track}")),
            position: Some((disc, track)),
        };
        (id(recording), audio)
    };
    at.iter().map(row).collect()
}

fn everything() -> Playable {
    let all: Vec<_> = TRACKS.iter().map(|t| (t.0, t.1, t.2)).collect();
    published(&all)
}

/// The release's own disc and track list, as the hourly check reads it.
async fn listed(db: &Client, release: &str) -> Vec<Track> {
    let rows = db
        .query_typed(
            release_tracks_statement(track_titles(db).await),
            &[(&release, Type::TEXT), (&1000_i64, Type::INT8)],
        )
        .await
        .unwrap();
    let track = |row: &tokio_postgres::Row| Track {
        disc: row.get("medium_no"),
        number: row.get("track_no"),
        mbid: row.get("recording_mbid"),
        title: row.get("title"),
    };
    rows.iter().map(track).collect()
}

/// The album page the API renders for `release`.
async fn page(db: &Client, release: &str, available: &Playable) -> Value {
    let page = catalogue_detail::read(db, Kind::ReleaseGroup, release, None)
        .await
        .unwrap()
        .unwrap();
    let recordings: Vec<String> = page.recordings().into_iter().map(String::from).collect();
    let recordings: Vec<&str> = recordings.iter().map(String::as_str).collect();
    let credits = Credits::read(db, &recordings).await.unwrap();
    let none = Default::default();
    page.render(available, &none, false, &Default::default(), &credits)
}

/// Each shown track as (disc, track, recording, release it is listed under, playable).
fn slots(page: &Value) -> Vec<(i64, i64, String, String, bool)> {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let tracks = page["tracks"].as_array().into_iter().flatten();
    tracks
        .map(|t| {
            let at = (t["medium_no"].as_i64(), t["track_no"].as_i64());
            let (disc, track) = (at.0.unwrap(), at.1.unwrap());
            let available = t["available"] == true;
            (
                disc,
                track,
                text(&t["mbid"]),
                text(&t["release_mbid"]),
                available,
            )
        })
        .collect()
}

/// The positions of `release` that the hourly check misses.
async fn gaps(
    db: &Client,
    release: &str,
    listed: &[Track],
    available: &Playable,
) -> Vec<(i16, i16, String)> {
    let page = catalogue_detail::read(db, Kind::ReleaseGroup, release, None).await;
    let gaps = off_page(listed, page.unwrap().as_ref(), release, available).unwrap();
    gaps.into_iter()
        .map(|t| (t.disc, t.number, t.mbid.clone()))
        .collect()
}

#[tokio::test]
async fn batched_ready_check_reads_only_the_requested_editions_and_every_position() {
    let mut db = catalogue().await;
    let chain = [ONE_DISC, TWO_DISCS, REPEAT, PRINTED, &id("a00"), &id("fff")];
    let releases = mirror_read::read(&mut db, &chain).await.unwrap();
    let mut playable = published(&[(ONE_DISC, 1, 1), (TWO_DISCS, 1, 1), (PRINTED, 1, 1)]);
    playable.add(
        id("c71"),
        Audio {
            release: Some(REPEAT.into()),
            track_id: Some("first-disc".into()),
            position: Some((1, 1)),
        },
    );
    for mbid in &chain[..4] {
        let baseline = listed(&db, mbid).await;
        let release = &releases[*mbid];
        assert_eq!(release.tracks, baseline);
        let old = gaps(&db, mbid, &baseline, &playable).await;
        let batched: Vec<_> = edition_gaps(release, mbid, &playable)
            .into_iter()
            .map(|t| (t.disc, t.number, t.mbid.clone()))
            .collect();
        assert_eq!(batched, old);
    }
    assert!(chain[4..].iter().all(|mbid| !releases.contains_key(*mbid)));

    // A whole hour of distinct ready editions, all with the same two track slots.
    // The sibling albums above remain visible, but none of their rows are read back.
    db.batch_execute(&format!(
        "CREATE TEMP TABLE mb_release (LIKE public.mb_release INCLUDING ALL);
         CREATE TEMP TABLE mb_track (LIKE public.mb_track INCLUDING ALL);
         INSERT INTO mb_release (mbid, artist_mbid, title, release_group_mbid)
           SELECT md5('ready-check-' || n)::uuid, '{ARTIST}', 'Audit', '{}'
           FROM generate_series(1, 1915) n;
         INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
           SELECT mbid, '{}', disc, 1 FROM mb_release CROSS JOIN generate_series(1, 2) disc;",
        id("a00"),
        id("c71"),
    ))
    .await
    .unwrap();
    let rows = db
        .query("SELECT mbid::text FROM mb_release ORDER BY mbid", &[])
        .await
        .unwrap();
    let ids: Vec<String> = rows.iter().map(|row| row.get(0)).collect();
    let mut batches = 0;
    for batch in ids.chunks(REQUEST_BATCH) {
        let wanted: Vec<_> = batch.iter().map(String::as_str).collect();
        let releases = mirror_read::read(&mut db, &wanted).await.unwrap();
        assert_eq!(releases.len(), wanted.len());
        for id in wanted {
            let release = &releases[id];
            assert!(release.on_page);
            let positions: Vec<_> = release.tracks.iter().map(|t| (t.disc, t.number)).collect();
            assert_eq!(positions, [(1, 1), (2, 1)]);
        }
        batches += 1;
    }
    assert_eq!(ids.len(), 1_915);
    assert_eq!(batches, 60);
}

#[tokio::test]
async fn the_page_lists_the_requested_release_slot_by_slot_and_the_hourly_check_sees_each_gap() {
    let db = catalogue().await;
    let all = everything();
    for release in [SINGLE, EP, ONE_DISC, TWO_DISCS, SWAP, EXPLICIT, CLEAN] {
        let list = listed(&db, release).await;
        let shown = page(&db, release, &all).await;
        let want: Vec<_> = (list.iter())
            .map(|t| {
                (
                    t.disc.into(),
                    t.number.into(),
                    t.mbid.clone(),
                    release.into(),
                    true,
                )
            })
            .collect();
        assert_eq!(slots(&shown), want, "{release}");
        assert_eq!(shown["album"]["release_mbid"], release);
        assert_eq!(
            shown["album"]["art_url"],
            format!("/v1/releases/{release}/art")
        );
        assert!(
            gaps(&db, release, &list, &all).await.is_empty(),
            "{release}"
        );
    }

    // Nothing published: the hourly check reports every position, repeats included.
    let two = listed(&db, TWO_DISCS).await;
    let a = id("c21");
    let nothing = Playable::default();
    assert_eq!(
        gaps(&db, TWO_DISCS, &two, &nothing).await,
        [(1, 1, a.clone()), (2, 1, a.clone())]
    );

    // Both discs open with a recording titled "Intro": only the first is published.
    let swap = listed(&db, SWAP).await;
    let first = published(&[(SWAP, 1, 1)]);
    assert_eq!(gaps(&db, SWAP, &swap, &first).await, [(2, 1, id("c32"))]);

    // An EP missing its third track.
    let ep = listed(&db, EP).await;
    let three = published(&[(EP, 1, 1), (EP, 1, 2), (EP, 1, 4)]);
    assert_eq!(gaps(&db, EP, &ep, &three).await, [(1, 3, id("c13"))]);

    // The explicit edition's audio never fills the clean edition's page.
    let clean = listed(&db, CLEAN).await;
    let explicit_only = published(&[(EXPLICIT, 1, 1), (EXPLICIT, 1, 2)]);
    let shown = page(&db, CLEAN, &explicit_only).await;
    let silent: Vec<_> = (clean.iter())
        .map(|t| (t.disc, t.number, t.mbid.clone()))
        .collect();
    assert_eq!(gaps(&db, CLEAN, &clean, &explicit_only).await, silent);
    assert_eq!(shown["tracks"][2]["other_version"], true);

    // One byte-identical "Shared" FLAC behind both editions: each release keeps its
    // own track, position, cover and ordered credits.
    let both = published(&[(EXPLICIT, 1, 2), (CLEAN, 1, 3)]);
    let mut seen = Vec::new();
    for (release, at) in [(EXPLICIT, 1_usize), (CLEAN, 2)] {
        let shown = page(&db, release, &both).await;
        let shared = &shown["tracks"][at];
        assert_eq!(shared["mbid"], id("c43"));
        assert_eq!(shared["track_no"], at + 1);
        assert_eq!(shared["available"], true);
        assert_eq!(shared["artist_credit"], "Controlled Artist feat. Guest");
        let credited: Vec<_> = (shared["artists"].as_array().unwrap().iter())
            .map(|a| a["mbid"].clone())
            .collect();
        assert_eq!(credited, [ARTIST, GUEST]);
        assert_eq!(
            shown["album"]["art_url"],
            format!("/v1/releases/{release}/art")
        );
        seen.push(shared["track_id"].clone());
    }
    assert_eq!(seen, [format!("{EXPLICIT}/1.2"), format!("{CLEAN}/1.3")]);
}

fn at(disc: u32, track: u32, recording: &str) -> JobFile {
    let (.., isrc) = TRACKS.iter().find(|t| t.3 == recording).unwrap();
    JobFile {
        file_id: FileId::parse(&format!("{disc:02}-{track:02}-{recording}.flac")).unwrap(),
        isrc: Some(Isrc::parse(isrc).unwrap()),
        upc: None,
        disc_number: Some(disc),
        track_number: Some(track),
        duration_ms: Some(200_000),
        bytes: Some(1024),
        sha256: None,
    }
}

/// An independent original of each recording `release` lists is the
/// reference at its position.
fn originals(desk: &mut Desk, release: &str) {
    for (_, disc, track, recording, ..) in TRACKS.iter().filter(|t| t.0 == release) {
        let at = (
            u32::try_from(*disc).unwrap(),
            u32::try_from(*track).unwrap(),
        );
        let audio = super::fixtures::audio_of(recording);
        let approved = desk.ingest.approved.entry(release.into()).or_default();
        approved.push(super::placement::Reference {
            at,
            recording: id(recording),
            audio,
        });
    }
}

/// Each file made by [`at`] decodes to its recording's exact audio.
fn sounds(desk: &mut Desk, files: &[JobFile]) {
    for file in files {
        let name = file.file_id.as_str();
        let recording = name.rsplit('-').next().unwrap().trim_end_matches(".flac");
        let audio = super::fixtures::audio_of(recording);
        desk.ingest.decoded.insert(name.into(), audio);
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
async fn a_delivery_is_nominated_only_when_every_listed_position_arrives_once() {
    let mirror = PgMirror::new(catalogue().await);
    let check = async |release: &str, files: &[JobFile]| {
        mirror.album_files_match(release, files).await.unwrap()
    };

    assert_eq!(
        check(SINGLE, &[at(1, 1, "c01")]).await,
        whole(SINGLE, &[(1, 1)], true)
    );
    let ep = [at(1, 1, "c11"), at(1, 2, "c12"), at(1, 4, "c14")];
    assert_eq!(check(EP, &ep).await, None);

    // A recording repeated on both discs needs both discs.
    let two = [at(1, 1, "c21"), at(2, 1, "c21")];
    assert_eq!(
        check(TWO_DISCS, &two).await,
        whole(TWO_DISCS, &[(1, 1), (2, 1)], true)
    );
    assert_eq!(check(TWO_DISCS, &two[..1]).await, None);
    // The same recordings in the same order and year, split across discs
    // differently, are another release.
    let one = [at(1, 1, "c21"), at(1, 2, "c21")];
    let one_disc = whole(ONE_DISC, &[(1, 1), (1, 2)], false);
    assert_eq!(check(TWO_DISCS, &one).await, one_disc);
    assert_eq!(
        check(ONE_DISC, &two).await,
        whole(TWO_DISCS, &[(1, 1), (2, 1)], false)
    );

    // Two recordings titled "Intro", in place, swapped, or one in both places.
    // Codes that settle no edition leave the positions to nominate the files,
    // and only each file's samples can fill its position.
    let in_place = [at(1, 1, "c31"), at(2, 1, "c32")];
    let by_position = whole(SWAP, &[(1, 1), (2, 1)], true);
    assert_eq!(check(SWAP, &in_place).await, by_position);
    let swapped = [at(1, 1, "c32"), at(2, 1, "c31")];
    assert_eq!(check(SWAP, &swapped).await, by_position);
    let one_twice = [at(1, 1, "c32"), at(2, 1, "c32")];
    assert_eq!(check(SWAP, &one_twice).await, by_position);
    let mut uncoded = in_place.clone();
    uncoded[0].isrc = None;
    assert_eq!(check(SWAP, &uncoded).await, by_position);
    // A second file claiming a filled position leaves it unresolved.
    let mut twice = in_place.to_vec();
    let mut again = at(1, 1, "c31");
    again.file_id = FileId::parse("01-01-again.flac").unwrap();
    twice.push(again);
    assert_eq!(check(SWAP, &twice).await, None);

    // Each clean or explicit delivery is recognised as its own edition only.
    let explicit = [at(1, 1, "c41"), at(1, 2, "c43")];
    let clean = [at(1, 1, "c42"), at(1, 2, "c44"), at(1, 3, "c43")];
    let three = [(1, 1), (1, 2), (1, 3)];
    assert_eq!(check(CLEAN, &clean).await, whole(CLEAN, &three, true));
    assert_eq!(
        check(CLEAN, &explicit).await,
        whole(EXPLICIT, &[(1, 1), (1, 2)], false)
    );
    assert_eq!(check(EXPLICIT, &clean).await, whole(CLEAN, &three, false));
}

/// A delivered file with no code at all.
fn bare(disc: u32, track: u32) -> JobFile {
    let mut file = at(disc, track, "c01");
    file.file_id = FileId::parse(&format!("{disc:02}-{track:02}-bare.flac")).unwrap();
    file.isrc = None;
    file
}

#[tokio::test]
async fn a_code_naming_two_recordings_or_a_lookalike_title_only_nominates_by_position() {
    let mirror = PgMirror::new(catalogue().await);
    let check = async |release: &str, files: &[JobFile]| {
        mirror.album_files_match(release, files).await.unwrap()
    };
    let two = [(1, 1), (1, 2)];

    // The code both takes carry settles neither edition, in either direction,
    // so the requested release's positions nominate the files.
    let tied = [at(1, 1, "c51"), at(1, 2, "c53")];
    assert_eq!(check(TIE_CLEAN, &tied).await, whole(TIE_CLEAN, &two, true));
    assert_eq!(
        check(TIE_EXPLICIT, &tied).await,
        whole(TIE_EXPLICIT, &two, true)
    );
    // As does a code MusicBrainz also lists outside the release group.
    let alone = [at(1, 1, "c54")];
    assert_eq!(check(ALONE, &alone).await, whole(ALONE, &[(1, 1)], true));
    // The clean take's own code and the track both editions share settle it.
    let clean = [at(1, 1, "c52"), at(1, 2, "c53")];
    assert_eq!(check(TIE_CLEAN, &clean).await, whole(TIE_CLEAN, &two, true));
    assert_eq!(
        check(TIE_EXPLICIT, &clean).await,
        whole(TIE_CLEAN, &two, false)
    );

    // Without codes, positions nominate the files even when two recordings
    // could pass for each other by title and length; their samples decide.
    let three = [bare(1, 1), bare(1, 2), bare(2, 1)];
    let lookalikes = whole(LOOKALIKES, &[(1, 1), (1, 2), (2, 1)], true);
    assert_eq!(check(LOOKALIKES, &three).await, lookalikes);
    assert_eq!(
        check(REPEAT, &three).await,
        whole(REPEAT, &[(1, 1), (1, 2), (2, 1)], true)
    );
    assert_eq!(check(REPEAT, &three[..2]).await, None);
    // Also when another edition carries a different recording that could pass
    // for one of its tracks, such as the clean take of an explicit one.
    assert_eq!(check(PLAIN, &three[..2]).await, whole(PLAIN, &two, true));
    assert_eq!(
        check(PLAIN_CLEAN, &three[..2]).await,
        whole(PLAIN_CLEAN, &two, true)
    );
    assert_eq!(
        check(PLAIN_SOLO, &three[..1]).await,
        whole(PLAIN_SOLO, &[(1, 1)], true)
    );
}

/// A tick steps every due job in the database, so one desk works at a time.
static TURN: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// The real worker, job store and mirror, with Sonari and ingest faked.
struct Desk {
    _turn: MutexGuard<'static, ()>,
    settings: FulfilmentSettings,
    source: MemorySource,
    store: PgFulfilmentStore<Client>,
    mirror: PgMirror<Client>,
    ingest: FakeIngest,
}

impl Desk {
    async fn open() -> Self {
        Self {
            _turn: TURN.lock().await,
            // Earlier tests in this database may still hold source slots.
            settings: FulfilmentSettings {
                enabled: true,
                start_imports: true,
                max_simultaneous: u32::MAX,
                ..FulfilmentSettings::default()
            },
            source: MemorySource::default(),
            store: PgFulfilmentStore::new(super::postgres_tests::connect().await),
            mirror: PgMirror::new(super::postgres_tests::connect().await),
            ingest: FakeIngest::default(),
        }
    }
}

impl FulfilmentDeps for Desk {
    type Source = MemorySource;
    type Store = PgFulfilmentStore<Client>;
    type Mirror = PgMirror<Client>;
    type Ingest = FakeIngest;
    fn settings(&self) -> &FulfilmentSettings {
        &self.settings
    }
    fn source(&self) -> &MemorySource {
        &self.source
    }
    fn store(&self) -> &Self::Store {
        &self.store
    }
    fn mirror(&self) -> &Self::Mirror {
        &self.mirror
    }
    fn ingest(&self) -> &FakeIngest {
        &self.ingest
    }
    async fn delay(&self, _: u64) {
        std::future::pending().await
    }
}

/// Sonari's search finds each (disc, track, title, code) of `album`, named
/// `name`, by its code.
fn offer(source: &mut MemorySource, album: &str, name: &str, tracks: &[(u32, u32, &str, &str)]) {
    source.results.clear();
    for &(disc, no, title, isrc) in tracks {
        let track = SourceTrack {
            source_id: SourceId::parse(&format!("{album}-{disc}-{no}")).unwrap(),
            album_source_id: Some(SourceId::parse(album).unwrap()),
            isrc: Some(Isrc::parse(isrc).unwrap()),
            upc: None,
            artist: "Controlled Artist".into(),
            title: title.into(),
            album: Some(name.into()),
            disc_number: Some(disc),
            track_number: Some(no),
            duration_ms: Some(200_000),
        };
        source.results.entry(isrc.into()).or_default().push(track);
    }
}

/// Sonari finishes the album fetch it started for `request` with `files`, and
/// names the album it fetched.
fn deliver(source: &MemorySource, request: &str, files: &[JobFile]) -> String {
    let mut jobs = source.jobs.borrow_mut();
    let job = jobs.get_mut(&format!("sj-{request}")).unwrap();
    job.state = JobState::Completed {
        files: files.to_vec(),
    };
    job.source_id.to_string()
}

/// What listeners can play: `prior` plus everything this desk published.
fn playable(desk: &Desk, prior: &[(&str, i16, i16)]) -> Playable {
    let mut at = prior.to_vec();
    for file in desk.ingest.submitted.borrow().iter() {
        let release = TRACKS
            .iter()
            .find(|t| Some(t.0) == file.release_mbid.as_deref());
        let (disc, track) = (file.file.disc_number, file.file.track_number);
        let slot = |n: Option<u32>| n.and_then(|n| i16::try_from(n).ok()).unwrap();
        at.push((release.unwrap().0, slot(disc), slot(track)));
    }
    published(&at)
}

#[tokio::test]
async fn a_tied_code_leaves_the_request_waiting_and_a_clean_delivery_completes_it_once() {
    let db = catalogue().await;
    let (album, word) = ("c1-clean-album", "c1-explicit-word");
    db.batch_execute(&format!(
        "INSERT INTO users (id, email, created_at) VALUES ('c1-member', 'c1@example.test', 1);
         INSERT INTO track_requests (id, target_kind, target_mbid, title, status, created_at)
           VALUES ('{album}', 'release', '{TIE_CLEAN}', 'Tied', 'open', 1),
                  ('{word}', 'recording', '{}', 'Word', 'open', 1);
         INSERT INTO track_request_supporters (request_id, user_id, requested_at)
           VALUES ('{album}', 'c1-member', 1), ('{word}', 'c1-member', 1);",
        id("c51"),
    ))
    .await
    .unwrap();
    let mut desk = Desk::open().await;
    originals(&mut desk, TIE_CLEAN);
    // The explicit edition already plays from an earlier upload.
    let prior = [(TIE_EXPLICIT, 1, 1), (TIE_EXPLICIT, 1, 2)];
    let earlier = ["c1-earlier:01-01-c51.flac", "c1-earlier:01-02-c53.flac"].map(String::from);
    desk.ingest.released.borrow_mut().extend(earlier.clone());
    let stage = async |request: &str| {
        let states = member_job_states_on(&db, "c1-member").await.unwrap();
        let status = "SELECT status FROM track_requests WHERE id = $1";
        let status: String = db.query_one(status, &[&request]).await.unwrap().get(0);
        member_stage(&status, states.get(request).map(String::as_str))
    };
    let tick = async |desk: &Desk, now: i64| {
        run_tick(desk, now).await.unwrap();
    };

    // Sonari carries the explicit album, tagged with the code both takes carry.
    let explicit = [
        (1, 1, "Word", "QZC1C2400051"),
        (1, 2, "Shared", "QZC1C2400053"),
    ];
    offer(&mut desk.source, "alb-explicit", "Tied", &explicit);
    let t0 = 1_000_000;
    let targets = [
        (album, TargetKind::Release, TIE_CLEAN.to_owned()),
        (word, TargetKind::Recording, id("c51")),
    ];
    for (request, kind, mbid) in targets {
        let target = Target { kind, mbid };
        let queued = enqueue_request(&desk, request, target, Requester::SuperAdmin, t0).await;
        assert_eq!(queued, Ok(EnqueueOutcome::Queued));
    }
    tick(&desk, t0).await;
    let tied = [at(1, 1, "c51"), at(1, 2, "c53")];
    sounds(&mut desk, &tied);
    for request in [album, word] {
        assert_eq!(deliver(&desk.source, request, &tied), "alb-explicit");
    }
    for step in 1..=4 {
        tick(&desk, t0 + step * POLL_SECS).await;
    }

    // Publication: the explicit take's samples are not the clean reference, so
    // nothing was published or released.
    assert!(desk.ingest.submitted.borrow().is_empty());
    assert_eq!(*desk.ingest.released.borrow(), earlier);
    // The requests stay open and read as waiting for the source.
    for request in [album, word] {
        let job = desk.store.get(request).await.unwrap().unwrap();
        let reason = NOT_ON_SOURCE.to_owned();
        assert_eq!(job.state, State::Failed { reason });
        assert_eq!(stage(request).await, "queued");
    }
    // Listeners: the clean page gains nothing, the explicit page keeps playing.
    let now_playable = playable(&desk, &prior);
    let clean_list = listed(&db, TIE_CLEAN).await;
    let every: Vec<_> = (clean_list.iter())
        .map(|t| (t.disc, t.number, t.mbid.clone()))
        .collect();
    assert_eq!(
        gaps(&db, TIE_CLEAN, &clean_list, &now_playable).await,
        every
    );
    let explicit_list = listed(&db, TIE_EXPLICIT).await;
    assert!(gaps(&db, TIE_EXPLICIT, &explicit_list, &now_playable)
        .await
        .is_empty());

    // A week on, Sonari carries the clean album under the clean take's own code.
    let clean = [
        (1, 1, "Word", "QZC1C2400052"),
        (1, 2, "Shared", "QZC1C2400053"),
    ];
    offer(&mut desk.source, "alb-clean", "Tied", &clean);
    desk.source.jobs.borrow_mut().clear();
    let t1 = t0 + 8 * 86_400;
    tick(&desk, t1).await;
    let clean = [at(1, 1, "c52"), at(1, 2, "c53")];
    sounds(&mut desk, &clean);
    assert_eq!(deliver(&desk.source, album, &clean), "alb-clean");
    assert_eq!(desk.source.jobs.borrow().len(), 1);
    for step in 1..=4 {
        tick(&desk, t1 + step * POLL_SECS).await;
    }

    // Publication: both clean positions, published and released once.
    let sent: Vec<_> = (desk.ingest.submitted.borrow().iter())
        .map(|f| (f.release_mbid.clone().unwrap(), f.file.file_id.clone()))
        .collect();
    let file = |name: &str| (TIE_CLEAN.to_owned(), name.to_owned());
    assert_eq!(sent, [file("01-01-c52.flac"), file("01-02-c53.flac")]);
    let mut released = earlier.to_vec();
    released.extend([
        format!("{album}:01-01-c52.flac"),
        format!("{album}:01-02-c53.flac"),
    ]);
    assert_eq!(*desk.ingest.released.borrow(), released);
    // The request completes once, with one notice; the explicit take still waits.
    assert_eq!(stage(album).await, "ready");
    assert_eq!(stage(word).await, "queued");
    let notices = "SELECT count(*) FROM track_request_notices WHERE request_id = $1";
    let notices: i64 = db.query_one(notices, &[&album]).await.unwrap().get(0);
    assert_eq!(notices, 1);
    // Listeners: both editions now play in full.
    let now_playable = playable(&desk, &prior);
    assert!(gaps(&db, TIE_CLEAN, &clean_list, &now_playable)
        .await
        .is_empty());
    assert!(gaps(&db, TIE_EXPLICIT, &explicit_list, &now_playable)
        .await
        .is_empty());
}

#[tokio::test]
async fn a_release_request_never_completes_from_another_layout_and_a_retry_completes_it_once() {
    let mut db = catalogue().await;
    let (request, owner) = ("c1-two-discs", "c1-owner");
    db.batch_execute(&format!(
        "INSERT INTO users (id, email, created_at, role)
           VALUES ('{owner}', 'c1-owner@example.test', 1, 'admin');
         INSERT INTO track_requests (id, target_kind, target_mbid, title, status, created_at)
           VALUES ('{request}', 'release', '{TWO_DISCS}', 'Layouts', 'open', 1);
         INSERT INTO track_request_supporters (request_id, user_id, requested_at)
           VALUES ('{request}', '{owner}', 1);"
    ))
    .await
    .unwrap();
    let mut desk = Desk::open().await;
    originals(&mut desk, TWO_DISCS);
    // The one-disc release already plays from an earlier upload.
    let earlier = ["c1-one-disc:01-01-c21.flac", "c1-one-disc:01-02-c21.flac"].map(String::from);
    desk.ingest.released.borrow_mut().extend(earlier.clone());
    let status = async |db: &tokio_postgres::Client| -> String {
        let sql = "SELECT status FROM track_requests WHERE id = $1";
        db.query_one(sql, &[&request]).await.unwrap().get(0)
    };
    let tick = async |desk: &Desk, now: i64| {
        run_tick(desk, now).await.unwrap();
    };

    // Sonari carries the same recordings on one disc only.
    let intro = "QZC1C2000021";
    let one_disc = [(1, 1, "Intro", intro), (1, 2, "Intro", intro)];
    offer(&mut desk.source, "alb-one-disc", "Layouts", &one_disc);
    let t0 = 2_000_000;
    let target = Target {
        kind: TargetKind::Release,
        mbid: TWO_DISCS.to_owned(),
    };
    let queued = enqueue_request(&desk, request, target, Requester::SuperAdmin, t0).await;
    assert_eq!(queued, Ok(EnqueueOutcome::Queued));
    tick(&desk, t0).await;
    let one = [at(1, 1, "c21"), at(1, 2, "c21")];
    assert_eq!(deliver(&desk.source, request, &one), "alb-one-disc");
    for step in 1..=4 {
        tick(&desk, t0 + step * POLL_SECS).await;
    }

    // Nothing is checked or published, the one-disc release keeps playing, and
    // the request stays open for the owner to retry.
    assert!(desk.ingest.checked.borrow().is_empty());
    assert!(desk.ingest.submitted.borrow().is_empty());
    assert_eq!(*desk.ingest.released.borrow(), earlier);
    let job = desk.store.get(request).await.unwrap().unwrap();
    let reason = "album_tracklist_mismatch".to_owned();
    assert_eq!(job.state, State::Failed { reason });
    assert_eq!(status(&db).await, "open");

    // Later Sonari carries the two-disc album, and the owner retries.
    let two_discs = [(1, 1, "Intro", intro), (2, 1, "Intro", intro)];
    offer(&mut desk.source, "alb-two-discs", "Layouts", &two_discs);
    desk.source.jobs.borrow_mut().clear();
    let t1 = t0 + 86_400;
    let retried = super::retry_owner_request(&mut db, owner, request, job.version, t1 as u64).await;
    assert!(retried.unwrap());
    tick(&desk, t1).await;
    let two = [at(1, 1, "c21"), at(2, 1, "c21")];
    sounds(&mut desk, &two);
    assert_eq!(deliver(&desk.source, request, &two), "alb-two-discs");
    for step in 1..=6 {
        tick(&desk, t1 + step * POLL_SECS).await;
    }

    // Both two-disc positions publish under the two-disc release and release
    // once, beside the one-disc copies; the request completes with one notice.
    let sent: Vec<_> = (desk.ingest.submitted.borrow().iter())
        .map(|f| (f.release_mbid.clone().unwrap(), f.file.file_id.clone()))
        .collect();
    let file = |name: &str| (TWO_DISCS.to_owned(), name.to_owned());
    assert_eq!(sent, [file("01-01-c21.flac"), file("02-01-c21.flac")]);
    let mut released = earlier.to_vec();
    released.extend([
        format!("{request}:01-01-c21.flac"),
        format!("{request}:02-01-c21.flac"),
    ]);
    assert_eq!(*desk.ingest.released.borrow(), released);
    assert_eq!(status(&db).await, "fulfilled");
    let notices = "SELECT count(*) FROM track_request_notices WHERE request_id = $1";
    let notices: i64 = db.query_one(notices, &[&request]).await.unwrap().get(0);
    assert_eq!(notices, 1);
}

/// Sonari lists the album `name` by name alone, with neither codes nor
/// lengths, so matching leaves the choice of source to the owner.
fn list_by_name(source: &mut MemorySource, album: &str, name: &str, titles: &[(u32, u32, &str)]) {
    source.results.clear();
    for &(disc, no, title) in titles {
        let track = SourceTrack {
            source_id: SourceId::parse(&format!("{album}-{disc}-{no}")).unwrap(),
            album_source_id: Some(SourceId::parse(album).unwrap()),
            isrc: None,
            upc: None,
            artist: "Controlled Artist".into(),
            title: title.into(),
            album: Some(name.into()),
            disc_number: Some(disc),
            track_number: Some(no),
            duration_ms: None,
        };
        let key = format!("Controlled Artist/{name}");
        source.results.entry(key).or_default().push(track);
    }
}

fn decoded(n: u8) -> Decoded {
    Decoded {
        sha256: [n; 32],
        sample_rate: 44_100,
        bits_per_sample: 16,
        channels: 2,
        channel_mask: None,
        samples: 8_820_000,
    }
}

/// A file Sonari names `name`, with `code` if any, whose FLAC says it is
/// `title` and lasts `ms`.
fn said(
    desk: &mut Desk,
    (disc, track): (u32, u32),
    name: &str,
    code: Option<&str>,
    (title, ms): (Option<&str>, u32),
) -> JobFile {
    let mut file = bare(disc, track);
    file.file_id = FileId::parse(name).unwrap();
    file.isrc = code.map(|c| Isrc::parse(c).unwrap());
    let heard = HeardTrack {
        title: title.map(str::to_owned),
        length_ms: Some(ms),
    };
    desk.ingest.heard.insert(name.to_owned(), heard);
    file
}

#[tokio::test]
async fn an_approved_source_publishes_a_release_without_codes_only_from_files_that_prove_each_track(
) {
    let mut db = catalogue().await;
    let (request, owner) = ("c1-pair", "c1-pair-owner");
    db.batch_execute(&format!(
        "INSERT INTO users (id, email, created_at, role)
           VALUES ('{owner}', 'c1-pair-owner@example.test', 1, 'admin');
         INSERT INTO track_requests (id, target_kind, target_mbid, title, status, created_at)
           VALUES ('{request}', 'release', '{PAIR}', 'Pair', 'open', 1);
         INSERT INTO track_request_supporters (request_id, user_id, requested_at)
           VALUES ('{request}', '{owner}', 1);"
    ))
    .await
    .unwrap();
    let mut desk = Desk::open().await;
    // The single already plays from an earlier upload.
    let earlier = ["c1-earlier:01-01-c01.flac".to_owned()];
    desk.ingest.released.borrow_mut().extend(earlier.clone());
    let tick = async |desk: &Desk, now: i64| {
        run_tick(desk, now).await.unwrap();
    };
    let status = async |db: &tokio_postgres::Client| -> String {
        let sql = "SELECT status FROM track_requests WHERE id = $1";
        db.query_one(sql, &[&request]).await.unwrap().get(0)
    };
    // The owner approves the first source the review lists; Sonari delivers
    // `files` from that album.
    let approve_and_deliver = async |desk: &Desk, files: &[JobFile], now: i64| {
        let job = desk.store.get(request).await.unwrap().unwrap();
        let State::NeedsReview { candidates, .. } = &job.state else {
            panic!("{:?}", job.state)
        };
        let source_id = candidates[0].source_id.to_string();
        let decision = ReviewDecision::Approve { source_id };
        let decided = review(desk, request, decision, job.version, now).await;
        assert_eq!(decided, Ok(ReviewOutcome::Applied));
        tick(desk, now).await;
        assert_eq!(deliver(&desk.source, request, files), "alb-pair");
        for step in 1..=6 {
            tick(desk, now + step * POLL_SECS).await;
        }
        desk.store.get(request).await.unwrap().unwrap()
    };
    let retry = async |db: &mut tokio_postgres::Client, desk: &Desk, version: u64, now: i64| {
        desk.source.jobs.borrow_mut().clear();
        let retried = super::retry_owner_request(db, owner, request, version, now as u64).await;
        assert!(retried.unwrap());
        tick(desk, now).await;
    };
    let mismatch = State::Failed {
        reason: "album_tracklist_mismatch".into(),
    };
    let waits = State::Failed {
        reason: NOT_ON_SOURCE.into(),
    };

    // Two recordings of exactly the same length, listed without codes or lengths.
    list_by_name(
        &mut desk.source,
        "alb-pair",
        "Pair",
        &[(1, 1, "Dawn"), (1, 2, "Dusk")],
    );
    let t0 = 4_000_000;
    let target = Target {
        kind: TargetKind::Release,
        mbid: PAIR.to_owned(),
    };
    let queued = enqueue_request(&desk, request, target, Requester::SuperAdmin, t0).await;
    assert_eq!(queued, Ok(EnqueueOutcome::Queued));
    tick(&desk, t0).await;

    // Dusk's audio at 1-1 and Dawn's at 1-2: the positions and lengths fit.
    let swapped = [
        said(
            &mut desk,
            (1, 1),
            "a-01-01.flac",
            None,
            (Some("Dusk"), 200_000),
        ),
        said(
            &mut desk,
            (1, 2),
            "a-01-02.flac",
            None,
            (Some("Dawn"), 200_000),
        ),
    ];
    let job = approve_and_deliver(&desk, &swapped, t0 + 10).await;
    assert_eq!(job.state, mismatch);

    // Codes MusicBrainz has never seen, and another recording of Dusk's length.
    retry(&mut db, &desk, job.version, t0 + 1_000).await;
    let unknown = [
        said(
            &mut desk,
            (1, 1),
            "b-01-01.flac",
            Some("QZZZZ2100081"),
            (Some("Dawn"), 200_000),
        ),
        said(
            &mut desk,
            (1, 2),
            "b-01-02.flac",
            Some("QZZZZ2100082"),
            (Some("Noon"), 200_000),
        ),
    ];
    let job = approve_and_deliver(&desk, &unknown, t0 + 1_010).await;
    assert_eq!(job.state, mismatch);

    // Files that do not say what they are leave the request waiting.
    retry(&mut db, &desk, job.version, t0 + 2_000).await;
    let untitled = [
        said(&mut desk, (1, 1), "c-01-01.flac", None, (None, 200_000)),
        said(&mut desk, (1, 2), "c-01-02.flac", None, (None, 200_000)),
    ];
    let job = approve_and_deliver(&desk, &untitled, t0 + 2_010).await;
    assert_eq!(job.state, waits);

    // A code MusicBrainz lists on the single "One" only nominates the file.
    retry(&mut db, &desk, job.version, t0 + 3_000).await;
    let listed = [
        said(
            &mut desk,
            (1, 1),
            "d-01-01.flac",
            Some("QZC1C2400001"),
            (Some("Dawn"), 200_000),
        ),
        said(
            &mut desk,
            (1, 2),
            "d-01-02.flac",
            None,
            (Some("Dusk"), 200_000),
        ),
    ];
    let job = approve_and_deliver(&desk, &listed, t0 + 3_010).await;
    assert_eq!(job.state, waits);

    // Nothing so far was published or released, the single keeps playing, and
    // the request stays open.
    assert!(desk.ingest.submitted.borrow().is_empty());
    assert_eq!(*desk.ingest.released.borrow(), earlier);
    assert_eq!(status(&db).await, "open");

    // Titles and lengths that fit, with samples nothing approved, only nominate
    // the files: tags and lengths can be copied.
    retry(&mut db, &desk, job.version, t0 + 4_000).await;
    let (dawn, dusk) = (decoded(1), decoded(2));
    let fitting = [
        said(
            &mut desk,
            (1, 1),
            "e-01-01.flac",
            None,
            (Some("Dawn"), 201_500),
        ),
        said(
            &mut desk,
            (1, 2),
            "e-01-02.flac",
            None,
            (Some("dusk"), 198_600),
        ),
    ];
    desk.ingest.decoded.insert("e-01-01.flac".into(), dawn);
    desk.ingest.decoded.insert("e-01-02.flac".into(), dusk);
    let job = approve_and_deliver(&desk, &fitting, t0 + 4_010).await;
    assert_eq!(job.state, waits);
    assert!(desk.ingest.submitted.borrow().is_empty());

    // Once each position's audio is approved, files carrying exactly that
    // audio prove both tracks.
    desk.ingest.approved.insert(
        PAIR.into(),
        vec![
            super::placement::Reference {
                at: (1, 1),
                recording: id("c81"),
                audio: dawn,
            },
            super::placement::Reference {
                at: (1, 2),
                recording: id("c82"),
                audio: dusk,
            },
        ],
    );
    retry(&mut db, &desk, job.version, t0 + 5_000).await;
    let proven = [
        said(&mut desk, (1, 1), "f-01-01.flac", None, (None, 201_500)),
        said(&mut desk, (1, 2), "f-01-02.flac", None, (None, 198_600)),
    ];
    desk.ingest.decoded.insert("f-01-01.flac".into(), dawn);
    desk.ingest.decoded.insert("f-01-02.flac".into(), dusk);
    let job = approve_and_deliver(&desk, &proven, t0 + 5_010).await;
    assert_eq!(job.state, State::Playable);
    let sent: Vec<_> = (desk.ingest.submitted.borrow().iter())
        .map(|f| (f.release_mbid.clone().unwrap(), f.file.file_id.clone()))
        .collect();
    let file = |name: &str| (PAIR.to_owned(), name.to_owned());
    assert_eq!(sent, [file("f-01-01.flac"), file("f-01-02.flac")]);
    let mut released = earlier.to_vec();
    released.extend([
        format!("{request}:f-01-01.flac"),
        format!("{request}:f-01-02.flac"),
    ]);
    assert_eq!(*desk.ingest.released.borrow(), released);
    assert_eq!(status(&db).await, "fulfilled");
    let notices = "SELECT count(*) FROM track_request_notices WHERE request_id = $1";
    let notices: i64 = db.query_one(notices, &[&request]).await.unwrap().get(0);
    assert_eq!(notices, 1);
}

/// The mirror at checkpoint 7, whose writer last confirmed the printed titles at `confirmed`.
async fn mirror_confirmed(confirmed: Option<i64>) -> PgMirror<Client> {
    let client = super::postgres_tests::connect().await;
    let confirmed = confirmed.map_or("NULL".into(), |n| n.to_string());
    client
        .batch_execute(&format!(
            "CREATE TEMP TABLE mb_cc0_refresh_state
               (singleton boolean, sequence bigint, titles_sequence bigint);
             INSERT INTO mb_cc0_refresh_state VALUES (true, 7, {confirmed});"
        ))
        .await
        .unwrap();
    PgMirror::new(client)
}

#[tokio::test]
async fn files_tagged_with_an_editions_printed_titles_complete_it_once_while_the_mirror_confirms_them(
) {
    let mut db = catalogue().await;
    let (request, owner) = ("c1-printed", "c1-printed-owner");
    db.batch_execute(&format!(
        "INSERT INTO users (id, email, created_at, role)
           VALUES ('{owner}', 'c1-printed-owner@example.test', 1, 'admin');
         INSERT INTO track_requests (id, target_kind, target_mbid, title, status, created_at)
           VALUES ('{request}', 'release', '{PRINTED}', 'Ledger', 'open', 1);
         INSERT INTO track_request_supporters (request_id, user_id, requested_at)
           VALUES ('{request}', '{owner}', 1);"
    ))
    .await
    .unwrap();
    let mut desk = Desk::open().await;
    originals(&mut desk, PRINTED);
    let (harbour, lantern) = ("QZC1C2300057", "QZC1C2300058");
    let offered = [
        (1, 1, "Harbour", harbour),
        (1, 2, "Lantern", lantern),
        (2, 1, "Harbour", harbour),
    ];
    offer(&mut desk.source, "alb-printed", "Ledger", &offered);
    let t0 = 6_000_000;
    let target = Target {
        kind: TargetKind::Release,
        mbid: PRINTED.to_owned(),
    };
    let queued = enqueue_request(&desk, request, target, Requester::SuperAdmin, t0).await;
    assert_eq!(queued, Ok(EnqueueOutcome::Queued));
    // Every file carries its position's approved audio, so only its title can refuse it.
    let attempt = async |desk: &mut Desk, run: i64, titles: [&str; 3]| {
        let files = [("c57", harbour), ("c58", lantern), ("c57", harbour)];
        let files: Vec<_> = (files.into_iter().zip(offered).zip(titles))
            .map(|(((recording, code), (disc, track, ..)), title)| {
                let name = format!("{run}-{disc}-{track}-{recording}.flac");
                said(
                    desk,
                    (disc, track),
                    &name,
                    Some(code),
                    (Some(title), 200_000),
                )
            })
            .collect();
        sounds(desk, &files);
        let now = t0 + run * 1_000;
        run_tick(desk, now).await.unwrap();
        assert_eq!(deliver(&desk.source, request, &files), "alb-printed");
        for step in 1..=6 {
            run_tick(desk, now + step * POLL_SECS).await.unwrap();
        }
        desk.store.get(request).await.unwrap().unwrap()
    };

    let printed = PRINTED_TITLES.map(|(.., title)| title);
    let refused = [
        // The checkpoint moved on without the titles, or never had them.
        (Some(6), printed),
        (None, printed),
        // Another position's printed title, and one the edition does not print.
        (Some(7), ["Harbour", "Night Ledger", "Night Ledger"]),
        (Some(7), ["Harbour", "Day Ledger", "Harbour Return"]),
    ];
    let mut run = 0;
    for (confirmed, titles) in refused {
        desk.mirror = mirror_confirmed(confirmed).await;
        let job = attempt(&mut desk, run, titles).await;
        let reason = "album_tracklist_mismatch".to_owned();
        assert_eq!(
            job.state,
            State::Failed { reason },
            "{confirmed:?} {titles:?}"
        );
        assert!(desk.ingest.submitted.borrow().is_empty());
        run += 1;
        desk.source.jobs.borrow_mut().clear();
        let now = (t0 + run * 1_000) as u64;
        let retried = super::retry_owner_request(&mut db, owner, request, job.version, now).await;
        assert!(retried.unwrap());
    }

    desk.mirror = mirror_confirmed(Some(7)).await;
    let job = attempt(&mut desk, run, printed).await;
    assert_eq!(job.state, State::Playable);
    let sent: Vec<_> = (desk.ingest.submitted.borrow().iter())
        .map(|f| {
            let at = (f.file.disc_number.unwrap(), f.file.track_number.unwrap());
            (f.release_mbid.clone().unwrap(), at)
        })
        .collect();
    let on = |at| (PRINTED.to_owned(), at);
    assert_eq!(sent, [on((1, 1)), on((1, 2)), on((2, 1))]);
    let outcome =
        "SELECT r.status, (SELECT count(*) FROM track_request_notices n WHERE n.request_id = r.id)
       FROM track_requests r WHERE r.id = $1";
    let outcome = db.query_one(outcome, &[&request]).await.unwrap();
    assert_eq!((outcome.get(0), outcome.get(1)), ("fulfilled", 1_i64));
}
