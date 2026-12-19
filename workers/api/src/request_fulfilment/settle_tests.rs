use std::collections::BTreeMap;

use nntune_music_source::{MbListedTrack, MbTracklist};

use super::fixtures::block_on;
use super::manual_album::complete_waiting;
use super::settle::album_targets;
use super::{
    run_tick, Candidate, FulfilmentJob, FulfilmentSettings, FulfilmentStore, MemoryDeps, Origin,
    Playing, State, Target, TargetKind,
};

const CLEAN: &str = "c1ea0000-0000-4000-8000-000000000001";
const EXPLICIT: &str = "e1e10000-0000-4000-8000-000000000001";
const OPENING: &str = "c1ea0000-0000-4000-8000-000000000011";
const EXPLICIT_OPENING: &str = "e1e10000-0000-4000-8000-000000000011";
const SHARED: &str = "5a5e0000-0000-4000-8000-000000000012";
const CLOSER: &str = "5a5e0000-0000-4000-8000-000000000021";
const ELSEWHERE: &str = "0e1e0000-0000-4000-8000-000000000099";

fn listing(release: &str, tracks: &[(u32, u32, &str)]) -> MbTracklist {
    MbTracklist {
        release_mbid: release.to_owned(),
        artist: "Artist".into(),
        tracks: (tracks.iter())
            .map(|&(medium_no, track_no, recording)| MbListedTrack {
                medium_no,
                track_no,
                recording_mbid: recording.to_owned(),
                title: "Opening".into(),
                length_ms: None,
            })
            .collect(),
        elsewhere: Some(Vec::new()),
    }
}

fn clean() -> MbTracklist {
    listing(CLEAN, &[(1, 1, OPENING), (1, 2, SHARED), (2, 1, CLOSER)])
}

fn explicit() -> MbTracklist {
    listing(
        EXPLICIT,
        &[(1, 1, EXPLICIT_OPENING), (1, 2, SHARED), (2, 1, CLOSER)],
    )
}

fn plays(release: &str, positions: &[(u32, u32, &str)]) -> Playing {
    let positions: BTreeMap<_, _> = (positions.iter())
        .map(|&(disc, track, recording)| ((disc, track), recording.to_owned()))
        .collect();
    Playing {
        release: release.to_owned(),
        positions,
    }
}

fn whole(list: &MbTracklist) -> Playing {
    let at: Vec<_> = (list.tracks.iter())
        .map(|t| (t.medium_no, t.track_no, t.recording_mbid.as_str()))
        .collect();
    plays(&list.release_mbid, &at)
}

fn target(kind: TargetKind, mbid: &str) -> Target {
    Target {
        kind,
        mbid: mbid.to_owned(),
    }
}

/// The explicit Opening, the candidate a source offers for the clean one.
fn candidate() -> Candidate {
    Candidate {
        source_id: "trk-x11".into(),
        album_source_id: Some("alb-X".into()),
        isrc: None,
        upc: None,
        artist: "Artist".into(),
        title: "Opening".into(),
        album: None,
        disc_number: Some(1),
        track_number: Some(1),
        duration_ms: Some(200_000),
    }
}

fn review() -> State {
    State::NeedsReview {
        reasons: vec!["title_only".into()],
        candidates: vec![candidate()],
    }
}

/// A member's request whose job the tick holds in `state`, at version 1.
fn hold(d: &MemoryDeps, id: &str, target: Target, state: State, created_at: i64) {
    let job = FulfilmentJob {
        request_id: id.to_owned(),
        target,
        origin: Origin::Human,
        priority: Origin::Human.priority(),
        state: State::Queued,
        attempts: 0,
        due_at: 0,
        created_at,
        updated_at: created_at,
        version: 0,
        last_error: None,
        releasing: None,
    };
    assert!(block_on(d.store.insert(&job)).unwrap());
    let held = FulfilmentJob { state, ..job };
    assert!(block_on(d.store.save(&held, 0)).unwrap());
}

