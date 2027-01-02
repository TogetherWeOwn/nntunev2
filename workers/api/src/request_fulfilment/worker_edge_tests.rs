use nntune_music_source::{
    FetchJob, FetchKind, HeardTrack, JobFile, JobId, JobState, MatchOutcome, MbListedTrack,
    MbTracklist, MusicSourceError, SourceId,
};

use super::fixtures::{
    at, audio_of, barcoded, block_on, confirmed_match, deps, enqueue, isrc, recording, verified,
    Deps, REC, REL, UPC,
};
use super::matching_tests::album_on;
use super::transitions::{NOT_ON_SOURCE, RECHECK_SECS};
use super::worker_tests::{complete, file, started_kinds};
use super::*;

const HEX: &str = "abcdef12-3456-4789-8abc-def123456789";
const REC2: &str = "33333333-3333-4333-8333-333333333333";
const REC3: &str = "44444444-4444-4444-8444-444444444444";

fn with_recording(d: &mut Deps, mbid: &str, n: u32) -> Target {
    let code = isrc(n).as_str().to_owned();
    let mut hints = d.mirror.hints[REC].clone();
    hints.isrcs = vec![code.clone()];
    d.mirror.hints.insert(mbid.into(), hints);
    let id = format!("t{n}");
    d.source.results.insert(code, vec![barcoded(&id, n)]);
    let outcome = MatchOutcome::Match {
        release_mbid: REL.into(),
        recording_mbid: mbid.into(),
        medium_no: 1,
        track_no: n,
    };
    d.mirror.outcomes.insert(format!("{id}@{UPC}/1"), outcome);
    let mut target = recording();
    target.mbid = mbid.into();
    target
}

fn album_deps() -> Deps {
    deps(confirmed_match())
}

