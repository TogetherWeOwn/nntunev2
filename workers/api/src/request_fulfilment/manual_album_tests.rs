use nntune_music_source::{MbListedTrack, MbTracklist};

use super::fixtures::block_on;
use super::import::Decoded;
use super::manual_album::{complete_waiting, completion, delivered, proven, Held};
use super::memory::MemoryStore;
use super::placement::{place, At, Delivered, Reference};
use super::settle::album_targets;
use super::worker::slots;
use super::{Entry, FulfilmentJob, FulfilmentStore, Origin, Staged, State, Target, TargetKind};

const EXPLICIT: &str = "00000000-0000-4000-8000-0000000000e1";
const CLEAN: &str = "00000000-0000-4000-8000-0000000000c1";
const OTHER: &str = "00000000-0000-4000-8000-0000000000a1";

fn recording(edition: char, disc: u32, track: u32) -> String {
    format!("00000000-0000-4000-8000-0000000{edition}{disc}{track:03}")
}

/// Two discs, with a song called Echo at disc 1 track 2 and disc 2 track 1.
/// The clean edition lists other recordings at the same positions.
fn listing(edition: char) -> MbTracklist {
    let release = if edition == 'e' { EXPLICIT } else { CLEAN };
    let titles = [
        (1, 1, "Opening"),
        (1, 2, "Echo"),
        (2, 1, "Echo"),
        (2, 2, "Closing"),
    ];
    MbTracklist {
        release_mbid: release.into(),
        artist: "Preview Quartet".into(),
        tracks: (titles.iter())
            .map(|&(disc, track, title)| MbListedTrack {
                medium_no: disc,
                track_no: track,
                recording_mbid: recording(edition, disc, track),
                title: title.into(),
                printed: None,
                length_ms: Some(4_000),
            })
            .collect(),
        elsewhere: Some(Vec::new()),
    }
}

fn audio(n: u8) -> Decoded {
    Decoded {
        sha256: [n; 32],
        sample_rate: 44_100,
        bits_per_sample: 16,
        channels: 2,
        channel_mask: Some(3),
        samples: 176_400,
    }
}

/// The reference recorded at each explicit position: 1-1 is 11, 1-2 is 12 and so on.
fn references() -> Vec<Reference> {
    [(1, 1), (1, 2), (2, 1), (2, 2)]
        .map(|(d, t)| Reference {
            at: (d, t),
            recording: recording('e', d, t),
            audio: audio((10 * d + t) as u8),
        })
        .to_vec()
}