fn deps() -> MemoryDeps {
    MemoryDeps {
        settings: FulfilmentSettings {
            enabled: true,
            ..FulfilmentSettings::default()
        },
        ..MemoryDeps::default()
    }
}

fn state(d: &MemoryDeps, id: &str) -> (&'static str, u64) {
    let job = d.store.job(id).unwrap();
    (job.state.as_str(), job.version)
}

#[test]
fn a_held_request_finishes_once_when_its_release_plays_whole() {
    let mut d = deps();
    hold(
        &d,
        "member",
        target(TargetKind::Recording, OPENING),
        review(),
        1,
    );
    let failed = State::Failed {
        reason: "source_job_failed".into(),
    };
    hold(&d, "album", target(TargetKind::Release, CLEAN), failed, 2);
    hold(
        &d,
        "other",
        target(TargetKind::Recording, ELSEWHERE),
        review(),
        3,
    );
    d.mirror.tracklist = Some(clean());
    d.ingest.catalogue = vec![whole(&clean())];

    let report = block_on(run_tick(&d, 10)).unwrap();
    assert_eq!(report.advanced, 2);
    assert_eq!(state(&d, "member"), ("playable", 2));
    assert_eq!(state(&d, "album"), ("playable", 2));
    assert_eq!(state(&d, "other"), ("needs_review", 1));
    assert_eq!(d.store.fulfilled(), ["member", "album"]);
    assert_eq!(d.store.notices(), ["member", "album"]);
    assert!(
        d.source.started.borrow().is_empty(),
        "no candidate is fetched"
    );

    // Replay, and the owner completing the same album, finish nothing twice.
    block_on(run_tick(&d, 20)).unwrap();
    let completed = block_on(complete_waiting(
        &d.store,
        &album_targets(CLEAN, &clean()),
        30,
    ));
    assert!(completed.unwrap().is_empty());
    assert_eq!(d.store.notices(), ["member", "album"]);
    assert_eq!(state(&d, "other"), ("needs_review", 1));
}

#[test]
fn only_the_listed_release_playing_whole_finishes_a_held_request() {
    let mut extra = clean();
    extra.tracks.pop();
    let cases: [(&str, Option<MbTracklist>, Playing); 7] = [
        (
            "the explicit edition plays whole",
            Some(explicit()),
            whole(&explicit()),
        ),
        (
            "a listed position does not play",
            Some(clean()),
            plays(CLEAN, &[(1, 1, OPENING), (1, 2, SHARED)]),
        ),
        (
            "a position the mirror does not list plays",
            Some(extra),
            whole(&clean()),
        ),
        (
            "the explicit Opening plays at the clean Opening",
            Some(clean()),
            plays(
                CLEAN,
                &[(1, 1, EXPLICIT_OPENING), (1, 2, SHARED), (2, 1, CLOSER)],
            ),
        ),
        (
            "the clean Opening plays at another position",
            Some(clean()),
            plays(CLEAN, &[(1, 1, SHARED), (1, 2, OPENING), (2, 1, CLOSER)]),
        ),
        (
            "the mirror lists another release",
            Some(explicit()),
            whole(&clean()),
        ),
        ("the mirror lists nothing", None, whole(&clean())),
    ];
    for (label, listed, playing) in cases {
        let mut d = deps();
        hold(
            &d,
            "member",
            target(TargetKind::Recording, OPENING),
            review(),
            1,
        );
        hold(&d, "album", target(TargetKind::Release, CLEAN), review(), 2);
        d.mirror.tracklist = listed;
        d.ingest.catalogue = vec![playing];
        block_on(run_tick(&d, 10)).unwrap();
        assert_eq!(state(&d, "member"), ("needs_review", 1), "{label}");
        assert_eq!(state(&d, "album"), ("needs_review", 1), "{label}");
        assert!(d.store.notices().is_empty(), "{label}");
        assert!(
            d.ingest.released.borrow().is_empty(),
            "{label}: nothing published"
        );
    }
}
