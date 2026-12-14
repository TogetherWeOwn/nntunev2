use nntune_music_source::{FetchKind, MatchOutcome, MusicSourceError, SourceId, Upc};

use super::fixtures::{
    block_on, confirmed_match, deps, enqueue, isrc, recording, track, Deps, REC, REL,
};
use super::matching_tests::album_on;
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
    d.source.results.insert(code, vec![track(&id, n)]);
    let outcome = MatchOutcome::Match {
        release_mbid: REL.into(),
        recording_mbid: mbid.into(),
        medium_no: 1,
        track_no: n,
    };
    d.mirror.outcomes.insert(id, outcome);
    let mut target = recording();
    target.mbid = mbid.into();
    target
}

fn album_deps() -> Deps {
    let mut d = deps(confirmed_match());
    let mut t1 = track("t1", 1);
    t1.upc = Some(Upc::parse("012345678905").unwrap());
    d.source.results.insert("GBAAA0000001".into(), vec![t1]);
    let key = "t1@012345678905/1".to_string();
    d.mirror.outcomes.insert(key, album_on(REL));
    d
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
    let wanted = follow_up(&missing.mbid, 0);
    block_on(d.store.insert(&wanted)).unwrap();
    enqueue(&d, "r1", recording());
    let mut member = d.store.job("r1").unwrap();
    member.due_at = POLL_SECS;
    assert_eq!(block_on(d.store.save(&member, 0)), Ok(true));
    block_on(run_tick(&d, 0)).unwrap();
    assert!(started_kinds(&d).is_empty());
    let waiting = d.store.job(&wanted.request_id).unwrap();
    assert_eq!(waiting.last_error.as_deref(), Some("waiting_for_slot"));

    let unmatched = follow_up(REC3, 0);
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
fn an_album_of_a_sibling_edition_is_tagged_to_it_and_drops_extra_files() {
    const EDITION: &str = "e0e0e0e0-0000-4000-8000-000000000009";
    let mut d = album_deps();
    d.mirror.album_edition = Some(AlbumMatch {
        release_mbid: EDITION.into(),
        positions: vec![(1, 1)],
        same_edition: false,
    });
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
    let expired = MusicSourceError::BadResponse("signed link expired");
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
    assert_eq!((job.attempts, error), (1, Some("link_unusable")));
    block_on(run_tick(&d, job.due_at)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    let links = d.source.links.borrow();
    let asked: Vec<_> = links.iter().map(|l| l.0.clone()).collect();
    assert_eq!(asked, ["f1", "f2", "f1", "f2", "f2"]);
}

#[test]
fn an_expired_link_while_checking_keeps_the_files_already_checked() {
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
    let checked: Vec<_> = files.iter().map(|f| f.checked).collect();
    assert_eq!(checked, [true, false]);
    assert!(files.iter().all(|f| f.ticket.is_none()));
    assert_eq!(job.last_error.as_deref(), Some("link_unusable"));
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
    let d = album_deps();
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
    let expired = MusicSourceError::BadResponse("signed link expired");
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
        let expired = MusicSourceError::BadResponse("signed link expired");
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
        d.mirror.outcomes.insert("t1@012345678905/1".into(), upper);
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
    assert_eq!(job.last_error.as_deref(), Some("link_unusable"));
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
        .insert("GBAAA0000001".into(), vec![track("t1", 1)]);
    block_on(run_tick(&d, 7 * 86_400)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert_eq!(job.state.as_str(), "fetching");
    assert_eq!(job.created_at, 7 * 86_400);
}
