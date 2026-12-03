use super::fixtures::{block_on, deps, isrc_match, recording, REC};
use super::worker_tests::{complete, file};
use super::*;

#[test]
fn one_job_serves_every_request_on_a_target() {
    let d = deps(isrc_match());
    let auto_id = auto_popular_request_id(&recording());
    let enq = |id: &str, who: Requester| block_on(enqueue_request(&d, id, recording(), who, 0));
    assert_eq!(
        enq(&auto_id, Requester::AutoFeed),
        Ok(EnqueueOutcome::Queued)
    );
    assert_eq!(enq("r1", Requester::SuperAdmin), Ok(EnqueueOutcome::Queued));
    assert_eq!(
        enq("r1", Requester::SuperAdmin),
        Ok(EnqueueOutcome::AlreadyQueued)
    );
    assert_eq!(
        enq(&auto_id, Requester::AutoFeed),
        Ok(EnqueueOutcome::AlreadyQueued)
    );
    assert_eq!(d.store.job("r1"), None);
    let joined = d.store.job(&auto_id).unwrap();
    assert_eq!(
        (joined.origin, joined.priority, joined.version),
        (Origin::Human, 100, 1)
    );

    block_on(run_tick(&d, 0)).unwrap();
    complete(&d, &auto_id, vec![file("f1", 1)]);
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert_eq!(d.source.started.borrow().len(), 1);
    assert_eq!(d.store.fulfilled(), vec!["r1".to_string()]);
    assert_eq!(d.store.notices(), vec!["r1".to_string()]);
    // A finished target admits a fresh human job but never a second auto one.
    assert_eq!(enq("r2", Requester::SuperAdmin), Ok(EnqueueOutcome::Queued));
    assert!(d.store.job("r2").is_some());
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
