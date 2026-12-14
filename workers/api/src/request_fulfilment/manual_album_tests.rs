use nntune_ingest::audio_manifest::AudioHints;

use super::fixtures::block_on;
use super::manual_album::{complete_waiting, missing, place, Refusal, ReleaseTrack};
use super::memory::MemoryStore;
use super::{FulfilmentJob, FulfilmentStore, Origin, State, Target, TargetKind};

const EXPLICIT: &str = "00000000-0000-4000-8000-0000000000e1";
const CLEAN: &str = "00000000-0000-4000-8000-0000000000c1";
const OTHER: &str = "00000000-0000-4000-8000-0000000000a1";

fn recording(edition: char, track: u32) -> String {
    format!("00000000-0000-4000-8000-00000000{edition}{track:03}")
}

/// Two tracks; the clean edition carries different recordings at the same positions.
fn tracklist(edition: char) -> Vec<ReleaseTrack> {
    (1..=2)
        .map(|track| ReleaseTrack {
            disc: 1,
            track,
            recording: recording(edition, track),
            title: format!("Song {track}"),
            artist: "Preview Quartet".into(),
            album: "Example".into(),
        })
        .collect()
}

fn tagged(release: &str, recording: &str, disc: Option<i32>, track: i32) -> AudioHints {
    AudioHints {
        release_mbid: Some(release.into()),
        recording_mbid: Some(recording.into()),
        disc_no: disc,
        track_no: Some(track),
        ..AudioHints::default()
    }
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
    }
}

fn not_on_source() -> State {
    State::Failed {
        reason: "not_on_source".into(),
    }
}

#[test]
fn each_file_must_carry_the_intended_edition_and_the_listed_recording() {
    let explicit = tracklist('e');
    let at = |hints| place(EXPLICIT, &explicit, &hints).map(|t| (t.disc, t.track));
    assert_eq!(
        at(tagged(EXPLICIT, &recording('e', 2), Some(1), 2)),
        Ok((1, 2))
    );
    assert_eq!(
        at(tagged(EXPLICIT, &recording('e', 1), None, 1)),
        Ok((1, 1))
    );
    // A Companion-prepared clean album names its own release.
    assert_eq!(
        at(tagged(CLEAN, &recording('c', 1), Some(1), 1)),
        Err(Refusal::WrongEdition)
    );
    // A clean recording retagged with the explicit release still cannot fill the position.
    assert_eq!(
        at(tagged(EXPLICIT, &recording('c', 1), Some(1), 1)),
        Err(Refusal::NotOnRelease)
    );
    assert_eq!(
        at(tagged(EXPLICIT, &recording('e', 1), Some(1), 2)),
        Err(Refusal::NotOnRelease)
    );
    assert_eq!(
        at(tagged(EXPLICIT, &recording('e', 1), Some(2), 1)),
        Err(Refusal::NotOnRelease)
    );
    let untagged = AudioHints::default();
    assert_eq!(at(untagged), Err(Refusal::WrongEdition));
}

#[test]
fn an_incomplete_album_names_every_missing_position() {
    let explicit = tracklist('e');
    assert_eq!(missing(&explicit, &[Some("t1"), None]), vec![(1, 2)]);
    assert_eq!(
        missing::<&str>(&explicit, &[None, None]),
        vec![(1, 1), (1, 2)]
    );
    assert!(missing(&explicit, &[Some("t1"), Some("t2")]).is_empty());
}

#[test]
fn a_whole_album_completes_the_waiting_request_once() {
    let store = MemoryStore::default();
    let request = waiting("r-album", TargetKind::Release, EXPLICIT, not_on_source());
    assert!(block_on(store.insert(&request)).unwrap());
    let explicit = tracklist('e');

    let first = block_on(complete_waiting(&store, EXPLICIT, &explicit, 50)).unwrap();
    assert_eq!(first, vec!["r-album".to_owned()]);
    assert_eq!(store.job("r-album").unwrap().state, State::Playable);
    // Uploading and completing the same album again leaves one completion.
    let again = block_on(complete_waiting(&store, EXPLICIT, &explicit, 60)).unwrap();
    assert!(again.is_empty());
    assert_eq!(store.fulfilled(), vec!["r-album".to_owned()]);
    assert_eq!(store.notices(), vec!["r-album".to_owned()]);
}

