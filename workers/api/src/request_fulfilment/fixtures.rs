//! Shared fixtures for the fulfilment tests.

use std::future::Future;
use std::task::{Context, Poll};

use nntune_music_source::{Isrc, MatchBasis, MatchOutcome, SourceId, SourceTrack, Upc};

use super::memory::{MemoryMirror, MemorySource};
use super::{
    enqueue_request, EnqueueOutcome, FulfilmentSettings, MemoryDeps, Requester, Target,
    TargetHints, TargetKind,
};

pub type Deps = MemoryDeps;

pub const REC: &str = "11111111-1111-4111-8111-111111111111";
pub const REL: &str = "22222222-2222-4222-8222-222222222222";
/// The barcode of `REL`.
pub const UPC: &str = "012345678905";

pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut cx = Context::from_waker(futures_util::task::noop_waker_ref());
    let mut future = std::pin::pin!(future);
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("fakes never pend"),
    }
}

pub fn isrc(track_no: u32) -> Isrc {
    Isrc::parse(&format!("GBAAA000000{track_no}")).unwrap()
}

pub fn track(id: &str, track_no: u32) -> SourceTrack {
    SourceTrack {
        source_id: SourceId::parse(id).unwrap(),
        album_source_id: Some(SourceId::parse("alb-1").unwrap()),
        isrc: Some(isrc(track_no)),
        upc: None,
        artist: "Artist".into(),
        title: "Title".into(),
        album: None,
        disc_number: Some(1),
        track_number: Some(track_no),
        duration_ms: Some(200_000),
    }
}

/// A track the source sells under the barcode of `REL`.
pub fn barcoded(id: &str, track_no: u32) -> SourceTrack {
    SourceTrack {
        upc: Some(Upc::parse(UPC).unwrap()),
        ..track(id, track_no)
    }
}

/// Finds `t1` by ISRC; the matcher answers `outcome` for it, and a release
/// only for `t1` under the barcode of `REL`.
pub fn deps(outcome: MatchOutcome) -> Deps {
    let mut source = MemorySource::default();
    source
        .results
        .insert("GBAAA0000001".into(), vec![barcoded("t1", 1)]);
    let mut mirror = MemoryMirror::default();
    let key = match outcome {
        MatchOutcome::Match { .. } => format!("t1@{UPC}/1"),
        _ => "t1".into(),
    };
    mirror.outcomes.insert(key, outcome);
    let hints = TargetHints {
        isrcs: vec!["GBAAA0000001".into()],
        barcodes: vec![],
        artist: Some("Artist".into()),
        title: "Title".into(),
    };
    mirror.hints.insert(REC.into(), hints.clone());
    mirror.hints.insert(REL.into(), hints);
    let mut d = Deps {
        settings: FulfilmentSettings {
            enabled: true,
            start_imports: true,
            ..FulfilmentSettings::default()
        },
        source,
        mirror,
        ..Deps::default()
    };
    // `REL` lists `f1` to `f9` at disc 1, each file's audio the reference at
    // its track, so tests of other behaviour pass placement.
    let files: Vec<_> = (1..=9).map(|n| at(&format!("f{n}"), 1, n)).collect();
    verified(&mut d, REL, &files);
    d
}

/// A file Sonari lists at `disc` and `track`, with no code.
pub fn at(id: &str, disc: u32, track: u32) -> nntune_music_source::JobFile {
    nntune_music_source::JobFile {
        file_id: nntune_music_source::FileId::parse(id).unwrap(),
        isrc: None,
        upc: None,
        disc_number: Some(disc),
        track_number: Some(track),
        duration_ms: None,
        bytes: Some(1024),
        sha256: None,
    }
}

pub fn isrc_match() -> MatchOutcome {
    MatchOutcome::RecordingMatch {
        recording_mbid: REC.into(),
        basis: MatchBasis::Isrc,
    }
}

/// A confirmed single: release `REL`, recording `REC`, disc 1 track 1.
pub fn confirmed_match() -> MatchOutcome {
    MatchOutcome::Match {
        release_mbid: REL.into(),
        recording_mbid: REC.into(),
        medium_no: 1,
        track_no: 1,
    }
}

pub fn recording() -> Target {
    Target {
        kind: TargetKind::Recording,
        mbid: REC.into(),
    }
}

pub fn enqueue(d: &Deps, id: &str, target: Target) {
    assert_eq!(
        block_on(enqueue_request(d, id, target, Requester::SuperAdmin, 0)),
        Ok(EnqueueOutcome::Queued)
    );
}

/// Exact decoded audio that no other file id has.
pub fn audio_of(file_id: &str) -> super::import::Decoded {
    use sha2::{Digest, Sha256};
    super::import::Decoded {
        sha256: Sha256::digest(file_id.as_bytes()).into(),
        sample_rate: 44_100,
        bits_per_sample: 16,
        channels: 2,
        channel_mask: Some(3),
        samples: 88_200,
    }
}

/// Lists each file's position on `release`, gives each file its own exact
/// audio and records that audio as the reference there, so a test of
/// something else passes placement on real-shaped evidence.
pub fn verified(d: &mut Deps, release: &str, files: &[nntune_music_source::JobFile]) {
    let mut tracks = Vec::new();
    for f in files {
        let (Some(disc), Some(track)) = (f.disc_number, f.track_number) else {
            continue;
        };
        let audio = audio_of(f.file_id.as_str());
        d.ingest.decoded.insert(f.file_id.to_string(), audio);
        let approved = d.ingest.approved.entry(release.to_owned()).or_default();
        approved.push(super::placement::Reference {
            at: (disc, track),
            recording: format!("{release}/{disc}-{track}"),
            audio,
        });
        tracks.push(nntune_music_source::MbListedTrack {
            medium_no: disc,
            track_no: track,
            recording_mbid: format!("{release}/{disc}-{track}"),
            title: "Title".into(),
            printed: None,
            length_ms: None,
        });
    }
    d.mirror.tracklist = Some(nntune_music_source::MbTracklist {
        release_mbid: release.to_owned(),
        artist: "Artist".into(),
        tracks,
        elsewhere: Some(Vec::new()),
    });
}

/// A proof that `audio` is the reference at `at` of `release`, as the check
/// pass makes one for a file whose exact samples are that reference.
pub fn proof(
    release: &str,
    at: super::placement::At,
    audio: super::import::Decoded,
) -> super::placement::Proof {
    use super::placement::{place, Delivered, Placement, Slot};
    let slot = Slot {
        at,
        recording: REC.into(),
        title: "Title".into(),
        printed: None,
        length_ms: None,
        approved: Some(audio),
    };
    let delivered = Delivered {
        audio: Some(audio),
        ..Delivered::default()
    };
    match place(release, &[slot], &[], at, &delivered) {
        Placement::Place(proof) => proof,
        other => panic!("{other:?}"),
    }
}

/// The exact decoded audio of a whole FLAC file.
pub fn decoded_flac(bytes: &[u8]) -> super::import::Decoded {
    let mut importer = nntune_core::flac_import::FlacImporter::new();
    importer.push(bytes).unwrap();
    super::stored_import::decoded(&importer.finish().unwrap().audio)
}
