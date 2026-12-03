use super::fixtures::{block_on, deps, enqueue, isrc_match, recording, track, Deps, REL};
use super::*;

/// Stores `r1` for `target` in review with candidate `t1` (with or without a
/// source album), after two failed attempts and with a future due time.
fn in_review(target: Target, album: bool) -> Deps {
    let d = deps(isrc_match());
    enqueue(&d, "r1", target);
    let mut candidate = Candidate::from(&track("t1", 1));
    candidate.album_source_id = album.then(|| "alb-1".into());
    let reasons = vec!["isrc_length_mismatch".into()];
    let state = State::NeedsReview {
        reasons,
        candidates: vec![candidate],
    };
    let (attempts, due_at, last_error) = (2, 99, Some("x".into()));
    let base = d.store.job("r1").unwrap();
    let job = FulfilmentJob {
        state,
        attempts,
        due_at,
        last_error,
        ..base
    };
    assert!(block_on(d.store.save(&job, 0)).unwrap());
    d
}

fn decide(d: &Deps, decision: ReviewDecision, version: u64) -> ReviewOutcome {
    block_on(review(d, "r1", decision, version, 10)).unwrap()
}

fn approve(source_id: &str) -> ReviewDecision {
    ReviewDecision::Approve {
        source_id: source_id.into(),
    }
}

#[test]
fn review_approves_only_a_listed_candidate_at_the_current_version() {
    let d = in_review(recording(), true);
    assert_eq!(decide(&d, approve("t1"), 0), ReviewOutcome::Conflict);
    assert_eq!(decide(&d, approve("nope"), 1), ReviewOutcome::Conflict);
    // Another save lands after the read: the decision is refused before its
    // save, though the caller's version now matches the stored one.
    d.store.race_after_get.set(true);
    let raced = decide(&d, ReviewDecision::Reject, 2);
    let job = d.store.job("r1").unwrap();
    let refused = raced == ReviewOutcome::Conflict && job.version == 2;
    assert!(refused && matches!(job.state, State::NeedsReview { .. }));
    // With the version it read, the save itself refuses after the race.
    d.store.race_after_get.set(true);
    assert_eq!(decide(&d, approve("t1"), 2), ReviewOutcome::Conflict);
    let job = d.store.job("r1").unwrap();
    assert!(job.version == 3 && matches!(job.state, State::NeedsReview { .. }));
    let d = in_review(recording(), true);
    let missing = review(&d, "nope", approve("t1"), 1, 10);
    assert_eq!(block_on(missing), Ok(ReviewOutcome::NotFound));
    assert_eq!(decide(&d, approve("t1"), 1), ReviewOutcome::Applied);

    let job = d.store.job("r1").unwrap();
    let State::Fetching { scope, chosen, .. } = &job.state else {
        panic!("{job:?}")
    };
    assert_eq!(*scope, FetchScope::Track);
    assert!(!job.state.holds_source_slot() && job.state.source_job_id().is_none());
    assert_eq!(chosen.recording_mbid, Some(recording().mbid));
    assert_eq!((job.attempts, job.due_at, job.last_error), (0, 10, None));
    // A second reviewer holding the same version finds the job out of review.
    assert_eq!(decide(&d, approve("t1"), 1), ReviewOutcome::Conflict);
}

#[test]
fn review_refuses_a_source_id_listed_twice() {
    let d = in_review(recording(), true);
    let mut job = d.store.job("r1").unwrap();
    if let State::NeedsReview { candidates, .. } = &mut job.state {
        let mut other = candidates[0].clone();
        other.album_source_id = Some("alb-2".into());
        candidates.push(other);
    }
    assert!(block_on(d.store.save(&job, 1)).unwrap());
    assert_eq!(decide(&d, approve("t1"), 2), ReviewOutcome::Conflict);
    assert_eq!(d.store.job("r1").unwrap().state, job.state);
}

#[test]
fn a_release_needs_a_candidate_with_a_source_album() {
    let mut release = recording();
    (release.kind, release.mbid) = (TargetKind::Release, REL.into());
    let d = in_review(release.clone(), false);
    assert_eq!(decide(&d, approve("t1"), 1), ReviewOutcome::Conflict);
    let state = d.store.job("r1").unwrap().state;
    assert!(matches!(state, State::NeedsReview { .. }));
    let d = in_review(release, true);
    assert_eq!(decide(&d, approve("t1"), 1), ReviewOutcome::Applied);
    let State::Fetching { scope, .. } = d.store.job("r1").unwrap().state else {
        panic!("not fetching")
    };
    assert_eq!(scope, FetchScope::Album);
}

#[test]
fn review_requeue_and_reject() {
    let d = in_review(recording(), true);
    let requeued = decide(&d, ReviewDecision::Requeue, 1);
    assert_eq!(requeued, ReviewOutcome::Applied);
    let job = d.store.job("r1").unwrap();
    let state = (job.state, job.attempts, job.due_at);
    assert_eq!(state, (State::Queued, 0, 10));

    let d = in_review(recording(), true);
    let rejected = decide(&d, ReviewDecision::Reject, 1);
    assert_eq!(rejected, ReviewOutcome::Applied);
    let reason = "rejected_in_review".to_string();
    assert_eq!(d.store.job("r1").unwrap().state, State::Failed { reason });
    assert!(d.store.notices().is_empty());
}
