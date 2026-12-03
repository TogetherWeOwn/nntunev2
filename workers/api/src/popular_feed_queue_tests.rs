use super::*;
use crate::request_fulfilment::MemoryDeps;
use crate::request_fulfilment::{FulfilmentSettings, Origin, State};

const A: &str = "a1111111-1111-4111-8111-11111111111a";
const B: &str = "b2222222-2222-4222-8222-22222222222b";
const C: &str = "c3333333-3333-4333-8333-33333333333c";

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut cx = std::task::Context::from_waker(futures_util::task::noop_waker_ref());
    match std::future::Future::poll(std::pin::pin!(f), &mut cx) {
        std::task::Poll::Ready(v) => v,
        std::task::Poll::Pending => panic!("fakes never pend"),
    }
}

fn deps(enabled: bool) -> MemoryDeps {
    MemoryDeps {
        settings: FulfilmentSettings {
            enabled,
            ..FulfilmentSettings::default()
        },
        // Behind every run start, so each job is dated at its run's `now`.
        clock: std::cell::RefCell::new(vec![0]),
        ..MemoryDeps::default()
    }
}

fn id(mbid: &str) -> String {
    format!("auto-popular.recording.{mbid}")
}

fn run(d: &MemoryDeps, mbids: &[&str], budget: u32) -> FeedEnqueue {
    block_on(enqueue_matched(d, mbids, budget, 7)).unwrap()
}

#[test]
fn matched_recordings_queue_as_auto_popular_below_human_requests() {
    let d = deps(true);
    let out = run(&d, &[A, B], 10);
    assert_eq!(out.queued, [id(A), id(B)]);
    let job = d.store.job(&id(A)).unwrap();
    assert_eq!(
        (job.origin, job.priority, job.state, job.due_at),
        (Origin::AutoPopular, 10, State::Queued, 7)
    );
    assert_eq!(job.target.kind, TargetKind::Recording);
    assert_eq!(job.target.mbid, A);
    assert!(Origin::AutoPopular.priority() < Origin::Human.priority());
}

#[test]
fn a_recording_with_any_job_is_left_alone() {
    let d = deps(true);
    let human = Target {
        kind: TargetKind::Recording,
        mbid: A.to_ascii_uppercase(),
    };
    let queued = enqueue_request(&d, "req-1", human, Requester::SuperAdmin, 0);
    assert_eq!(block_on(queued), Ok(EnqueueOutcome::Queued));
    run(&d, &[B], 10);

    let out = run(&d, &[A, B, C], 10);
    assert_eq!((out.queued, out.existing), (vec![id(C)], 2));
    assert!(
        d.store.job(&id(A)).is_none(),
        "no auto job beside the human one"
    );
    assert_eq!(d.store.job("req-1").unwrap().origin, Origin::Human);
}

#[test]
fn the_budget_counts_new_jobs_and_bad_ids_never_reach_the_store() {
    let d = deps(true);
    run(&d, &[A], 10);
    let upper = B.to_ascii_uppercase();
    let out = run(&d, &[A, &upper, "auto-popular.x", B, C], 1);
    assert_eq!(out.queued, [id(B)]);
    assert_eq!((out.existing, out.invalid, out.disabled), (1, 2, false));
    assert!(d.store.job(&id(C)).is_none());
}

#[test]
fn nothing_is_queued_while_fulfilment_is_off() {
    let d = deps(false);
    let out = run(&d, &[A, B], 10);
    let want = FeedEnqueue {
        disabled: true,
        ..FeedEnqueue::default()
    };
    assert_eq!(out, want);
    assert!(d.store.job(&id(A)).is_none());
    assert_eq!(run(&d, &[A], 0), FeedEnqueue::default());
}