#[test]
fn a_song_request_completes_only_with_the_album_carrying_its_recording() {
    let store = MemoryStore::default();
    let explicit_song = recording('e', 1);
    let song = waiting(
        "r-song",
        TargetKind::Recording,
        &explicit_song,
        not_on_source(),
    );
    let album = waiting("r-album", TargetKind::Release, EXPLICIT, not_on_source());
    assert!(block_on(store.insert(&song)).unwrap());
    assert!(block_on(store.insert(&album)).unwrap());

    // The clean edition arrives first: neither request unlocks.
    let clean = block_on(complete_waiting(&store, CLEAN, &tracklist('c'), 50)).unwrap();
    assert!(clean.is_empty());
    assert!(store.fulfilled().is_empty());

    // The delayed requests resume with the explicit album, on their own ids.
    let explicit = block_on(complete_waiting(&store, EXPLICIT, &tracklist('e'), 60)).unwrap();
    assert_eq!(explicit, vec!["r-album".to_owned(), "r-song".to_owned()]);
    let mut fulfilled = store.fulfilled();
    fulfilled.sort();
    assert_eq!(fulfilled, vec!["r-album".to_owned(), "r-song".to_owned()]);
}

#[test]
fn an_album_nobody_requested_enters_without_touching_other_requests() {
    let store = MemoryStore::default();
    let other = waiting("r-other", TargetKind::Release, OTHER, not_on_source());
    assert!(block_on(store.insert(&other)).unwrap());
    let completed = block_on(complete_waiting(&store, EXPLICIT, &tracklist('e'), 50)).unwrap();
    assert!(completed.is_empty());
    assert_eq!(store.job("r-other").unwrap().state, not_on_source());
    assert!(store.fulfilled().is_empty());
}

#[test]
fn a_job_the_source_is_still_delivering_finishes_on_its_own() {
    let store = MemoryStore::default();
    let ingesting = State::Ingesting {
        files: Vec::new(),
        source_job_id: Some("source-job".into()),
    };
    let job = waiting("r-busy", TargetKind::Release, EXPLICIT, ingesting.clone());
    assert!(block_on(store.insert(&job)).unwrap());
    let completed = block_on(complete_waiting(&store, EXPLICIT, &tracklist('e'), 50)).unwrap();
    assert!(completed.is_empty());
    assert_eq!(store.job("r-busy").unwrap().state, ingesting);
}

/// The metadata prefix of a FLAC as Ingest Companion leaves it: STREAMINFO, then
/// one Vorbis comment block with the tags beets writes.
fn companion_prefix(tags: &[(&str, &str)]) -> Vec<u8> {
    let mut comments = Vec::new();
    let vendor = b"reference libFLAC";
    comments.extend((vendor.len() as u32).to_le_bytes());
    comments.extend(vendor);
    comments.extend((tags.len() as u32).to_le_bytes());
    for (key, value) in tags {
        let field = format!("{key}={value}");
        comments.extend((field.len() as u32).to_le_bytes());
        comments.extend(field.as_bytes());
    }
    let mut streaminfo = [0u8; 34];
    // 44.1 kHz, stereo, 16-bit, 88,200 samples (two seconds).
    streaminfo[10..18]
        .copy_from_slice(&((44_100u64 << 44) | (1 << 41) | (15 << 36) | 88_200).to_be_bytes());
    let mut prefix = b"fLaC".to_vec();
    prefix.extend([0, 0, 0, 34]);
    prefix.extend(streaminfo);
    let len = comments.len() as u32;
    prefix.extend([0x84, (len >> 16) as u8, (len >> 8) as u8, len as u8]);
    prefix.extend(comments);
    prefix
}

#[test]
fn a_companion_prepared_file_is_placed_by_its_own_tags() {
    let read = |release: &str, recording: &str| {
        let prefix = companion_prefix(&[
            ("TITLE", "Song 2"),
            ("ALBUM", "Example"),
            ("ARTIST", "Preview Quartet"),
            ("ARTIST", "Sample Duo"),
            ("MUSICBRAINZ_ALBUMID", release),
            ("MUSICBRAINZ_TRACKID", recording),
            ("TRACKNUMBER", "2"),
            ("TRACKTOTAL", "2"),
            ("DISCNUMBER", "1"),
            ("DISCTOTAL", "1"),
        ]);
        nntune_ingest::audio_tags::read_flac_hints(&prefix).expect("Companion's tags parse")
    };
    let explicit = tracklist('e');
    let hints = read(EXPLICIT, &recording('e', 2));
    assert_eq!(place(EXPLICIT, &explicit, &hints).map(|t| t.track), Ok(2));
    let clean = read(CLEAN, &recording('c', 2));
    assert_eq!(
        place(EXPLICIT, &explicit, &clean),
        Err(Refusal::WrongEdition)
    );
}