type Judged = Result<At, (&'static str, Option<At>)>;

fn judged(references: &[Reference], at: At, file: &Delivered) -> Judged {
    let slots = slots(&listing('e'), references);
    proven(place(EXPLICIT, &slots, &[], at, file)).map(|_| at)
}

fn waiting(request_id: &str, kind: TargetKind, mbid: &str, state: State) -> FulfilmentJob {
    FulfilmentJob {
        request_id: request_id.into(),
        target: Target {
            kind,
            mbid: mbid.into(),
        },
        origin: Origin::Human,
        priority: Origin::Human.priority(),
        state,
        attempts: 0,
        due_at: 0,
        created_at: 0,
        updated_at: 0,
        version: 0,
        last_error: None,
        releasing: None,
        settle: None,
        requeues: 0,
        source_start: None,
    }
}

fn not_on_source() -> State {
    State::Failed {
        reason: "not_on_source".into(),
    }
}

/// What a request waits for when it waits for this edition.
fn edition(edition: char) -> Vec<Target> {
    let listing = listing(edition);
    album_targets(&listing.release_mbid, &listing)
}

#[test]
fn only_the_reference_samples_fill_a_position_the_owner_names() {
    let refs = references();
    let sent = |n| delivered(audio(n));
    assert_eq!(judged(&refs, (1, 2), &sent(12)), Ok((1, 2)));
    // Disc 2's Echo named for disc 1's Echo, title and length alike.
    assert_eq!(
        judged(&refs, (1, 2), &sent(21)),
        Err(("audio_of_another_position", Some((2, 1))))
    );
    // The clean take named for the explicit edition's Opening.
    assert_eq!(
        judged(&refs, (1, 1), &sent(99)),
        Err(("not_the_reference", None))
    );
    // With no reference recorded, nothing the owner sends can prove itself.
    assert_eq!(judged(&[], (1, 1), &sent(11)), Err(("no_reference", None)));
    let unverified = Delivered {
        audio: None,
        ..sent(11)
    };
    let unverified = judged(&refs, (1, 1), &unverified);
    assert_eq!(unverified, Err(("unverified_audio", None)));
}

#[test]
fn an_album_completes_only_with_every_position_holding_its_reference() {
    let entry = |at: At| Entry {
        ticket: format!("t{}{}", at.0, at.1),
        at,
        staged: (at.1 == 2).then(|| Staged {
            import: format!("i{}{}", at.0, at.1),
            covers: Vec::new(),
        }),
    };
    let all = [(1, 1), (1, 2), (2, 1), (2, 2)].map(|at| (at, Held::Proven(entry(at))));
    let entries = [(1, 1), (1, 2), (2, 1), (2, 2)].map(entry).to_vec();
    assert_eq!(completion(&all), Ok(entries));
    let mut partial = all.to_vec();
    partial[1].1 = Held::Empty;
    partial[3].1 = Held::Unproven;
    assert_eq!(completion(&partial), Err((vec![(1, 2)], vec![(2, 2)])));
    assert_eq!(completion(&[]), Err((Vec::new(), Vec::new())));
}

#[test]
fn a_whole_album_completes_each_waiting_request_once_on_its_own_id() {
    let store = MemoryStore::default();
    let song_id = recording('e', 1, 1);
    let song = waiting("r-song", TargetKind::Recording, &song_id, not_on_source());
    let album = waiting("r-album", TargetKind::Release, EXPLICIT, not_on_source());
    assert!(block_on(store.insert(&song)).unwrap());
    assert!(block_on(store.insert(&album)).unwrap());

    // The clean edition arrives first: neither request unlocks.
    let clean = block_on(complete_waiting(&store, &edition('c'), 50)).unwrap();
    assert!(clean.is_empty());
    assert!(store.fulfilled().is_empty());

    let explicit = block_on(complete_waiting(&store, &edition('e'), 60)).unwrap();
    assert_eq!(explicit, vec!["r-album".to_owned(), "r-song".to_owned()]);
    // Completing the same album again changes nothing.
    let again = block_on(complete_waiting(&store, &edition('e'), 70)).unwrap();
    assert!(again.is_empty());
    let mut fulfilled = store.fulfilled();
    fulfilled.sort();
    assert_eq!(fulfilled, vec!["r-album".to_owned(), "r-song".to_owned()]);
    assert_eq!(store.notices().len(), 2);
}

#[test]
fn an_album_nobody_requested_completes_no_other_request() {
    let store = MemoryStore::default();
    let other = waiting("r-other", TargetKind::Release, OTHER, not_on_source());
    assert!(block_on(store.insert(&other)).unwrap());
    let completed = block_on(complete_waiting(&store, &edition('e'), 50)).unwrap();
    assert!(completed.is_empty());
    assert_eq!(store.job("r-other").unwrap().state, not_on_source());
    assert!(store.fulfilled().is_empty());
}

#[test]
fn a_request_the_source_is_still_working_on_completes_with_the_album() {
    let store = MemoryStore::default();
    let ingesting = State::Ingesting {
        files: Vec::new(),
        source_job_id: Some("source-job".into()),
        chosen: None,
    };
    let job = waiting("r-busy", TargetKind::Release, EXPLICIT, ingesting);
    assert!(block_on(store.insert(&job)).unwrap());
    let completed = block_on(complete_waiting(&store, &edition('e'), 50)).unwrap();
    assert_eq!(completed, vec!["r-busy".to_owned()]);
    assert_eq!(store.job("r-busy").unwrap().state, State::Playable);
}
