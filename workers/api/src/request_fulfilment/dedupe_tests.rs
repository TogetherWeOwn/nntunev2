use super::fixtures::{block_on, deps, isrc_match, recording, REC};
use super::worker_tests::{complete, file};
use super::*;
use EnqueueOutcome::{AlreadyQueued, Queued};
use Requester::{AutoFeed, SuperAdmin};

#[test]
fn one_job_serves_every_request_on_a_target() {
    let d = deps(isrc_match());
    let auto_id = auto_popular_request_id(&recording());
    let enq = |id: &str, who: Requester| block_on(enqueue_request(&d, id, recording(), who, 0));
    assert_eq!(enq(&auto_id, AutoFeed), Ok(Queued));
    assert_eq!(enq("r1", SuperAdmin), Ok(Queued));
    assert_eq!(enq("r1", SuperAdmin), Ok(AlreadyQueued));
    assert_eq!(enq(&auto_id, AutoFeed), Ok(AlreadyQueued));
    // The same recording by an upper-case MBID joins; a release never does.
    let mut upper = recording();
    upper.mbid = REC.to_uppercase();
    let human = |id, t| block_on(enqueue_request(&d, id, t, SuperAdmin, 0));
    assert_eq!(human("r3", upper), Ok(Queued));
    let mut release = recording();
    release.kind = TargetKind::Release;
    assert_eq!(human("rel", release), Ok(Queued));
    assert_eq!((d.store.job("r1"), d.store.job("r3")), (None, None));
    assert_eq!(d.store.job("rel").unwrap().origin, Origin::Human);
    // A join keeps the version, so an in-flight save still lands and never
    // lowers what the join raised.
    let joined = d.store.job(&auto_id).unwrap();
    let seen = (joined.origin, joined.priority, joined.version);
    assert_eq!(seen, (Origin::Human, 100, 0));
    let mut stale = joined;
    (stale.origin, stale.priority) = (Origin::AutoPopular, 0);
    assert!(block_on(d.store.save(&stale, 0)).unwrap());
    let joined = d.store.job(&auto_id).unwrap();
    assert_eq!((joined.origin, joined.priority), (Origin::Human, 100));

    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, &auto_id, vec![file("f1", 1)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.source.started.borrow().len(), 1);
    // Each joined human request is fulfilled and notified exactly once.
    let joined = vec!["r1".to_string(), "r3".to_string()];
    assert_eq!(
        (d.store.fulfilled(), d.store.notices()),
        (joined.clone(), joined)
    );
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
