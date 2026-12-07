use super::fixtures::{block_on, deps, isrc_match, recording};
use super::worker_tests::{complete, file};
use super::*;
use EnqueueOutcome::{AlreadyQueued, Queued};
use Requester::{AutoFeed, SuperAdmin};

const HEX: &str = "abcdef12-3456-4789-8abc-def123456789";

#[test]
fn one_job_serves_every_request_on_a_target() {
    let d = deps(isrc_match());
    let auto_id = auto_popular_request_id(&recording());
    let enq = |id: &str, who: Requester| block_on(enqueue_request(&d, id, recording(), who, 0));
    assert_eq!(enq(&auto_id, AutoFeed), Ok(Queued));
    assert_eq!(enq("r1", SuperAdmin), Ok(Queued));
    assert_eq!(enq("r1", SuperAdmin), Ok(AlreadyQueued));
    assert_eq!(enq(&auto_id, AutoFeed), Ok(AlreadyQueued));
    assert_eq!(enq("r3", SuperAdmin), Ok(Queued));
    // A release with the recording's MBID is another target.
    let human = |id, t| block_on(enqueue_request(&d, id, t, SuperAdmin, 0));
    let mut release = recording();
    release.kind = TargetKind::Release;
    assert_eq!(human("rel", release), Ok(Queued));
    assert_eq!((d.store.job("r1"), d.store.job("r3")), (None, None));
    assert_eq!(d.store.job("rel").unwrap().origin, Origin::Human);
    // A join keeps the version: a stale save lands but never lowers it.
    let joined = d.store.job(&auto_id).unwrap();
    let seen = (joined.origin, joined.priority, joined.version);
    assert_eq!(seen, (Origin::Human, 100, 0));
    let mut stale = joined;
    (stale.origin, stale.priority, stale.state) = (Origin::AutoPopular, 0, State::Matching);
    assert!(block_on(d.store.save(&stale, 0)).unwrap());
    let joined = d.store.job(&auto_id).unwrap();
    assert_eq!((joined.origin, joined.priority), (Origin::Human, 100));
    // But a stale plan from matching loses, so the human scope is chosen.
    assert!(!block_on(d.store.save(&stale, 1)).unwrap());

    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, &auto_id, vec![file("f1", 1)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.source.started.borrow().len(), 1);
    // Each joined human request is fulfilled and notified exactly once.
    let both = vec!["r1".to_string(), "r3".to_string()];
    let notified = (d.store.fulfilled(), d.store.notices());
    assert_eq!(notified, (both.clone(), both));
    // A finished target admits a fresh human job but never a second auto one.
    assert_eq!(enq("r2", SuperAdmin), Ok(Queued));
    assert!(d.store.job("r2").is_some());
}

#[test]
fn an_auto_request_never_joins_a_human_job() {
    let d = deps(isrc_match());
    let auto_id = auto_popular_request_id(&recording());
    let enq = |id: &str, who: Requester| block_on(enqueue_request(&d, id, recording(), who, 0));
    assert_eq!(enq("h1", SuperAdmin), Ok(Queued));
    let auto = enq(&auto_id, AutoFeed);
    assert_eq!(auto, Ok(AlreadyQueued));
    assert_eq!(d.store.job(&auto_id), None);
    let human = d.store.job("h1").unwrap();
    assert_eq!((human.origin, human.version), (Origin::Human, 0));
    // Nor is the first auto request admitted once the human job finished.
    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, "h1", vec![file("f1", 1)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.store.job("h1").unwrap().state, State::Playable);
    let auto = enq(&auto_id, AutoFeed);
    assert_eq!(auto, Ok(AlreadyQueued));
    assert_eq!(d.store.job(&auto_id), None);
    // An MBID differing only in case names the same target.
    let (mut lower, mut upper) = (recording(), recording());
    (lower.mbid, upper.mbid) = (HEX.into(), HEX.to_uppercase());
    let human = |id, t| block_on(enqueue_request(&d, id, t, SuperAdmin, 0));
    let (x1, x2) = (human("x1", lower), human("x2", upper));
    assert_eq!((x1, x2), (Ok(Queued), Ok(Queued)));
    assert_eq!(d.store.job("x2"), None);
}
