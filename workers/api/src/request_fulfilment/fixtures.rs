//! Shared fixtures for the fulfilment tests.

use std::future::Future;
use std::task::{Context, Poll};

use nntune_music_source::{Isrc, MatchBasis, MatchOutcome, SourceId, SourceTrack};

use super::memory::{MemoryMirror, MemorySource};
use super::{
    enqueue_request, EnqueueOutcome, FulfilmentSettings, MemoryDeps, Requester, Target,
    TargetHints, TargetKind,
};

pub type Deps = MemoryDeps;

pub const REC: &str = "11111111-1111-4111-8111-111111111111";
pub const REL: &str = "22222222-2222-4222-8222-222222222222";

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

/// Finds `t1` by ISRC; the matcher answers `outcome` for it.
pub fn deps(outcome: MatchOutcome) -> Deps {
    let mut source = MemorySource::default();
    source
        .results
        .insert("GBAAA0000001".into(), vec![track("t1", 1)]);
    let mut mirror = MemoryMirror::default();
    mirror.outcomes.insert("t1".into(), outcome);
    let hints = TargetHints {
        isrcs: vec!["GBAAA0000001".into()],
        barcodes: vec![],
        artist: Some("Artist".into()),
        title: "Title".into(),
    };
    mirror.hints.insert(REC.into(), hints.clone());
    mirror.hints.insert(REL.into(), hints);
    Deps {
        settings: FulfilmentSettings {
            enabled: true,
            ..FulfilmentSettings::default()
        },
        source,
        mirror,
        ..Deps::default()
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
