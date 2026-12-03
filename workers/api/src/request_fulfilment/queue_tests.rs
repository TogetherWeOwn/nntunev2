use super::fixtures::{block_on, deps, enqueue, isrc_match, recording, track};
use super::*;

#[test]
fn enqueue_is_dormant_and_super_admin_only_by_default() {
    let mut d = deps(isrc_match());
    d.settings.enabled = false;
    let admin = enqueue_request(&d, "r1", recording(), Requester::SuperAdmin, 0);
    assert_eq!(block_on(admin), Ok(EnqueueOutcome::Disabled));
    assert_eq!(block_on(on_source_callback(&d, "sj-r1", 0)), Ok(false));

    d.settings.enabled = true;
    let member = enqueue_request(&d, "r1", recording(), Requester::Member, 0);
    assert_eq!(block_on(member), Ok(EnqueueOutcome::Disabled));
    enqueue(&d, "r1", recording());
    let again = enqueue_request(&d, "r1", recording(), Requester::SuperAdmin, 0);
    assert_eq!(block_on(again), Ok(EnqueueOutcome::AlreadyQueued));
    let job = d.store.job("r1").unwrap();
    assert_eq!(
        (job.state, job.origin, job.priority),
        (State::Queued, Origin::Human, 100)
    );

    d.settings.paid_member_requests = true;
    let member = enqueue_request(&d, "r2", recording(), Requester::Member, 0);
    assert_eq!(block_on(member), Ok(EnqueueOutcome::Queued));
}

#[test]
fn auto_feed_enqueues_only_its_deterministic_id() {
    let d = deps(isrc_match());
    let bad = enqueue_request(&d, "bad:id", recording(), Requester::AutoFeed, 0);
    assert_eq!(block_on(bad), Ok(EnqueueOutcome::Disabled));
    let id = auto_popular_request_id(&recording());
    let ok = enqueue_request(&d, &id, recording(), Requester::AutoFeed, 0);
    assert_eq!(block_on(ok), Ok(EnqueueOutcome::Queued));
    let job = d.store.job(&id).unwrap();
    assert_eq!((job.origin, job.priority), (Origin::AutoPopular, 10));
}

#[test]
fn review_applies_only_a_listed_candidate_at_the_current_version() {
    let d = deps(isrc_match());
    enqueue(&d, "r1", recording());
    let mut job = d.store.job("r1").unwrap();
    let candidates = vec![Candidate::from(&track("t1", 1))];
    job.state = State::NeedsReview {
        reasons: vec![],
        candidates,
    };
    assert!(block_on(d.store.save(&job, 0)).unwrap());
    let approve = |s: &str| ReviewDecision::Approve {
        source_id: s.into(),
    };
    let decide = |dec, version| block_on(review(&d, "r1", dec, version, 10)).unwrap();
    assert_eq!(decide(approve("t1"), 0), ReviewOutcome::Conflict);
    assert_eq!(decide(approve("nope"), 1), ReviewOutcome::Conflict);
    assert_eq!(decide(approve("t1"), 1), ReviewOutcome::Applied);
    assert!(matches!(
        d.store.job("r1").unwrap().state,
        State::Fetching { .. }
    ));
}
