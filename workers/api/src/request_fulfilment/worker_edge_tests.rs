use nntune_music_source::{FetchKind, MatchBasis, MatchOutcome, MusicSourceError, SourceId, Upc};

use super::fixtures::{block_on, deps, enqueue, isrc_match, recording, track, Deps, REC, REL};
use super::matching_tests::album_on;
use super::worker_tests::{complete, file, started_kinds};
use super::*;

const HEX: &str = "abcdef12-3456-4789-8abc-def123456789";
const REC2: &str = "33333333-3333-4333-8333-333333333333";

/// Adds a second recording, found as `t2` by its own ISRC.
fn with_second(d: &mut Deps) -> Target {
    let mut hints = d.mirror.hints[REC].clone();
    hints.isrcs = vec!["GBAAA0000002".into()];
    d.mirror.hints.insert(REC2.into(), hints);
    let found = vec![track("t2", 2)];
    d.source.results.insert("GBAAA0000002".into(), found);
    let recording_mbid = REC2.into();
    let basis = MatchBasis::Isrc;
    let outcome = MatchOutcome::RecordingMatch {
        recording_mbid,
        basis,
    };
    d.mirror.outcomes.insert("t2".into(), outcome);
    let kind = TargetKind::Recording;
    Target {
        kind,
        mbid: REC2.into(),
    }
}

/// A full-album request whose barcode evidence confirms the release.
fn album_deps() -> Deps {
    let mut d = deps(isrc_match());
    d.settings.fetch_full_album = true;
    let mut t1 = track("t1", 1);
    t1.upc = Some(Upc::parse("012345678905").unwrap());
    d.source.results.insert("GBAAA0000001".into(), vec![t1]);
    let key = "t1@012345678905/1".to_string();
    d.mirror.outcomes.insert(key, album_on(REL));
    d
}

