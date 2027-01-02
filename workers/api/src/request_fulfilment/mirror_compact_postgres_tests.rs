//! Request fulfilment over both mirror layouts, read from one packed synthetic mirror
//! (`tests/fixtures/compact_fulfilment_parity.sql`).

use nntune_music_source::{
    Isrc, JobFile, JobState, MatchBasis, MatchOutcome, ReviewReason, SourceId, SourceTrack, Upc,
};
use tokio_postgres::{config::Host, Client, Config, NoTls};

use super::fixtures::track;
use super::memory::{FakeIngest, MemorySource, MemoryStore};
use super::worker_tests::file;
use super::*;
use crate::postgres::PgClient;

type Mirrored = PgMirror<PgClient>;

struct Deps {
    settings: FulfilmentSettings,
    source: MemorySource,
    store: MemoryStore,
    mirror: Mirrored,
    ingest: FakeIngest,
}

impl FulfilmentDeps for Deps {
    type Source = MemorySource;
    type Store = MemoryStore;
    type Mirror = Mirrored;
    type Ingest = FakeIngest;
    fn settings(&self) -> &FulfilmentSettings {
        &self.settings
    }
    fn source(&self) -> &MemorySource {
        &self.source
    }
    fn store(&self) -> &MemoryStore {
        &self.store
    }
    fn mirror(&self) -> &Mirrored {
        &self.mirror
    }
    fn ingest(&self) -> &FakeIngest {
        &self.ingest
    }
    async fn delay(&self, _: u64) {
        std::future::pending().await
    }
}

