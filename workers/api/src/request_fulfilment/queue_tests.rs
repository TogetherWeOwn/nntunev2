use super::fixtures::{block_on, deps, enqueue, isrc_match, recording, track, Deps, REC};
use super::*;

#[test]
fn enqueue_is_dormant_and_member_enqueue_needs_the_paid_switch() {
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
    assert!(d.store.job("r2").is_none(), "r2 joins the fetch r1 started");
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

fn hint(d: &Deps, source_job_id: &str) -> Result<bool, StoreError> {
    block_on(on_source_callback(d, source_job_id, 20))
}

#[test]
fn a_callback_only_makes_its_job_due_now() {
    let mut d = deps(isrc_match());
    enqueue(&d, "r1", recording());
    let mut job = d.store.job("r1").unwrap();
    let (candidate, recording_mbid) = (Candidate::from(&track("t1", 1)), Some(REC.into()));
    let chosen = Chosen {
        candidate,
        release_mbid: None,
        recording_mbid,
    };
    let (scope, source_job_id) = (FetchScope::Track, Some("sj-r1".into()));
    job.state = State::Fetching {
        scope,
        chosen,
        slot_reserved: false,
        source_job_id,
    };
    job.due_at = 99;
    assert!(block_on(d.store.save(&job, 0)).unwrap());
    // While disabled, a late hint leaves the stored fetch untouched.
    d.settings.enabled = false;
    assert_eq!(hint(&d, "sj-r1"), Ok(false));
    assert_eq!(d.store.job("r1").unwrap().version, 1);
    d.settings.enabled = true;
    assert_eq!(hint(&d, "sj-other"), Ok(false));
    assert_eq!(hint(&d, "sj-r1"), Ok(true));
    let woken = d.store.job("r1").unwrap();
    assert_eq!(
        (woken.due_at, woken.version, &woken.state),
        (20, 2, &job.state)
    );

    // A backed-off fetch or a pull keeps its schedule, however often it repeats.
    let backoff = FulfilmentJob {
        due_at: 99,
        last_error: Some("x".into()),
        ..woken
    };
    let State::Fetching { chosen, .. } = backoff.state.clone() else {
        unreachable!()
    };
    let (source_job_id, files) = ("sj-r1".to_string(), vec![]);
    let state = State::Pulling {
        source_job_id,
        chosen,
        files,
    };
    let pulling = FulfilmentJob {
        state,
        last_error: None,
        ..backoff.clone()
    };
    for (stored, version) in [(backoff, 2), (pulling, 3)] {
        assert!(block_on(d.store.save(&stored, version)).unwrap());
        assert_eq!(hint(&d, "sj-r1"), Ok(false));
        let unchanged = FulfilmentJob {
            version: version + 1,
            ..stored
        };
        assert_eq!(d.store.job("r1"), Some(unchanged));
    }
}
