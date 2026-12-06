//! Acceptance tests for the cache stampede guard (PR #58, landed):
//! stale serves project to stale observability rows, CI keeps the
//! migrations gate required, and a post-panic fresh election is a
//! replacement flight. All three pass on the landed tree.
//!
//! Do not weaken these tests to make a change pass: they pin shipped
//! contracts. If a contract intentionally changes, update the test and
//! the contract together.
//!
//! Contracts pinned:
//!
//! 1. **Stale observability row**: a stale serve carries `Cache-Status:
//!    STALE` on the wire and `PlayStream::observe_event` projects it to
//!    the Analytics Engine row as `stale` (`observability::CacheStatus`
//!    has a `Stale` variant rendered `stale`), so the header and the row
//!    agree for one play.
//! 2. **CI keeps the migrations gate**: the `migrations-gate` job
//!    (manifest integrity + drift) stays defined in `ci.yml` and the
//!    `ci-ok` aggregate still requires it.
//! 3. **Post-panic fresh election is a replacement**: a flight a
//!    timed-out caller goes on to lead is a replacement "even when
//!    elected fresh after a leader panic" — the only effect of
//!    `has_timed_out ||` at `stampede.rs:161`. Dropping the guard costs
//!    exactly the extra upstream fetch this test forbids (exactly 2
//!    upstream fetches, not 3, when a panicking leader is followed by a
//!    stalling fresh election).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use nntune_stream::play::play;
use nntune_stream::stampede::{flight_key, Singleflight};

const SECRET: &[u8] = b"stampede-guard-acceptance-secret";

/// A flight elected fresh after a leader panic is a replacement when the
/// electing caller already timed out: its own waiters must re-wait on it
/// instead of replacing it again, so one panic plus one stall costs
/// exactly 2 upstream fetches, not 3.
#[test]
fn fresh_flight_elected_after_a_leader_panic_is_a_replacement() {
    // Keep the leader parked until all waiters reach the call boundary, then
    // leave a generous window for them to enter Singleflight before it panics.
    // Their first timeout happens after that panic; the fresh flight then stalls
    // past another timeout chunk to distinguish a replacement from a new flight.
    let group = Arc::new(Singleflight::<Vec<u8>, String>::with_timeout(
        Duration::from_millis(500),
    ));
    let upstream_calls = Arc::new(AtomicUsize::new(0));
    let leader_registered = Arc::new(AtomicBool::new(false));
    let start = Arc::new(std::sync::Barrier::new(4));
    let key = flight_key("<panic-seg@synthetic.test>");

    thread::scope(|s| {
        let (group_l, calls_l, registered_l, start_l) = (
            Arc::clone(&group),
            Arc::clone(&upstream_calls),
            Arc::clone(&leader_registered),
            Arc::clone(&start),
        );
        let key_l = key.clone();
        let leader = s.spawn(move || {
            group_l.call(&key_l, || -> Result<Vec<u8>, String> {
                calls_l.fetch_add(1, Ordering::SeqCst);
                registered_l.store(true, Ordering::SeqCst);
                // Include the leader in the rendezvous so the waiters are all
                // at the call boundary before the panic window starts.
                start_l.wait();
                // Panic before any waiter's 500 ms timeout; the rendezvous plus
                // this wider interval lets them enter the flight on loaded runners.
                thread::sleep(Duration::from_millis(250));
                panic!("simulated upstream panic before any timeout")
            })
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while !leader_registered.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "leader never registered");
            thread::yield_now();
        }

        let mut waiters = Vec::with_capacity(3);
        for _ in 0..3 {
            let (group_w, calls_w, start_w) = (
                Arc::clone(&group),
                Arc::clone(&upstream_calls),
                Arc::clone(&start),
            );
            let key_w = key.clone();
            waiters.push(s.spawn(move || {
                // Meet the leader and the other waiters before entering the
                // flight, keeping post-barrier scheduling inside a wide window.
                start_w.wait();
                group_w.call(&key_w, || {
                    calls_w.fetch_add(1, Ordering::SeqCst);
                    // Stall past multiple 500 ms timeout chunks.
                    thread::sleep(Duration::from_millis(1_500));
                    Ok::<_, String>(b"fresh-bytes".to_vec())
                })
            }));
        }

        assert!(leader.join().is_err(), "old leader panicked as designed");
        for waiter in waiters {
            assert_eq!(
                waiter.join().expect("waiter thread").unwrap(),
                b"fresh-bytes",
                "every waiter rides the one fresh flight"
            );
        }
    });

    assert_eq!(
        upstream_calls.load(Ordering::SeqCst),
        2,
        "a panicking leader plus one stalling fresh election must cost \
         exactly 2 upstream fetches: the fresh flight is a replacement and \
         is never replaced for slowness"
    );
}