async fn connect(setup: &str) -> Client {
    let url = std::env::var("NNTUNE_TEST_COMPACT_FULFILMENT_DATABASE_URL")
        .expect("prepare_migrated_stores.sh builds the packed mirror");
    let config: Config = url.parse().unwrap();
    assert_eq!(config.get_dbname(), Some("ts-nntunev2-fulfil-db"));
    assert!(config.get_hostaddrs().is_empty());
    assert!(matches!(config.get_hosts(), [Host::Tcp(host)] if host == "127.0.0.1"));
    let (client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    client.batch_execute(setup).await.unwrap();
    client
}

async fn mirror() -> Mirrored {
    let client = PgClient::new(connect("SET ROLE fulfilment_reader").await);
    PgMirror::new(client.with_mirror_layout().await.unwrap())
}

fn id(kind: char, n: u32) -> String {
    format!("{kind}0000000-0000-4000-8000-{n:012}")
}

fn release(n: u32) -> Target {
    Target {
        kind: TargetKind::Release,
        mbid: id('e', n),
    }
}

fn recording(n: u32) -> Target {
    Target {
        kind: TargetKind::Recording,
        mbid: id('c', n),
    }
}

fn code(n: u32) -> Isrc {
    Isrc::parse(&format!("GBFIX{n:07}")).unwrap()
}

fn ean(n: u32) -> String {
    format!("0602577{n:06}")
}

/// Fixture recording `isrc` as the source lists it on an album called "Night Drive".
fn song(isrc: u32, (disc, no): (u32, u32), ms: u32) -> SourceTrack {
    SourceTrack {
        isrc: Some(code(isrc)),
        artist: "Fixture Band".into(),
        album: Some("Night Drive".into()),
        disc_number: Some(disc),
        duration_ms: Some(ms),
        ..track(&format!("s-{isrc}"), no)
    }
}

fn on(upc: u32, track: SourceTrack) -> SourceTrack {
    SourceTrack {
        upc: Some(Upc::parse(&ean(upc)).unwrap()),
        ..track
    }
}

fn named(artist: &str, title: &str, ms: u32) -> SourceTrack {
    SourceTrack {
        isrc: None,
        artist: artist.into(),
        title: title.into(),
        ..song(1, (1, 1), ms)
    }
}

fn job_file(isrc: Option<u32>, (disc, no): (u32, u32)) -> JobFile {
    JobFile {
        isrc: isrc.map(code),
        disc_number: Some(disc),
        ..file(&format!("f-{disc}-{no}"), no)
    }
}

const ALBUM: [(u32, (u32, u32), u32); 4] = [
    (1, (1, 1), 60_000),
    (2, (1, 2), 200_000),
    (3, (2, 1), 200_500),
    (4, (2, 2), 90_000),
];

/// Release 7 has no ISRC, so only its positions tell its two songs called "Skit" apart.
const BARE: [(u32, (u32, u32), &str, u32); 4] = [
    (11, (1, 1), "Skit", 10_000),
    (12, (1, 2), "Skit", 20_000),
    (13, (1, 3), "End", 30_000),
    (20, (2, 1), "Coda", 40_000),
];

fn album_files() -> Vec<JobFile> {
    ALBUM.map(|(n, at, _)| job_file(Some(n), at)).to_vec()
}

fn swapped_files() -> Vec<JobFile> {
    let mut files = album_files();
    (files[0].isrc, files[1].isrc) = (Some(code(2)), Some(code(1)));
    files
}

fn samples(recording: u8) -> super::import::Decoded {
    super::import::Decoded {
        sha256: [recording; 32],
        sample_rate: 44_100,
        bits_per_sample: 16,
        channels: 2,
        channel_mask: None,
        samples: 8_820_000,
    }
}

/// Runs one request with a single search answer and the original album fixtures.
async fn request(
    mirror: Mirrored,
    target: Target,
    answer: (String, Vec<SourceTrack>),
    files: Vec<JobFile>,
) -> (State, Vec<PulledFile>) {
    let files = files
        .into_iter()
        .map(|file| {
            let at = file.disc_number.zip(file.track_number).unwrap();
            let recording = if let Some(isrc) = &file.isrc {
                isrc.as_str()[5..].parse().unwrap()
            } else {
                BARE.iter().find(|(_, slot, ..)| *slot == at).unwrap().0 as u8
            };
            (file, recording)
        })
        .collect();
    request_from(mirror, target, vec![answer], files).await
}

async fn request_from(
    mirror: Mirrored,
    target: Target,
    answers: Vec<(String, Vec<SourceTrack>)>,
    files: Vec<(JobFile, u8)>,
) -> (State, Vec<PulledFile>) {
    let mut deps = Deps {
        settings: FulfilmentSettings {
            enabled: true,
            start_imports: true,
            ..FulfilmentSettings::default()
        },
        source: MemorySource::default(),
        store: MemoryStore::default(),
        mirror,
        ingest: FakeIngest::default(),
    };
    deps.source.results.extend(answers);
    let queued = enqueue_request(&deps, "r1", target, Requester::SuperAdmin, 0).await;
    assert_eq!(queued, Ok(EnqueueOutcome::Queued));
    run_tick(&deps, 0).await.unwrap();
    for release_no in [1, 5, 6, 7, 13, 14] {
        let target = release(release_no);
        let listed = deps.mirror.tracklist(&target).await.unwrap().unwrap();
        let approved: Vec<_> = listed
            .tracks
            .into_iter()
            .map(|t| super::placement::Reference {
                at: (t.medium_no, t.track_no),
                audio: samples(t.recording_mbid[24..].parse().unwrap()),
                recording: t.recording_mbid,
            })
            .collect();
        deps.ingest.approved.insert(target.mbid, approved);
    }
    for (file, recording) in &files {
        deps.ingest
            .decoded
            .insert(file.file_id.as_str().into(), samples(*recording));
    }
    if let Some(job) = deps.source.jobs.borrow_mut().get_mut("sj-r1") {
        job.state = JobState::Completed {
            files: files.into_iter().map(|(file, _)| file).collect(),
        };
    }
    for tick in 1..=12 {
        run_tick(&deps, tick * POLL_SECS).await.unwrap();
    }
    let state = deps.store.job("r1").unwrap().state;
    (state, deps.ingest.submitted.into_inner())
}

type Tags = (String, String, i32, i32, String, String, String);

async fn tags(mirror: &Mirrored, pulled: &PulledFile) -> Result<Tags, HandoffError> {
    let row = mirror
        .occurrence(SinkFile {
            request_id: &pulled.request_id,
            file: &pulled.file,
            release_mbid: pulled.release_mbid.as_deref(),
        })
        .await?;
    Ok((
        row.get(0),
        row.get(1),
        row.get(2),
        row.get(3),
        row.get(4),
        row.get(5),
        row.get(6),
    ))
}

/// The chosen edition and recording reach ingest with their own disc, position and credit.
async fn requests_keep_their_edition() {
    let listed = || ALBUM.map(|(n, at, ms)| on(1, song(n, at, ms))).to_vec();
    let answer = (ean(1), listed());
    let (state, pulled) = request(mirror().await, release(1), answer, album_files()).await;
    assert_eq!(state, State::Playable);
    let mirror_now = mirror().await;
    let mut ingested = Vec::new();
    for file in &pulled {
        ingested.push(tags(&mirror_now, file).await.unwrap());
    }
    let placed = |recording, disc, track, title: &str| {
        let (artist, album) = ("Fixture Band".to_string(), "Night Drive".to_string());
        let ids = (id('e', 1), id('c', recording));
        (ids.0, ids.1, disc, track, title.into(), artist, album)
    };
    assert_eq!(
        ingested,
        [
            placed(1, 1, 1, "Intro"),
            placed(2, 1, 2, "Song"),
            placed(3, 2, 1, "Song"),
            placed(4, 2, 2, "Outro"),
        ]
    );

    let mismatch = State::Failed {
        reason: "album_tracklist_mismatch".into(),
    };
    for (files, expected) in [
        (swapped_files(), mismatch),
        (
            album_files()[..3].to_vec(),
            State::Failed {
                reason: super::transitions::NOT_ON_SOURCE.into(),
            },
        ),
    ] {
        let answer = (ean(1), listed());
        let (state, pulled) = request(mirror().await, release(1), answer, files).await;
        assert_eq!((state, pulled.len()), (expected, 0));
    }

    let mut contradicted = pulled[0].clone();
    contradicted.file.isrc = Some(code(2).to_string());
    let refused = tags(&mirror_now, &contradicted).await.unwrap_err();
    assert_eq!(refused.code, "fulfilment_occurrence_unconfirmed");

    let bare = BARE.map(|(_, (disc, no), title, ms)| {
        let mut track = on(7, named("Bare Duo", title, ms));
        track.source_id = SourceId::parse(&format!("s-{disc}-{no}")).unwrap();
        (track.disc_number, track.track_number) = (Some(disc), Some(no));
        track
    });
    let answer = ("Bare Duo/Bare".to_owned(), bare.to_vec());
    let files = BARE.map(|(_, at, ..)| job_file(None, at)).to_vec();
    let (state, pulled) = request(mirror().await, release(7), answer, files).await;
    assert_eq!((state, pulled.len()), (State::Playable, 4));
    for (file, (n, (disc, no), title, _)) in pulled.iter().zip(BARE) {
        let tags = tags(&mirror_now, file).await.unwrap();
        assert_eq!((tags.0, tags.1), (id('e', 7), id('c', n)));
        assert_eq!((tags.2, tags.3), (disc as i32, no as i32));
        assert_eq!((tags.4.as_str(), tags.5.as_str()), (title, "Bare Duo"));
    }

    // The second of two songs with one title, and a compilation track under its own credit.
    for (n, at, ms, release, credit, album) in [
        (3, (2, 1), 200_500, 1, "Fixture Band", "Night Drive"),
        (7, (1, 2), 140_000, 5, "Various Artists", "City Hits"),
    ] {
        let answer = (
            code(n).as_str().to_owned(),
            vec![on(release, song(n, at, ms))],
        );
        let files = match release {
            1 => album_files(),
            _ => vec![job_file(Some(2), (1, 1)), job_file(Some(7), (1, 2))],
        };
        let count = files.len();
        let wanted = job_file(Some(n), at).file_id;
        let (state, pulled) = request(mirror().await, recording(n), answer, files).await;
        assert_eq!((state, pulled.len()), (State::Playable, count));
        let selected = pulled
            .iter()
            .find(|f| f.file.file_id == wanted.as_str())
            .unwrap();
        let tags = tags(&mirror_now, selected).await.unwrap();
        assert_eq!((tags.0, tags.1), (id('e', release), id('c', n)));
        assert_eq!((tags.5.as_str(), tags.6.as_str()), (credit, album));
    }

    // No artist and no occurrence: matched, but ingest is refused rather than guessed.
    for n in [8, 6] {
        let mut file = pulled[0].clone();
        file.release_mbid = None;
        file.file.recording_mbid = Some(id('c', n));
        file.file.isrc = Some(code(n).to_string());
        let refused = tags(&mirror_now, &file).await.unwrap_err();
        assert!(!refused.retryable);
        assert_eq!(refused.code, "fulfilment_occurrence_unconfirmed");
    }
}

/// The barcodes of every release that carries a song reach the source, the song's own release first.
async fn a_song_is_found_under_a_barcode_of_another_release() {
    let barcodes = async |n| {
        let hints = mirror().await.target_hints(&recording(n)).await;
        hints.unwrap().unwrap().barcodes
    };
    assert_eq!(barcodes(2).await, [1, 2, 3, 4, 5, 8].map(ean));
    assert_eq!(barcodes(18).await, [ean(1201)], "past 200 editions");
    let tracks = [(21, Some(21), (1, 1), 110_000), (22, None, (1, 2), 115_000)];
    for (n, isrc, at, _) in tracks {
        assert_eq!(barcodes(n).await, [15, 13, 14].map(ean));
        // Only the compilation is on the source, then a sibling edition as well.
        for listed in [&[13][..], &[14, 13]] {
            let answers = listed.iter().map(|&upc| {
                let album = tracks.map(|(n, isrc, at, ms)| SourceTrack {
                    isrc: isrc.map(code),
                    ..on(upc, song(n, at, ms))
                });
                (ean(upc), album.to_vec())
            });
            let files = tracks.map(|(n, isrc, at, _)| (job_file(isrc, at), n as u8));
            let wanted = job_file(isrc, at).file_id;
            let (state, pulled) = request_from(
                mirror().await,
                recording(n),
                answers.collect(),
                files.to_vec(),
            )
            .await;
            assert_eq!(
                (state, pulled.len()),
                (State::Playable, 2),
                "{n} {listed:?}"
            );
            let selected = pulled
                .iter()
                .find(|f| f.file.file_id == wanted.as_str())
                .unwrap();
            let tags = tags(&mirror().await, selected).await.unwrap();
            assert_eq!((tags.0, tags.1), (id('e', 13), id('c', n)), "{listed:?}");
        }
    }
}

async fn evidence(mirror: &Mirrored) {
    let hints = async |target: Target| mirror.target_hints(&target).await.unwrap().unwrap();
    let eans = |list: &[u32]| list.iter().map(|n| ean(*n)).collect::<Vec<_>>();
    let codes = |list: &[u32]| {
        list.iter()
            .map(|n| code(*n).to_string())
            .collect::<Vec<_>>()
    };
    let own = hints(recording(2)).await;
    assert_eq!((own.title.as_str(), own.isrcs), ("Song", codes(&[2])));
    assert_eq!(own.artist.as_deref(), Some("Fixture Band"));
    assert_eq!(own.barcodes, eans(&[1, 2, 3, 4, 5, 8]));
    assert_eq!(hints(release(3)).await.barcodes, eans(&[3, 1, 2, 4]));
    assert_eq!(hints(release(3)).await.isrcs, codes(&[1, 2, 3, 4]));
    let compilation = hints(recording(7)).await.artist;
    assert_eq!(compilation.as_deref(), Some("Various Artists"));
    assert_eq!(hints(recording(8)).await.artist, None);
    assert_eq!(hints(recording(6)).await.barcodes, eans(&[]));
    assert_eq!(hints(recording(14)).await.artist, None);
    let first_isrcs: Vec<u32> = (1401..=1420).collect();
    assert_eq!(hints(recording(14)).await.isrcs, codes(&first_isrcs));
    let takes = hints(release(10)).await.isrcs;
    assert_eq!(takes, codes(&[101, 102, 103, 104, 105, 106]));
    let mut crowded = vec![1012];
    crowded.extend(1000..=1010);
    assert_eq!(hints(release(1012)).await.barcodes, eans(&crowded));
    for absent in [release(77), recording(77)] {
        assert_eq!(mirror.target_hints(&absent).await, Ok(None));
    }

    let matched = async |track: SourceTrack| mirror.match_track(&track).await.unwrap();
    let is = |n, basis| MatchOutcome::RecordingMatch {
        recording_mbid: id('c', n),
        basis,
    };
    let review = |reason| MatchOutcome::NeedsReview {
        reasons: vec![reason],
    };
    let (by_isrc, by_text) = (MatchBasis::Isrc, MatchBasis::ArtistTitleLength);
    let ambiguous = || review(ReviewReason::ArtistTitleAmbiguous);
    for (track, expected) in [
        (song(2, (1, 2), 200_000), is(2, by_isrc)),
        (song(6, (1, 1), 130_000), is(6, by_isrc)),
        (song(1421, (1, 1), 180_000), is(14, by_isrc)),
        (
            song(90, (1, 3), 160_000),
            review(ReviewReason::IsrcAmbiguous),
        ),
        (song(999, (1, 1), 1), review(ReviewReason::NoCandidate)),
        (named("fixture band", "OUTRO", 90_000), is(4, by_text)),
        // Two artists have this name, and only one of them plays the song.
        (named("Bare Duo", "Solo", 175_000), is(23, by_text)),
        (named("Fixture Band", "Song", 200_000), ambiguous()),
        (named("Fixture Band", "Guest Song", 140_000), ambiguous()),
        (
            named("Fixture Band", "Lost Take", 130_000),
            review(ReviewReason::NoCandidate),
        ),
        (
            named("Various Artists", "Guest Song", 140_000),
            review(ReviewReason::NoCandidate),
        ),
        // Each names one recording, but the list it came from was cut short.
        (named("Common Name", "Common Song", 100_000), ambiguous()),
        (named("Prolific Band", "Only Song", 100_000), ambiguous()),
        (named("Many Takes", "Take", 1_010_000), ambiguous()),
    ] {
        assert_eq!(matched(track.clone()).await, expected, "{track:?}");
    }
    let twin = song(90, (1, 3), 160_000);
    let carries = async |n| mirror.target_carries(&recording(n), &twin).await.unwrap();
    assert_eq!((carries(9).await, carries(10).await), (true, false));
    let other_code = song(9, (1, 3), 170_000);
    let target = recording(10);
    assert_eq!(mirror.target_carries(&target, &other_code).await, Ok(false));
}

async fn editions(mirror: &Mirrored) {
    let at = |release, recording, (medium_no, track_no)| {
        Ok(Some(MatchOutcome::Match {
            release_mbid: id('e', release),
            recording_mbid: id('c', recording),
            medium_no,
            track_no,
        }))
    };
    let live = || song(3, (2, 1), 200_500);
    for (target, track, expected) in [
        (release(1), live(), at(1, 3, (2, 1))),
        (recording(3), live(), at(1, 3, (2, 1))),
        (release(1), song(3, (1, 2), 200_500), Ok(None)),
        (release(1), song(2, (1, 1), 200_000), Ok(None)),
        (release(1), song(2, (2, 2), 200_000), Ok(None)),
        (release(1), song(2, (1, 2), 209_000), Ok(None)),
        (recording(6), song(6, (1, 1), 130_000), Ok(None)),
    ] {
        let found = mirror.album_at(&target, &track).await;
        assert_eq!(found, expected, "{target:?} {track:?}");
    }
    let crowded = |n| SourceTrack {
        album: Some("Crowded".into()),
        ..song(n, (1, 1), 100_000)
    };
    let near = mirror.album_at(&release(1000), &crowded(18)).await;
    assert_eq!(near, at(1000, 18, (1, 1)), "inside the 200 editions read");
    let far = mirror.album_at(&release(1000), &crowded(19)).await;
    assert_eq!(far, Ok(None), "past them");

    let second = |upc| on(upc, song(2, (1, 2), 200_000));
    let first = |upc| on(upc, song(2, (1, 1), 200_000));
    let other_disc = on(1, song(2, (2, 2), 200_000));
    for (target, track, expected, elsewhere) in [
        (release(1), second(1), at(1, 2, (1, 2)), false),
        (release(1), second(2), at(1, 2, (1, 2)), true),
        (release(1), second(3), Ok(None), true),
        (release(1), first(4), Ok(None), true),
        (release(1), first(5), Ok(None), false),
        (recording(2), first(5), at(5, 2, (1, 1)), false),
        (recording(2), second(5), Ok(None), false),
        (release(1), second(999), Ok(None), false),
        (release(1), other_disc, Ok(None), false),
    ] {
        let found = mirror.barcode_at(&target, &track).await;
        assert_eq!(found, expected, "{target:?} {track:?}");
        let other = mirror.other_edition(&target, &track).await;
        assert_eq!(other, Ok(elsewhere), "{target:?} {track:?}");
    }

    let whole = vec![(1, 1), (1, 2), (2, 1), (2, 2)];
    let album = |release, positions: &[(u32, u32)], same_edition| {
        Ok(Some(AlbumMatch {
            release_mbid: id('e', release),
            positions: positions.to_vec(),
            same_edition,
        }))
    };
    let deluxe = [(2, (1, 1)), (1, (1, 2)), (5, (1, 3))].map(|(n, at)| job_file(Some(n), at));
    let extra = [album_files(), vec![job_file(Some(5), (2, 3))]].concat();
    let twice = [album_files(), vec![job_file(Some(4), (2, 2))]].concat();
    for (target, files, expected) in [
        (1, album_files(), album(1, &whole, true)),
        (3, album_files(), album(3, &whole, true)),
        (1, extra, album(1, &whole, true)),
        (1, twice, Ok(None)),
        (
            1,
            deluxe.to_vec(),
            album(4, &[(1, 1), (1, 2), (1, 3)], false),
        ),
        (4, album_files(), album(1, &whole, false)),
        (1, swapped_files(), album(1, &whole, true)),
        (1, album_files()[..3].to_vec(), Ok(None)),
        (1, vec![], Ok(None)),
    ] {
        let found = mirror.album_files_match(&id('e', target), &files).await;
        assert_eq!(found, expected, "{target} {files:?}");
    }

    let list = async |target: Target| mirror.tracklist_without_isrcs(&target).await.unwrap();
    let bare = list(release(7)).await.unwrap();
    assert_eq!(bare.tracks[0].printed.as_deref(), Some("Printed opening"));
    let tracks: Vec<_> = bare
        .tracks
        .iter()
        .map(|t| {
            (
                t.recording_mbid.clone(),
                t.medium_no,
                t.track_no,
                t.length_ms,
            )
        })
        .collect();
    assert_eq!(
        tracks,
        BARE.map(|(n, (disc, no), _, ms)| (id('c', n), disc, no, Some(ms))),
        "a repeated title keeps both positions"
    );
    assert_eq!(
        (bare.artist.as_str(), &bare.release_mbid),
        ("Bare Duo", &id('e', 7))
    );
    assert_eq!(list(recording(12)).await, Some(bare));
    for refused in [release(1), release(9), release(77), recording(14)] {
        assert_eq!(list(refused).await, None);
    }
    let positions = BARE.map(|(_, at, ..)| at);
    let files = positions.map(|at| job_file(None, at));
    let bare = id('e', 7);
    let found = mirror.album_files_match(&bare, &files).await;
    assert_eq!(found, album(7, &positions, true));
    assert_eq!(mirror.album_files_match(&bare, &files[..2]).await, Ok(None));
    let mut files = files;
    files[0].isrc = Some(code(999));
    assert_eq!(
        mirror.album_files_match(&bare, &files).await,
        album(7, &positions, true)
    );
    files[0].isrc = Some(code(2));
    assert_eq!(
        mirror.album_files_match(&bare, &files).await,
        album(7, &positions, true)
    );
}

/// A mirror that cannot answer is an error to retry, never a missing match.
async fn fails(mirror: Mirrored) {
    let track = on(1, song(2, (1, 2), 200_000));
    assert_eq!(mirror.target_hints(&release(1)).await, Err(StoreError));
    assert_eq!(mirror.match_track(&track).await, Err(StoreError));
    assert_eq!(
        mirror.barcode_at(&release(1), &track).await,
        Err(StoreError)
    );
    assert_eq!(
        mirror.other_edition(&release(1), &track).await,
        Err(StoreError)
    );
    let found = mirror.album_files_match(&id('e', 1), &album_files()).await;
    assert_eq!(found, Err(StoreError));
}

#[tokio::test]
async fn requests_fulfil_alike_in_both_layouts_and_after_the_marker_is_dropped() {
    let owner = connect("").await;
    let run = async |sql: &str| owner.batch_execute(sql).await.unwrap();
    let rows = mirror().await;
    requests_keep_their_edition().await;
    a_song_is_found_under_a_barcode_of_another_release().await;
    evidence(&rows).await;
    editions(&rows).await;

    // A reader still on the row layout now fails instead of agreeing by accident.
    run(
        "CREATE TABLE mb_pruned.mb_cutover_active (singleton boolean PRIMARY KEY);
         REVOKE SELECT ON mb_artist, mb_release, mb_recording, mb_track, mb_recording_isrc,
             mb_release_barcode FROM fulfilment_reader",
    )
    .await;
    fails(rows).await;
    fails(mirror().await).await;
    run("GRANT USAGE ON SCHEMA mb_pruned TO fulfilment_reader;
         GRANT SELECT ON ALL TABLES IN SCHEMA mb_pruned TO fulfilment_reader")
    .await;
    let packed = mirror().await;
    requests_keep_their_edition().await;
    a_song_is_found_under_a_barcode_of_another_release().await;
    evidence(&packed).await;
    editions(&packed).await;
    run("REVOKE SELECT ON mb_pruned.mb_release_barcode FROM fulfilment_reader").await;
    assert_eq!(packed.target_hints(&release(1)).await, Err(StoreError));

    run(
        "GRANT SELECT ON ALL TABLES IN SCHEMA public TO fulfilment_reader;
         REVOKE ALL ON SCHEMA mb_pruned FROM fulfilment_reader;
         DROP TABLE mb_pruned.mb_cutover_active",
    )
    .await;
    evidence(&packed).await;
    editions(&packed).await;
    let rows = mirror().await;
    requests_keep_their_edition().await;
    a_song_is_found_under_a_barcode_of_another_release().await;
    evidence(&rows).await;
    editions(&rows).await;
}
