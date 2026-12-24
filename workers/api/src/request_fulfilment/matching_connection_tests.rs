use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use nntune_music_source::{MatchOutcome, ReviewReason};

use super::fixtures::{deps, enqueue, recording, track, REC};
use super::matching::match_target;
use super::memory::MemoryMirror;
use super::Mirror;

struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// `None` when the work waits for something that nothing left can answer.
fn finish<T>(work: impl Future<Output = T>) -> Option<T> {
    let woken = Arc::new(Woken(AtomicBool::new(true)));
    let waker = Waker::from(woken.clone());
    let mut work = pin!(work);
    while woken.0.swap(false, Ordering::Relaxed) {
        if let Poll::Ready(done) = work.as_mut().poll(&mut Context::from_waker(&waker)) {
            return Some(done);
        }
    }
    None
}

#[test]
fn a_shared_isrc_among_many_hits_never_waits_on_an_ask_it_does_not_poll() {
    let mut d = deps(MatchOutcome::NeedsReview {
        reasons: vec![ReviewReason::IsrcAmbiguous],
    });
    let hits = (1..=12).map(|n| track(&format!("t{n}"), 1)).collect();
    d.source.results.insert("GBAAA0000001".into(), hits);
    d.mirror.carriers = vec![REC.into()];
    d.mirror.connection = Some(Default::default());
    enqueue(&d, "r1", recording());
    let job = d.store.job("r1").unwrap();
    finish(match_target(&d, job, 0))
        .expect("the walk waited on the mirror while its own asks held the connection")
        .unwrap();
}

#[test]
fn an_ask_that_is_dropped_gives_up_its_place() {
    let mirror = MemoryMirror {
        connection: Some(Default::default()),
        ..Default::default()
    };
    let target = recording();
    let mut dropped = Box::pin(mirror.target_hints(&target));
    assert!(dropped
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending());
    drop(dropped);
    assert!(finish(mirror.target_hints(&target)).is_some());
}