#[test]
fn a_missing_target_file_or_failed_ingest_fails_without_notice() {
    let (mut lone, mut wrong) = (file("f2", 2), file("f1", 1));
    (lone.isrc, wrong.isrc) = (None, Some(isrc(9)));
    for files in [vec![lone], vec![wrong], vec![file("f1", 1), file("f3", 1)]] {
        let d = album_deps();
        enqueue(&d, "r1", recording());
        block_on(run_tick(&d, 0)).unwrap();
        assert_eq!(started_kinds(&d)[0].0, FetchKind::Album);
        complete(&d, "r1", files);
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        let reason = "target_file_missing".to_string();
        assert_eq!(d.store.job("r1").unwrap().state, State::Failed { reason });
        assert!(d.store.notices().is_empty() && d.ingest.submitted.borrow().is_empty());
    }
    let mut d = deps(confirmed_match());
    d.ingest.outcome = Some(IngestStatus::Failed { reason: "x" });
    enqueue(&d, "r2", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r2", vec![file("f1", 1)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let reason = "ingest_failed".to_string();
    assert_eq!(d.store.job("r2").unwrap().state, State::Failed { reason });
    assert!(d.store.notices().is_empty());
}

#[test]
fn auto_popular_jobs_fetch_the_album_but_never_notify() {
    let d = album_deps();
    let auto_id = auto_popular_request_id(&recording());
    let auto = enqueue_request(&d, &auto_id, recording(), Requester::AutoFeed, 0);
    assert_eq!(block_on(auto), Ok(EnqueueOutcome::Queued));
    block_on(run_tick(&d, 0)).unwrap();
    let kinds = started_kinds(&d);
    assert_eq!(kinds, vec![(FetchKind::Album, "alb-1".to_string())]);
    complete(&d, &auto_id, vec![file("f1", 1)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.store.job(&auto_id).unwrap().state, State::Playable);
    assert!(d.store.fulfilled().is_empty() && d.store.notices().is_empty());
}

#[test]
fn a_follow_up_waits_behind_requested_work_and_records_why_it_cannot_be_fetched() {
    let mut d = deps(confirmed_match());
    let missing = with_recording(&mut d, REC2, 2);
    let wanted = follow_up(TargetKind::Recording, &missing.mbid, 0);
    block_on(d.store.insert(&wanted)).unwrap();
    enqueue(&d, "r1", recording());
    let mut member = d.store.job("r1").unwrap();
    member.due_at = POLL_SECS;
    assert_eq!(block_on(d.store.save(&member, 0)), Ok(true));
    block_on(run_tick(&d, 0)).unwrap();
    assert!(started_kinds(&d).is_empty());
    let waiting = d.store.job(&wanted.request_id).unwrap();
    assert_eq!(waiting.last_error.as_deref(), Some("waiting_for_slot"));

    let unmatched = follow_up(TargetKind::Recording, REC3, 0);
    let hints = d.mirror.hints[REC].clone();
    d.mirror.hints.insert(
        REC3.into(),
        TargetHints {
            isrcs: vec![],
            ..hints
        },
    );
    block_on(d.store.insert(&unmatched)).unwrap();
    block_on(run_tick(&d, 0)).unwrap();
    let reason = "not_on_source".to_string();
    let state = d.store.job(&unmatched.request_id).unwrap().state;
    assert_eq!(state, State::Failed { reason });
    assert!(d.store.fulfilled().is_empty() && d.store.notices().is_empty());
}

#[test]
fn a_start_is_never_resent_once_its_outcome_is_unknown() {
    let mut d = deps(confirmed_match());
    d.settings.max_attempts = 1;
    let second = with_recording(&mut d, REC2, 2);
    let retry_after_s = None;
    let cap = MusicSourceError::ConcurrencyCapReached { retry_after_s };
    *d.source.start_errors.borrow_mut() = vec![cap];
    enqueue(&d, "r1", recording());
    enqueue(&d, "r2", second);
    block_on(run_tick(&d, 0)).unwrap();
    let r1 = d.store.job("r1").unwrap();
    assert!(r1.state.holds_source_slot() && r1.state.source_job_id().is_none());
    let r2 = d.store.job("r2").unwrap();
    assert_eq!(r2.last_error.as_deref(), Some("waiting_for_slot"));
    d.source.crash_after_start.set(true);
    let tick = std::panic::AssertUnwindSafe(|| block_on(run_tick(&d, r1.due_at)));
    assert!(std::panic::catch_unwind(tick).is_err());
    assert_eq!(d.source.started.borrow()[0].client_ref.as_str(), "r1");
    *d.source.start_errors.borrow_mut() = vec![MusicSourceError::Timeout];
    block_on(run_tick(&d, r1.due_at + 1)).unwrap();
    let reason = "source_start_unconfirmed".to_string();
    let unconfirmed = State::Failed { reason };
    assert_eq!(d.store.job("r1").unwrap().state, unconfirmed);
    assert_eq!(d.store.job("r2").unwrap().state, unconfirmed);
    assert!(d.source.started.borrow().len() == 1 && d.source.start_errors.borrow().is_empty());
}

#[test]
fn an_album_fetch_claims_only_the_matched_slot() {
    for (pending, state) in [("f1", "ingesting"), ("f2", "ingesting"), ("", "playable")] {
        let mut d = album_deps();
        d.ingest.pending = vec![pending.into()];
        enqueue(&d, "r1", recording());
        block_on(run_tick(&d, 0)).unwrap();
        complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        assert!(d.ingest.submitted.borrow().is_empty(), "checked first");
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        assert_eq!(d.store.job("r1").unwrap().state.as_str(), state);
        assert_eq!(d.store.notices().len(), usize::from(state == "playable"));
        let sent = d.ingest.submitted.borrow();
        let mbids = sent.iter().map(|p| p.file.recording_mbid.as_deref());
        assert!(mbids.eq([Some(REC), None]));
        assert!(sent.iter().all(|p| p.release_mbid.as_deref() == Some(REL)));
    }
}

#[test]
fn files_that_are_not_the_matched_album_wait_and_publish_nothing() {
    let mut d = album_deps();
    d.mirror.reject_albums = true;
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let reason = "not_on_source".to_string();
    assert_eq!(d.store.job("r1").unwrap().state, State::Failed { reason });
    assert!(d.ingest.checked.borrow().is_empty() && d.ingest.submitted.borrow().is_empty());
    assert!(d.store.notices().is_empty());
}

#[test]
fn a_lookalike_on_another_edition_lets_only_the_exact_reference_publish() {
    // The lookalike's audio, as a source that confused the editions would send.
    let cases = [
        (REC, audio_of("f1"), State::Playable),
        (REC, audio_of("lookalike"), not_heard()),
        // The position and even the samples still agree after a catalogue refresh.
        (REC2, audio_of("f1"), not_heard()),
    ];
    for (original, sent, want) in cases {
        let mut d = album_deps();
        let word = |recording: &str| MbListedTrack {
            medium_no: 1,
            track_no: 1,
            recording_mbid: recording.into(),
            title: "Word".into(),
            printed: None,
            length_ms: Some(200_000),
        };
        d.mirror.tracklist = Some(MbTracklist {
            release_mbid: REL.into(),
            artist: "Artist".into(),
            tracks: vec![word(REC)],
            elsewhere: Some(vec![word(REC2)]),
        });
        d.ingest.approved.get_mut(REL).unwrap()[0].recording = original.into();
        d.ingest.decoded.insert("f1".into(), sent);
        enqueue(&d, "r1", recording());
        block_on(run_tick(&d, 0)).unwrap();
        complete(&d, "r1", vec![file("f1", 1)]);
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        assert_eq!(d.store.job("r1").unwrap().state, want);
        let published = d.ingest.submitted.borrow().len();
        assert_eq!(published, usize::from(want == State::Playable));
    }
}

fn not_heard() -> State {
    State::Failed {
        reason: NOT_ON_SOURCE.into(),
    }
}

fn originals(approved: Vec<(placement::At, import::Decoded)>) -> Vec<placement::Reference> {
    approved
        .into_iter()
        .map(|(at, audio)| placement::Reference {
            at,
            recording: if at.1 == 1 { REC } else { REC2 }.into(),
            audio,
        })
        .collect()
}

/// "Dawn" and "Dusk", listed without codes, delivered as f1 and f2 whose tags,
/// lengths and exact samples all fit, with `approved` approved on the release.
fn dawn_and_dusk(approved: Vec<(placement::At, import::Decoded)>) -> Deps {
    let mut d = album_deps();
    let listed = |no, title: &str, recording: &str| MbListedTrack {
        medium_no: 1,
        track_no: no,
        recording_mbid: recording.into(),
        title: title.into(),
        printed: None,
        length_ms: Some(200_000),
    };
    d.mirror.tracklist = Some(MbTracklist {
        release_mbid: REL.into(),
        artist: "Artist".into(),
        tracks: vec![listed(1, "Dawn", REC), listed(2, "Dusk", REC2)],
        elsewhere: Some(Vec::new()),
    });
    for (n, id, title) in [(1, "f1", "Dawn"), (2, "f2", "Dusk")] {
        let heard = HeardTrack {
            title: Some(title.into()),
            length_ms: Some(200_000),
        };
        d.ingest.heard.insert(id.into(), heard);
        d.ingest.decoded.insert(id.into(), samples(n));
    }
    d.ingest.approved.insert(REL.into(), originals(approved));
    d
}

fn samples(n: u8) -> import::Decoded {
    import::Decoded {
        sha256: [n; 32],
        sample_rate: 44_100,
        bits_per_sample: 16,
        channels: 2,
        channel_mask: None,
        samples: 8_820_000,
    }
}

#[test]
fn a_release_without_codes_publishes_only_while_each_file_is_the_audio_approved_at_its_position() {
    let (dawn, dusk, other) = (samples(1), samples(2), samples(3));
    let waits = State::Failed {
        reason: NOT_ON_SOURCE.into(),
    };
    let refused = State::Failed {
        reason: "album_tracklist_mismatch".into(),
    };
    let changed = [
        (None, State::Playable),
        (Some(vec![((1, 1), dawn)]), waits.clone()),
        (Some(vec![((1, 1), dawn), ((1, 2), other)]), waits.clone()),
        (Some(vec![((1, 1), dusk), ((1, 2), dawn)]), waits.clone()),
    ];
    for (approved, state) in changed {
        let mut d = dawn_and_dusk(vec![((1, 1), dawn), ((1, 2), dusk)]);
        d.ingest.pending = vec!["f1".into()];
        d.ingest.reserved.borrow_mut().push("f2".into());
        enqueue(&d, "r1", recording());
        block_on(run_tick(&d, 0)).unwrap();
        complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        // A refused submission is retried later with the proofs it already has.
        assert_eq!(d.store.job("r1").unwrap().state.as_str(), "pulling");
        d.ingest.reserved.borrow_mut().clear();
        let later = d.store.job("r1").unwrap().due_at;
        block_on(run_tick(&d, later)).unwrap();
        assert_eq!(d.store.job("r1").unwrap().state.as_str(), "ingesting");
        // The approval changes while ingest still holds f1.
        if let Some(approved) = approved {
            d.ingest.approved.insert(REL.into(), originals(approved));
        }
        d.ingest.pending.clear();
        block_on(run_tick(&d, later + POLL_SECS)).unwrap();
        let playable = state == State::Playable;
        assert_eq!(d.store.job("r1").unwrap().state, state);
        assert_eq!(d.ingest.released.borrow().len(), usize::from(playable) * 2);
    }
    // Nothing approved, or each file carrying the other position's samples:
    // nothing is sent.
    for (approved, state) in [
        (vec![], waits),
        (vec![((1, 1), dusk), ((1, 2), dawn)], refused),
    ] {
        let d = dawn_and_dusk(approved);
        enqueue(&d, "r1", recording());
        block_on(run_tick(&d, 0)).unwrap();
        complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        assert_eq!(d.store.job("r1").unwrap().state, state);
        assert!(d.ingest.submitted.borrow().is_empty());
    }
}

#[test]
fn a_claim_that_names_something_else_or_does_not_read_holds_the_approved_samples() {
    use placement::{Claim, Code};
    let named_elsewhere = Code {
        claim: Claim::Isrc,
        code: "GBAAA0000009".into(),
        of: REC.into(),
    };
    let refused = Some("album_tracklist_mismatch");
    for (id, tags, held) in [
        ("f1", &[("ISRC", "GBAAA0000009")][..], refused),
        ("f2", &[("DISCNUMBER", "1"), ("DISCNUMBER", "2")], refused),
        ("f1", &[("ISRC", "XX")], Some(NOT_ON_SOURCE)),
        // The same code fits the other recording, and the disc reads as 1.
        (
            "f2",
            &[("ISRC", "GBAAA0000009"), ("DISCNUMBER", "01")],
            None,
        ),
    ] {
        let mut d = dawn_and_dusk(vec![((1, 1), samples(1)), ((1, 2), samples(2))]);
        d.mirror.misnamed = vec![named_elsewhere.clone()];
        let tags = tags.iter().map(|(n, v)| (n.to_string(), v.to_string()));
        d.ingest.tags.insert(id.into(), tags.collect());
        enqueue(&d, "r1", recording());
        block_on(run_tick(&d, 0)).unwrap();
        complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        let job = d.store.job("r1").unwrap().state;
        match held {
            Some(reason) => {
                let reason = reason.into();
                assert_eq!(job, State::Failed { reason }, "{id}");
                assert!(d.ingest.submitted.borrow().is_empty());
            }
            None => {
                let State::Pulling { files, .. } = job else {
                    panic!("{id}: {job:?}");
                };
                assert!(files.iter().all(|f| f.proof.is_some()), "both files proven");
            }
        }
    }
}

#[test]
fn a_held_delivery_is_judged_again_each_week_until_the_source_corrects_it() {
    let mut d = dawn_and_dusk(vec![((1, 1), samples(1)), ((1, 2), samples(2))]);
    let two_discs = [("DISCNUMBER", "1"), ("DISCNUMBER", "2")];
    let two_discs = two_discs.map(|(n, v)| (n.to_owned(), v.to_owned()));
    d.ingest.tags.insert("f2".into(), two_discs.to_vec());
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
    let ticks = |d: &Deps, from: i64| {
        for tick in 0..12 {
            block_on(run_tick(d, from + tick * POLL_SECS)).unwrap();
        }
    };
    let held = State::Failed {
        reason: "album_tracklist_mismatch".into(),
    };
    let downloads = |d: &Deps| d.ingest.checked.borrow().len();
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let first = d.store.job("r1").unwrap();
    assert_eq!(
        (first.state.clone(), first.due_at),
        (held.clone(), POLL_SECS + RECHECK_SECS)
    );
    // Within the week nothing is asked or downloaded again.
    ticks(&d, 2 * POLL_SECS);
    assert_eq!(d.store.job("r1").unwrap(), first);
    assert_eq!(downloads(&d), 2);
    // A week on the unchanged file is downloaded once and held for another week.
    let week = first.due_at;
    ticks(&d, week);
    let again = d.store.job("r1").unwrap();
    assert_eq!(again.state, held);
    assert!(again.due_at > week + RECHECK_SECS - 1);
    assert_eq!(downloads(&d), 4);
    assert!(d.ingest.submitted.borrow().is_empty() && d.store.notices().is_empty());
    // Once the source corrects it, the next week fulfils the request once.
    d.ingest.tags.remove("f2");
    ticks(&d, again.due_at);
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    assert_eq!(d.store.notices().len(), 1);
}

#[test]
fn a_transient_proof_read_preserves_the_job_and_releases_once_on_retry() {
    for lookup in ["serving", "approved", "stored"] {
        let mut d = dawn_and_dusk(vec![((1, 1), samples(1)), ((1, 2), samples(2))]);
        let error = super::pull::retry("lookup_timeout");
        if lookup == "serving" {
            d.ingest.held.insert("f1".into(), "mf-1".into());
            d.ingest.audio_error.set(Some(error.clone()));
        } else {
            d.ingest.pending.push("f1".into());
        }
        enqueue(&d, "r1", recording());
        block_on(run_tick(&d, 0)).unwrap();
        complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        if lookup != "serving" {
            block_on(run_tick(&d, POLL_SECS)).unwrap();
            assert_eq!(d.store.job("r1").unwrap().state.as_str(), "ingesting");
            d.ingest.pending.clear();
            if lookup == "approved" {
                d.ingest.approval_error.set(Some(error));
            } else {
                d.ingest.audio_error.set(Some(error));
            }
            block_on(run_tick(&d, 2 * POLL_SECS)).unwrap();
        }
        let job = d.store.job("r1").unwrap();
        assert_eq!(
            job.last_error.as_deref(),
            Some("lookup_timeout"),
            "{lookup}"
        );
        assert_eq!(
            job.state.as_str(),
            if lookup == "serving" {
                "pulling"
            } else {
                "ingesting"
            }
        );
        assert!(job.due_at < RECHECK_SECS);
        assert!(d.ingest.released.borrow().is_empty());
        for tick in 0..3 {
            block_on(run_tick(&d, job.due_at + tick * POLL_SECS)).unwrap();
        }
        assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
        assert_eq!(d.ingest.released.borrow().len(), 2);
        assert_eq!(d.store.notices().len(), 1);
    }
}

#[test]
fn a_file_already_held_at_its_position_completes_nothing_unless_approved_audio_holds_it() {
    let (dawn, dusk) = (samples(1), samples(2));
    let waits = State::Failed {
        reason: NOT_ON_SOURCE.into(),
    };
    // An owner holds both files at the positions their tags name, confirmed by
    // listening; nothing here heard them.
    for (approved, state, released) in [
        (vec![], waits.clone(), 0),
        (vec![((1, 1), dawn)], waits, 0),
        (vec![((1, 1), dawn), ((1, 2), dusk)], State::Playable, 2),
    ] {
        let mut d = dawn_and_dusk(approved);
        let held = [("f1", "mf-1"), ("f2", "mf-2")].map(|(f, t)| (f.to_owned(), t.to_owned()));
        d.ingest.held.extend(held);
        enqueue(&d, "r1", recording());
        block_on(run_tick(&d, 0)).unwrap();
        complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
        for tick in 1..=3 {
            block_on(run_tick(&d, tick * POLL_SECS)).unwrap();
        }
        assert_eq!(d.store.job("r1").unwrap().state, state);
        assert_eq!(d.ingest.released.borrow().len(), released);
        assert_eq!(d.store.notices().len(), released / 2);
    }
}

#[test]
fn an_unmatched_album_names_the_song_by_its_isrc_and_never_by_position() {
    let coded = |id: &str, code: Option<u32>| JobFile {
        isrc: code.map(isrc),
        ..file(id, 1)
    };
    for (song, files) in [
        (Some(1), vec![coded("f1", None), file("f2", 2)]),
        (None, vec![coded("f1", None), file("f2", 2)]),
        (None, vec![coded("f1", Some(1)), file("f2", 2)]),
        (Some(1), vec![coded("f1", Some(1)), coded("f2", Some(9))]),
    ] {
        let mut d = album_deps();
        d.mirror.reject_albums = true;
        let found = d.source.results.get_mut("GBAAA0000001").unwrap();
        found[0].isrc = song.map(isrc);
        enqueue(&d, "r1", recording());
        block_on(run_tick(&d, 0)).unwrap();
        assert_eq!(started_kinds(&d)[0].0, FetchKind::Album);
        complete(&d, "r1", files);
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        // Whole-release matching rejects unmatched albums before pulling any file.
        assert_eq!(d.store.job("r1").unwrap().state, not_heard());
        assert!(d.ingest.submitted.borrow().is_empty() && d.store.notices().is_empty());
    }
}

#[test]
fn a_matched_album_still_names_the_song_without_an_isrc_and_a_single_track_rematches() {
    let mut d = album_deps();
    let uncoded = JobFile {
        isrc: None,
        ..file("f1", 1)
    };
    verified(&mut d, REL, std::slice::from_ref(&uncoded));
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    assert_eq!(started_kinds(&d)[0].0, FetchKind::Album);
    complete(&d, "r1", vec![uncoded]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    let sent = d.ingest.submitted.borrow();
    assert_eq!(sent[0].file.recording_mbid.as_deref(), Some(REC));

    let d = deps(confirmed_match());
    let chosen = Chosen {
        release_mbid: Some(REL.into()),
        recording_mbid: Some(REC.into()),
        candidate: Candidate {
            source_id: "t1".into(),
            album_source_id: Some("alb-1".into()),
            isrc: Some(isrc(1).as_str().into()),
            upc: None,
            artist: "Artist".into(),
            title: "Song".into(),
            album: None,
            duration_ms: None,
            disc_number: Some(1),
            track_number: Some(1),
        },
        by_barcode: false,
    };
    let legacy = FulfilmentJob {
        request_id: "r2".into(),
        target: recording(),
        origin: Origin::Human,
        priority: 0,
        state: State::Fetching {
            scope: FetchScope::Track,
            chosen,
            source_job_id: Some("sj-track-r2".into()),
            slot_reserved: true,
        },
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
    };
    assert_eq!(block_on(d.store.insert(&legacy)), Ok(true));
    d.source.jobs.borrow_mut().insert(
        "sj-track-r2".into(),
        FetchJob {
            job_id: JobId::parse("sj-track-r2").unwrap(),
            kind: FetchKind::Track,
            source_id: SourceId::parse("t1").unwrap(),
            state: JobState::Completed {
                files: vec![JobFile {
                    isrc: None,
                    ..file("f1", 1)
                }],
            },
        },
    );
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let job = d.store.job("r2").unwrap();
    assert_eq!(job.state.as_str(), "fetching", "{job:?}");
    assert_eq!(
        started_kinds(&d),
        vec![(FetchKind::Album, "alb-1".to_string())]
    );
    assert!(d.ingest.submitted.borrow().is_empty());
}

#[test]
fn an_album_of_a_sibling_edition_is_tagged_to_it_and_drops_extra_files() {
    const EDITION: &str = "e0e0e0e0-0000-4000-8000-000000000009";
    let mut d = album_deps();
    d.mirror.album_edition = Some(AlbumMatch {
        release_mbid: EDITION.into(),
        positions: vec![(1, 1)],
        same_edition: false,
    });
    verified(&mut d, EDITION, &[at("f1", 1, 1)]);
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    let sent = d.ingest.submitted.borrow();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].release_mbid.as_deref(), Some(EDITION));
    drop(sent);
    let release = Target {
        kind: TargetKind::Release,
        mbid: REL.into(),
    };
    enqueue(&d, "r2", release);
    block_on(run_tick(&d, 2 * POLL_SECS)).unwrap();
    complete(&d, "r2", vec![file("f1", 1), file("f2", 2)]);
    block_on(run_tick(&d, 3 * POLL_SECS)).unwrap();
    let reason = "album_tracklist_mismatch".to_string();
    assert_eq!(
        d.store.job("r2").unwrap().state,
        State::Failed { reason },
        "another edition's files never fill a release request"
    );
}

#[test]
fn a_pull_error_keeps_issued_tickets_and_an_expired_link_retries() {
    let d = album_deps();
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let expired = MusicSourceError::LinkExpired;
    d.source
        .link_errors
        .borrow_mut()
        .insert("f2".into(), expired);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let job = d.store.job("r1").unwrap();
    let State::Pulling { files, .. } = &job.state else {
        panic!("{job:?}")
    };
    let tickets: Vec<_> = files.iter().map(|f| f.ticket.is_some()).collect();
    assert_eq!(tickets, [true, false]);
    let error = job.last_error.as_deref();
    assert_eq!((job.attempts, error), (1, Some("link_expired")));
    block_on(run_tick(&d, job.due_at)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    let links = d.source.links.borrow();
    let asked: Vec<_> = links.iter().map(|l| l.0.clone()).collect();
    assert_eq!(asked, ["f1", "f2", "f1", "f2", "f2"]);
}

#[test]
fn a_refused_link_drops_the_sibling_staged_in_the_same_step() {
    for error in [
        MusicSourceError::Unauthorized,
        MusicSourceError::BadResponse("unsafe url"),
    ] {
        let mut d = album_deps();
        d.ingest.stage_submissions = true;
        enqueue(&d, "r1", recording());
        block_on(run_tick(&d, 0)).unwrap();
        complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        d.source.link_errors.borrow_mut().insert("f2".into(), error);
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        assert_eq!(&*d.ingest.unstaged.borrow(), &["r1:f1"]);
        assert!(d.ingest.released.borrow().is_empty());
    }
}

#[test]
fn a_malformed_or_disallowed_link_ends_the_job_and_publishes_none_of_the_release() {
    // Refused while the files are checked, and once one of them is stored.
    for (passes, stored) in [(0, 0), (1, 1)] {
        let d = album_deps();
        enqueue(&d, "r1", recording());
        block_on(run_tick(&d, 0)).unwrap();
        complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
        for _ in 0..passes {
            block_on(run_tick(&d, POLL_SECS)).unwrap();
        }
        let unsafe_url = MusicSourceError::BadResponse("signed url is not on the source origin");
        (d.source.link_errors.borrow_mut()).insert("f2".into(), unsafe_url);
        for tick in 1..=60 {
            block_on(run_tick(&d, tick * POLL_SECS)).unwrap();
        }
        let reason = "link_unusable".to_string();
        assert_eq!(d.store.job("r1").unwrap().state, State::Failed { reason });
        let links = d.source.links.borrow();
        let asked = links.iter().filter(|(id, _)| id == "f2").count();
        assert_eq!(asked, passes + 1, "the refused link is not asked for again");
        assert_eq!(d.ingest.submitted.borrow().len(), stored);
        assert!(d.ingest.released.borrow().is_empty() && d.store.notices().is_empty());
        assert_eq!(d.source.started.borrow().len(), 1);
    }
}

#[test]
fn an_expired_link_while_checking_keeps_the_files_already_checked() {
    let d = album_deps();
    let expired = MusicSourceError::LinkExpired;
    d.source
        .link_errors
        .borrow_mut()
        .insert("f2".into(), expired);
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let job = d.store.job("r1").unwrap();
    let State::Pulling { files, .. } = &job.state else {
        panic!("{job:?}")
    };
    let checked: Vec<_> = files.iter().map(|f| f.checked).collect();
    assert_eq!(checked, [true, false]);
    assert!(files.iter().all(|f| f.ticket.is_none()));
    assert_eq!(job.last_error.as_deref(), Some("link_expired"));
    assert!(d.ingest.submitted.borrow().is_empty());
    block_on(run_tick(&d, job.due_at)).unwrap();
    assert!(
        d.ingest.submitted.borrow().is_empty(),
        "checked before any publish"
    );
    block_on(run_tick(&d, job.due_at)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
}

#[test]
fn a_position_that_stops_serving_after_the_check_never_publishes_its_file_unheard() {
    let d = album_deps();
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    // f1's position already plays from an earlier delivery when it is checked.
    let earlier = PulledFile {
        request_id: "r1".into(),
        source_job_id: "sj-earlier".into(),
        link: super::pull_tests::link("https://src.example/f/1"),
        file: FileProgress {
            file_id: "f1".into(),
            isrc: None,
            disc_number: Some(1),
            track_number: Some(1),
            bytes: Some(1024),
            sha256: None,
            recording_mbid: None,
            ticket: None,
            status: FileStatus::Pending,
            checked: false,
            proof: None,
            staged: None,
        },
        release_mbid: None,
    };
    d.ingest.submitted.borrow_mut().push(earlier);
    complete(&d, "r1", vec![file("f1", 1), file("f2", 2), file("f3", 3)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    // It stops serving before the files are published.
    d.ingest.submitted.borrow_mut().clear();
    for _ in 0..3 {
        block_on(run_tick(&d, POLL_SECS)).unwrap();
    }
    let heard = d.ingest.checked.borrow();
    let published: Vec<_> = d
        .ingest
        .submitted
        .borrow()
        .iter()
        .map(|f| f.file.file_id.clone())
        .collect();
    assert!(!published.is_empty(), "the heard files still publish");
    for id in &published {
        assert!(heard.contains(id), "{id} was published without being heard");
    }
}

#[test]
fn a_reserved_digest_waits_without_spending_an_attempt() {
    let d = album_deps();
    d.ingest.reserved.borrow_mut().push("f2".into());
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    let files = (1..=5).map(|n| file(&format!("f{n}"), n));
    complete(&d, "r1", files.collect());
    for _ in 0..3 {
        // Five files check two at a time before anything is published.
        block_on(run_tick(&d, POLL_SECS)).unwrap();
    }
    assert!(d.ingest.submitted.borrow().is_empty());
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let job = d.store.job("r1").unwrap();
    let error = job.last_error.as_deref();
    assert_eq!((job.attempts, error), (0, Some(DIGEST_RESERVED)));
    assert_eq!(job.due_at, POLL_SECS + 600);
    assert_eq!(
        block_on(d.store.jobs_pulling()),
        Ok(0),
        "a lease wait holds no pull lane"
    );
    let late = job.updated_at + 3600;
    block_on(run_tick(&d, late)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert!(matches!(job.state, State::Pulling { .. }), "{job:?}");
    d.ingest.reserved.borrow_mut().clear();
    *d.clock.borrow_mut() = vec![job.due_at as u64 + 240];
    block_on(run_tick(&d, job.due_at)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert_eq!(job.last_error, None);
    assert_eq!(block_on(d.store.jobs_pulling()), Ok(1));
    *d.clock.borrow_mut() = vec![job.due_at as u64];
    block_on(run_tick(&d, job.due_at)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
}

#[test]
fn a_tick_pulls_pairs_until_its_window_closes_and_an_oversized_album_fails() {
    let mut d = album_deps();
    // Every file at track 2 is that position's reference audio.
    for n in 2..=100 {
        d.ingest.decoded.insert(format!("f{n}"), audio_of("f2"));
    }
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    let files = (1..=100).map(|n| file(&format!("f{n}"), 1 + u32::from(n > 1)));
    complete(&d, "r1", files.collect());
    *d.clock.borrow_mut() = vec![POLL_SECS as u64 + 240];
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let job = d.store.job("r1").unwrap();
    let State::Pulling { files, .. } = &job.state else {
        panic!("{job:?}")
    };
    assert_eq!(files.iter().filter(|f| f.checked).count(), 2);
    *d.clock.borrow_mut() = vec![POLL_SECS as u64];
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.ingest.submitted.borrow().len(), 100);
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    let d = album_deps();
    enqueue(&d, "r2", recording());
    block_on(run_tick(&d, 0)).unwrap();
    let files = (0..101).map(|n| file(&format!("f{n}"), 1)).collect();
    complete(&d, "r2", files);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let reason = "too_many_files".to_string();
    assert_eq!(d.store.job("r2").unwrap().state, State::Failed { reason });
}

#[test]
fn a_pull_past_its_deadline_fails_retryably_and_stops_counting() {
    let d = album_deps();
    let expired = MusicSourceError::LinkExpired;
    d.source
        .link_errors
        .borrow_mut()
        .insert("f1".into(), expired);
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r1", vec![file("f1", 1)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert_eq!(job.state.as_str(), "pulling");
    assert_eq!(block_on(d.store.jobs_pulling()), Ok(1));
    block_on(run_tick(&d, job.updated_at + 7800)).unwrap();
    let reason = "pull_overdue".to_string();
    assert_eq!(d.store.job("r1").unwrap().state, State::Failed { reason });
    assert_eq!(block_on(d.store.jobs_pulling()), Ok(0));
}

#[test]
fn a_stalled_file_times_out_keeps_issued_tickets_and_fails_after_its_attempts() {
    let mut d = album_deps();
    d.ingest.stalled = vec!["f2".into()];
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let job = d.store.job("r1").unwrap();
    let State::Pulling { files, .. } = &job.state else {
        panic!("{job:?}")
    };
    let tickets: Vec<_> = files.iter().map(|f| f.ticket.is_some()).collect();
    assert_eq!(tickets, [true, false]);
    let error = job.last_error.as_deref();
    assert_eq!((job.attempts, error), (1, Some("pull_timed_out")));
    *d.clock.borrow_mut() = vec![job.due_at as u64 + 200];
    block_on(run_tick(&d, job.due_at)).unwrap();
    assert_eq!(*d.cut_off.borrow(), [480, 280]);
    for _ in 2..d.settings.max_attempts {
        let due = d.store.job("r1").unwrap().due_at;
        block_on(run_tick(&d, due)).unwrap();
    }
    let reason = "pull_timed_out".to_string();
    assert_eq!(d.store.job("r1").unwrap().state, State::Failed { reason });
    assert_eq!(block_on(d.store.jobs_pulling()), Ok(0));
    assert_eq!(d.ingest.submitted.borrow().len(), 1);
}

#[test]
fn the_next_source_job_starts_while_one_album_is_pulled_but_not_behind_two() {
    let mut d = deps(confirmed_match());
    let second = with_recording(&mut d, REC2, 2);
    let third = with_recording(&mut d, REC3, 3);
    let stuck = |d: &Deps, id: &str| {
        let expired = MusicSourceError::LinkExpired;
        d.source.link_errors.borrow_mut().insert(id.into(), expired);
    };
    enqueue(&d, "r1", recording());
    enqueue(&d, "r2", second);
    enqueue(&d, "r3", third);
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r1", vec![file("f1", 1)]);
    stuck(&d, "f1");
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state.as_str(), "pulling");
    assert!(d.store.job("r2").unwrap().state.source_job_id().is_some());
    complete(&d, "r2", vec![file("f2", 2)]);
    stuck(&d, "f2");
    block_on(run_tick(&d, 2 * POLL_SECS)).unwrap();
    assert_eq!(block_on(d.store.jobs_pulling()), Ok(2));
    assert_eq!(d.source.started.borrow().len(), 2);
}

#[test]
fn a_tick_steps_sixteen_due_jobs_slot_holders_first_and_the_next_tick_the_seventeenth() {
    let d = deps(confirmed_match());
    // The slot's holder is the last by priority, and `w00` is the last due of
    // the sixteen requests behind it.
    let holder = auto_popular_request_id(&recording());
    let auto = enqueue_request(&d, &holder, recording(), Requester::AutoFeed, 0);
    assert_eq!(block_on(auto), Ok(EnqueueOutcome::Queued));
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, &holder, vec![file("f1", 1)]);
    let mut ids = vec![holder.clone()];
    for n in 0..16 {
        let mut target = recording();
        target.mbid = format!("{n:08}-0000-4000-8000-000000000000");
        let (id, asked) = (format!("w{n:02}"), POLL_SECS - n);
        let queued = enqueue_request(&d, &id, target, Requester::SuperAdmin, asked);
        assert_eq!(block_on(queued), Ok(EnqueueOutcome::Queued));
        ids.push(id);
    }
    let stepped = |now| {
        let jobs = || ids.iter().map(|id| d.store.job(id).unwrap());
        let before: Vec<_> = jobs().collect();
        block_on(run_tick(&d, now)).unwrap();
        let changed = jobs().zip(before).filter(|(job, before)| job != before);
        changed.map(|(job, _)| job.request_id).collect::<Vec<_>>()
    };
    let mut first = ids.clone();
    first.retain(|id| id != "w00");
    assert_eq!(first.len(), 16);
    assert_eq!(stepped(POLL_SECS), first);
    assert_eq!(stepped(2 * POLL_SECS), [holder, "w00".into()]);
}

#[test]
fn an_overdue_fetch_keeps_its_slot_and_an_overdue_ingest_fails() {
    const DAYS_2: i64 = 2 * 86_400;
    let d = deps(confirmed_match());
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().updated_at, 0);
    block_on(run_tick(&d, DAYS_2)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert!(job.state.holds_source_slot());
    assert_eq!(job.last_error.as_deref(), Some("fetch_overdue"));
    assert_eq!((job.due_at, job.updated_at), (DAYS_2 + 3600, 0));
    complete(&d, "r1", vec![file("f1", 1)]);
    block_on(run_tick(&d, job.due_at)).unwrap();
    block_on(run_tick(&d, job.due_at)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    let mut d = deps(confirmed_match());
    d.ingest.pending = vec!["f1".into()];
    enqueue(&d, "r2", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r2", vec![file("f1", 1)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let (retryable, code) = (true, "ingest_busy");
    for at in [2 * POLL_SECS, 3 * POLL_SECS, POLL_SECS + DAYS_2] {
        let busy = (at > 2 * POLL_SECS).then_some(HandoffError { retryable, code });
        d.ingest.poll_errors.borrow_mut().extend(busy);
        let job = d.store.job("r2").unwrap();
        let phase = (job.updated_at, job.state.as_str());
        assert_eq!(phase, (POLL_SECS, "ingesting"));
        block_on(run_tick(&d, at.max(job.due_at))).unwrap();
    }
    let reason = "ingest_overdue".to_string();
    assert_eq!(d.store.job("r2").unwrap().state, State::Failed { reason });
}

#[test]
fn only_a_matching_cancellation_frees_the_slot_for_another_request() {
    let mut d = deps(confirmed_match());
    d.settings.max_simultaneous = 1;
    let other = with_recording(&mut d, REC2, 2);
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    let mut reply = d.source.jobs.borrow()["sj-r1"].clone();
    reply.state = nntune_music_source::JobState::Cancelled;
    let mut wrong = reply.clone();
    wrong.source_id = SourceId::parse("another").unwrap();
    d.source.jobs.borrow_mut().insert("sj-r1".into(), wrong);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(block_on(d.store.source_slots_held()), Ok(1));

    let due = d.store.job("r1").unwrap().due_at;
    d.source.jobs.borrow_mut().insert("sj-r1".into(), reply);
    enqueue(&d, "r2", other);
    block_on(run_tick(&d, due)).unwrap();
    let reason = "source_job_failed".to_string();
    assert_eq!(d.store.job("r1").unwrap().state, State::Failed { reason });
    assert_eq!(
        d.store.job("r2").unwrap().state.source_job_id(),
        Some("sj-r2")
    );
    assert_eq!(block_on(on_source_callback(&d, "sj-r1", due)), Ok(false));
    assert_eq!(block_on(d.store.source_slots_held()), Ok(1));
    assert!(d.ingest.submitted.borrow().is_empty() && d.store.notices().is_empty());
}

#[test]
fn a_refused_status_read_keeps_the_slot_until_the_source_reports_the_end() {
    use nntune_music_source::JobState;
    const DAY: i64 = 86_400;
    let ends = [
        (
            JobState::Completed {
                files: vec![file("f1", 1)],
            },
            State::Playable,
        ),
        (
            JobState::Failed {
                reason: String::new(),
            },
            State::Failed {
                reason: "source_job_failed".into(),
            },
        ),
        (
            JobState::Cancelled,
            State::Failed {
                reason: "source_job_failed".into(),
            },
        ),
    ];
    for refused in [
        MusicSourceError::Unauthorized,
        MusicSourceError::BadRequest,
        MusicSourceError::NotFound,
    ] {
        for (end, want) in &ends {
            let mut d = deps(confirmed_match());
            let other = with_recording(&mut d, REC2, 2);
            enqueue(&d, "r1", recording());
            block_on(run_tick(&d, 0)).unwrap();
            enqueue(&d, "r2", other);
            *d.source.status_errors.borrow_mut() = vec![refused.clone(); 100];
            for tick in 1..=DAY / POLL_SECS {
                block_on(run_tick(&d, tick * POLL_SECS)).unwrap();
                let held = block_on(d.store.source_slots_held());
                assert_eq!(held, Ok(1), "{refused:?}");
            }
            assert_eq!(d.source.started.borrow().len(), 1, "{refused:?}");
            let reads = 100 - d.source.status_errors.borrow().len();
            assert!((24..=30).contains(&reads), "backs off to hourly: {reads}");

            d.source.status_errors.borrow_mut().clear();
            d.source.jobs.borrow_mut().get_mut("sj-r1").unwrap().state = end.clone();
            for tick in 0..=60 {
                block_on(run_tick(&d, DAY + tick * POLL_SECS)).unwrap();
            }
            assert_eq!(d.store.job("r1").unwrap().state, *want, "{refused:?}");
            let started = d.source.started.borrow();
            let started: Vec<_> = started.iter().map(|r| r.client_ref.as_str()).collect();
            assert_eq!(started, ["r1", "r2"], "{refused:?}");
            assert_eq!(block_on(d.store.source_slots_held()), Ok(1));
        }
    }
}

#[test]
fn a_status_naming_another_item_fails_the_job() {
    for (kind, id) in [(FetchKind::Track, "t9"), (FetchKind::Album, "t1")] {
        let d = deps(confirmed_match());
        enqueue(&d, "r1", recording());
        block_on(run_tick(&d, 0)).unwrap();
        complete(&d, "r1", vec![file("f1", 1)]);
        if let Some(job) = d.source.jobs.borrow_mut().get_mut("sj-r1") {
            (job.kind, job.source_id) = (kind, SourceId::parse(id).unwrap());
        }
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        let reason = "source_job_mismatch".to_string();
        assert_eq!(d.store.job("r1").unwrap().state, State::Failed { reason });
        assert!(d.ingest.submitted.borrow().is_empty());
    }
}

#[test]
fn a_failed_sibling_fails_the_job_instead_of_publishing_part_of_a_release() {
    for files in [["f1", "f2"], ["f2", "f1"]] {
        let mut d = album_deps();
        d.ingest.broken = vec!["f2".into()];
        let hints = d.mirror.hints[REC].clone();
        d.mirror.hints.insert(HEX.into(), hints);
        let mut upper = album_on(REL);
        if let MatchOutcome::Match { recording_mbid, .. } = &mut upper {
            *recording_mbid = HEX.to_uppercase();
        }
        d.mirror.outcomes.insert(format!("t1@{UPC}/1"), upper);
        let mut target = recording();
        target.mbid = HEX.into();
        enqueue(&d, "r1", target);
        block_on(run_tick(&d, 0)).unwrap();
        let n = |f: &str| f[1..].parse().unwrap();
        complete(&d, "r1", files.iter().map(|f| file(f, n(f))).collect());
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        let reason = "ingest_failed".to_string();
        assert_eq!(d.store.job("r1").unwrap().state, State::Failed { reason });
        assert!(d.store.notices().is_empty());
    }
}

#[test]
fn a_link_expired_on_arrival_is_never_handed_off() {
    let mut d = deps(confirmed_match());
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r1", vec![file("f1", 1)]);
    (d.clock, d.source.link_expiry) = (vec![1_000, 900, 900].into(), Some(1_000));
    block_on(run_tick(&d, 900)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert_eq!(job.state.as_str(), "pulling");
    assert_eq!(job.last_error.as_deref(), Some("link_expired"));
    assert!(d.ingest.submitted.borrow().is_empty());
}

#[test]
fn a_job_not_on_the_source_is_matched_again_after_a_week() {
    let mut d = deps(confirmed_match());
    d.source.results.clear();
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    let parked = d.store.job("r1").unwrap();
    let reason = "not_on_source".to_string();
    assert_eq!(parked.state, State::Failed { reason });
    assert_eq!(parked.due_at, 7 * 86_400);

    block_on(run_tick(&d, 7 * 86_400 - 1)).unwrap();
    assert_eq!(d.store.job("r1").unwrap(), parked);

    d.source
        .results
        .insert("GBAAA0000001".into(), vec![barcoded("t1", 1)]);
    block_on(run_tick(&d, 7 * 86_400)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert_eq!(job.state.as_str(), "fetching");
    assert_eq!(job.created_at, 7 * 86_400);
}

/// An earlier build fetched single tracks. Such a delivery can't publish on
/// its own, so its job moves on to the whole release at once, not in a week.
#[test]
fn a_single_track_fetch_in_flight_at_deploy_moves_on_to_its_album() {
    let d = deps(confirmed_match());
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    let mut earlier = d.source.jobs.borrow_mut().remove("sj-r1").unwrap();
    d.source.started.borrow_mut().clear();
    (earlier.kind, earlier.source_id) = (FetchKind::Track, SourceId::parse("t1").unwrap());
    earlier.state = nntune_music_source::JobState::Completed {
        files: vec![file("f1", 1)],
    };
    let id = "sj-track".to_owned();
    earlier.job_id = nntune_music_source::JobId::parse(&id).unwrap();
    d.source.jobs.borrow_mut().insert(id.clone(), earlier);
    let mut job = d.store.job("r1").unwrap();
    if let State::Fetching {
        scope,
        source_job_id,
        ..
    } = &mut job.state
    {
        (*scope, *source_job_id) = (FetchScope::Track, Some(id));
    }
    assert_eq!(block_on(d.store.save(&job, job.version)), Ok(true));

    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert_eq!(job.state.as_str(), "fetching", "{job:?}");
    let album = vec![(FetchKind::Album, "alb-1".to_string())];
    assert_eq!(started_kinds(&d), album);
    assert!(d.ingest.submitted.borrow().is_empty());
    complete(&d, "r1", vec![file("f1", 1)]);
    for tick in [2, 3] {
        block_on(run_tick(&d, tick * POLL_SECS)).unwrap();
    }
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    assert_eq!(d.store.notices(), vec!["r1".to_string()]);
}