#[test]
fn a_missing_target_file_or_failed_ingest_fails_without_notice() {
    // An album's only file, at another position and without an ISRC, is not the target.
    let d = album_deps();
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    assert_eq!(started_kinds(&d)[0].0, FetchKind::Album);
    let mut other = file("f2", 2);
    other.isrc = None;
    complete(&d, "r1", vec![other]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let reason = "target_file_missing".to_string();
    assert_eq!(d.store.job("r1").unwrap().state, State::Failed { reason });
    assert!(d.store.notices().is_empty());
    let mut d = deps(isrc_match());
    d.ingest.outcome = Some(IngestStatus::Failed { reason: "x" });
    enqueue(&d, "r2", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r2", vec![file("f1", 1)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let reason = "ingest_failed".to_string();
    assert_eq!(d.store.job("r2").unwrap().state, State::Failed { reason });
    assert!(d.store.notices().is_empty());
}

#[test]
fn a_disabled_worker_does_nothing() {
    let mut d = deps(isrc_match());
    enqueue(&d, "r1", recording());
    d.settings.enabled = false;
    assert_eq!(block_on(run_tick(&d, 0)), Ok(TickReport::default()));
    assert_eq!(d.store.job("r1").unwrap().state, State::Queued);
}

#[test]
fn auto_popular_jobs_never_widen_or_notify() {
    let mut d = deps(isrc_match());
    d.settings.fetch_full_album = true;
    let auto_id = auto_popular_request_id(&recording());
    let auto = enqueue_request(&d, &auto_id, recording(), Requester::AutoFeed, 0);
    assert_eq!(block_on(auto), Ok(EnqueueOutcome::Queued));
    block_on(run_tick(&d, 0)).unwrap();
    assert_eq!(
        started_kinds(&d),
        vec![(FetchKind::Track, "t1".to_string())]
    );
    complete(&d, &auto_id, vec![file("f1", 1)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.store.job(&auto_id).unwrap().state, State::Playable);
    assert!(d.store.fulfilled().is_empty() && d.store.notices().is_empty());
}

#[test]
fn a_start_error_keeps_its_slot_unless_the_source_rejects_it() {
    let mut d = deps(isrc_match());
    d.settings.max_attempts = 1;
    let second = with_second(&mut d);
    let cap = MusicSourceError::ConcurrencyCapReached {
        retry_after_s: None,
    };
    let errors = vec![MusicSourceError::BadRequest, cap, MusicSourceError::Timeout];
    *d.source.start_errors.borrow_mut() = errors;
    enqueue(&d, "r1", recording());
    enqueue(&d, "r2", second);
    block_on(run_tick(&d, 0)).unwrap();
    // Attempts never run out while the start is unconfirmed.
    let r1 = d.store.job("r1").unwrap();
    assert!(r1.state.holds_source_slot() && r1.state.source_job_id().is_none());
    assert_eq!(r1.last_error.as_deref(), Some("source_unconfirmed"));
    let r2 = d.store.job("r2").unwrap();
    assert_eq!(r2.last_error.as_deref(), Some("waiting_for_slot"));
    block_on(run_tick(&d, r1.due_at)).unwrap();
    let r1 = d.store.job("r1").unwrap();
    assert!(r1.state.holds_source_slot() && r1.attempts == 2);
    assert!(d.source.started.borrow().is_empty());
    block_on(run_tick(&d, r1.due_at)).unwrap();
    let reason = "source_rejected".to_string();
    assert_eq!(d.store.job("r1").unwrap().state, State::Failed { reason });
    block_on(run_tick(&d, r1.due_at + 3600)).unwrap();
    assert!(d.store.job("r2").unwrap().state.source_job_id().is_some());
}

#[test]
fn the_simultaneous_cap_holds_the_second_fetch() {
    let mut d = deps(isrc_match());
    let second = with_second(&mut d);
    enqueue(&d, "r1", recording());
    enqueue(&d, "r2", second);
    block_on(run_tick(&d, 0)).unwrap();
    assert_eq!(d.source.started.borrow().len(), 1);
    let held = d.store.job("r2").unwrap();
    assert!(
        matches!(
            held.state,
            State::Fetching {
                slot_reserved: false,
                source_job_id: None,
                ..
            }
        ),
        "{held:?}"
    );
    assert_eq!(held.attempts, 0);

    complete(&d, "r1", vec![file("f1", 1)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    assert_eq!(d.source.started.borrow().len(), 2);
}

#[test]
fn an_album_fetch_claims_only_the_matched_slot() {
    // f2's ticket never settles, yet the target's own file finishes the job.
    let mut d = album_deps();
    d.ingest.pending = vec!["f2".into()];
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    assert_eq!(d.store.notices(), vec!["r1".to_string()]);
    let submitted = d.ingest.submitted.borrow();
    let claims: Vec<_> = submitted
        .iter()
        .map(|p| p.file.recording_mbid.clone())
        .collect();
    assert_eq!(claims, vec![Some(REC.to_string()), None]);
    assert!(submitted
        .iter()
        .all(|p| p.release_mbid.as_deref() == Some(REL)));
}

#[test]
fn a_pull_error_keeps_issued_tickets_and_an_expired_link_retries() {
    let d = album_deps();
    let expired = MusicSourceError::BadResponse("signed link expired");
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
    let tickets: Vec<_> = files.iter().map(|f| f.ticket.is_some()).collect();
    assert_eq!(tickets, [true, false]);
    assert_eq!(
        (job.attempts, job.last_error.as_deref()),
        (1, Some("link_unusable"))
    );
    block_on(run_tick(&d, job.due_at)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    assert_eq!(d.ingest.submitted.borrow().len(), 2);
}

#[test]
fn slot_holders_come_before_jobs_waiting_for_their_slot() {
    // An auto-popular job holds the only slot; 16 human jobs wait for it.
    let d = deps(isrc_match());
    let auto_id = auto_popular_request_id(&recording());
    let auto = enqueue_request(&d, &auto_id, recording(), Requester::AutoFeed, 0);
    assert_eq!(block_on(auto), Ok(EnqueueOutcome::Queued));
    block_on(run_tick(&d, 0)).unwrap();
    let holder = d.store.job(&auto_id).unwrap();
    let State::Fetching { scope, chosen, .. } = holder.state.clone() else {
        panic!("{holder:?}")
    };
    for n in 0..16 {
        let mut waiting = holder.clone();
        waiting.request_id = format!("w{n}");
        waiting.target.mbid = format!("{n:08}-0000-4000-8000-000000000000");
        (waiting.origin, waiting.priority) = (Origin::Human, Origin::Human.priority());
        let (slot_reserved, source_job_id) = (false, None);
        waiting.state = State::Fetching {
            scope,
            chosen: chosen.clone(),
            slot_reserved,
            source_job_id,
        };
        assert_eq!(block_on(d.store.insert(&waiting)), Ok(true));
    }
    complete(&d, &auto_id, vec![file("f1", 1)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.store.job(&auto_id).unwrap().state, State::Playable);
}

#[test]
fn auto_popular_ids_are_deterministic_source_ids() {
    let id = auto_popular_request_id(&Target {
        kind: TargetKind::Release,
        mbid: REC.to_uppercase(),
    });
    assert_eq!(id, format!("auto-popular.release.{REC}"));
    assert!(nntune_music_source::SourceId::parse(&id).is_ok());
    assert!(Origin::Human.priority() > Origin::AutoPopular.priority());
    assert_eq!(Origin::AutoPopular.as_str(), "auto-popular");
}

#[test]
fn a_long_album_pulls_in_batches_and_an_oversized_one_fails() {
    let d = album_deps();
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(
        &d,
        "r1",
        (1..=9).map(|n| file(&format!("f{n}"), n)).collect(),
    );
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    assert_eq!(d.ingest.submitted.borrow().len(), 9);
    let d = album_deps();
    enqueue(&d, "r2", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(
        &d,
        "r2",
        (0..101).map(|n| file(&format!("f{n}"), 1)).collect(),
    );
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let reason = "too_many_files".to_string();
    assert_eq!(d.store.job("r2").unwrap().state, State::Failed { reason });
}

#[test]
fn an_overdue_fetch_keeps_its_slot_and_an_overdue_ingest_fails() {
    const DAYS_2: i64 = 2 * 86_400;
    let d = deps(isrc_match());
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    // Polls, waits and retries leave the phase's clock alone.
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert_eq!(job.updated_at, 0);
    let retried = super::transitions::retry(&d.settings, job.clone(), "x", 999);
    assert_eq!(retried.updated_at, 0);
    // With no way to cancel, the source job keeps its slot until it ends.
    block_on(run_tick(&d, DAYS_2)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert!(job.state.holds_source_slot());
    assert_eq!(job.last_error.as_deref(), Some("fetch_overdue"));
    complete(&d, "r1", vec![file("f1", 1)]);
    block_on(run_tick(&d, job.due_at)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    let mut d = deps(isrc_match());
    d.ingest.pending = vec!["f1".into()];
    enqueue(&d, "r2", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r2", vec![file("f1", 1)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.store.job("r2").unwrap().state.as_str(), "ingesting");
    block_on(run_tick(&d, POLL_SECS + DAYS_2)).unwrap();
    let reason = "ingest_overdue".to_string();
    assert_eq!(d.store.job("r2").unwrap().state, State::Failed { reason });
}

#[test]
fn a_status_naming_another_item_fails_the_job() {
    let d = deps(isrc_match());
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    let other = SourceId::parse("t9").unwrap();
    d.source
        .jobs
        .borrow_mut()
        .get_mut("sj-r1")
        .unwrap()
        .source_id = other;
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let reason = "source_job_mismatch".to_string();
    assert_eq!(d.store.job("r1").unwrap().state, State::Failed { reason });
}

#[test]
fn a_sibling_ticket_error_never_holds_back_the_target() {
    for files in [["f1", "f2"], ["f2", "f1"]] {
        let mut d = album_deps();
        d.ingest.broken = vec!["f2".into()];
        // The matcher's MBID is upper case; the playable check ignores case.
        let hints = d.mirror.hints[REC].clone();
        d.mirror.hints.insert(HEX.into(), hints);
        let recording_mbid = HEX.to_uppercase();
        let (release_mbid, medium_no, track_no) = (REL.into(), 1, 1);
        let upper = MatchOutcome::Match {
            release_mbid,
            recording_mbid,
            medium_no,
            track_no,
        };
        d.mirror.outcomes.insert("t1@012345678905/1".into(), upper);
        let mut target = recording();
        target.mbid = HEX.into();
        enqueue(&d, "r1", target);
        block_on(run_tick(&d, 0)).unwrap();
        let n = |f: &str| f[1..].parse().unwrap();
        complete(&d, "r1", files.iter().map(|f| file(f, n(f))).collect());
        block_on(run_tick(&d, POLL_SECS)).unwrap();
        assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
        assert_eq!(d.store.notices(), vec!["r1".to_string()]);
    }
}

#[test]
fn links_are_judged_by_the_trusted_clock_not_the_tick() {
    let mut d = deps(isrc_match());
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "r1", vec![file("f1", 1)]);
    d.clock = Some(POLL_SECS as u64 + 7);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(*d.source.link_clock.borrow(), [POLL_SECS as u64 + 37]);
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
}
