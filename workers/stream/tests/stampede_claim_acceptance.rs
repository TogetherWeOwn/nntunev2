use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use nntune_stream::stampede::{flight_key, Singleflight};

fn wait_registered(flag: &AtomicBool, who: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !flag.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "{who} never registered");
        thread::yield_now();
    }
}

#[test]
fn no_third_concurrent_fetch_beside_a_superseded_leader_without_sleep_startup() {
    let group = Singleflight::<Vec<u8>, String>::with_timeout(Duration::from_millis(50));
    let inflight = AtomicUsize::new(0);
    let peak = AtomicUsize::new(0);
    let calls = AtomicUsize::new(0);
    let leader_registered = AtomicBool::new(false);
    let fresh_registered = AtomicBool::new(false);
    let late_calling = AtomicBool::new(false);
    let key = flight_key("<stall-seg@synthetic.test>");

    let (stall_tx, stall_rx) = mpsc::channel::<()>();
    let stall_rx = Mutex::new(stall_rx);
    let (fresh_tx, fresh_rx) = mpsc::channel::<()>();
    let fresh_rx = Mutex::new(fresh_rx);

    thread::scope(|s| {
        let stalled = s.spawn(|| {
            group.call(&key, || {
                calls.fetch_add(1, Ordering::SeqCst);
                let now = inflight.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                leader_registered.store(true, Ordering::SeqCst);
                let _ = stall_rx
                    .lock()
                    .expect("stall gate lock")
                    .recv_timeout(Duration::from_secs(10));
                inflight.fetch_sub(1, Ordering::SeqCst);
                Ok::<_, String>(b"stalled".to_vec())
            })
        });
        wait_registered(&leader_registered, "stalled leader");

        let replaced = group.call(&key, || {
            calls.fetch_add(1, Ordering::SeqCst);
            let now = inflight.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            inflight.fetch_sub(1, Ordering::SeqCst);
            Ok::<_, String>(b"replacement".to_vec())
        });
        assert_eq!(replaced, Ok(b"replacement".to_vec()));

        let fresh = s.spawn(|| {
            group.call(&key, || {
                calls.fetch_add(1, Ordering::SeqCst);
                let now = inflight.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                fresh_registered.store(true, Ordering::SeqCst);
                let _ = fresh_rx
                    .lock()
                    .expect("fresh gate lock")
                    .recv_timeout(Duration::from_secs(10));
                thread::sleep(Duration::from_millis(250));
                inflight.fetch_sub(1, Ordering::SeqCst);
                Ok::<_, String>(b"fresh".to_vec())
            })
        });
        wait_registered(&fresh_registered, "fresh leader");

        let late = s.spawn(|| {
            late_calling.store(true, Ordering::SeqCst);
            group.call(&key, || {
                calls.fetch_add(1, Ordering::SeqCst);
                let now = inflight.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                inflight.fetch_sub(1, Ordering::SeqCst);
                Ok::<_, String>(b"late".to_vec())
            })
        });
        wait_registered(&late_calling, "late caller");
        fresh_tx
            .send(())
            .expect("fresh fetch is parked on the gate");

        let fresh_result = fresh.join().expect("fresh thread");
        let late_result = late.join().expect("late thread");
        stall_tx
            .send(())
            .expect("stalled fetch is parked on its channel");
        let stalled_result = stalled.join().expect("stalled thread");

        assert_eq!(fresh_result, Ok(b"fresh".to_vec()));
        assert_eq!(
            late_result,
            Ok(b"fresh".to_vec()),
            "the late caller rides the fresh flight instead of leading its own"
        );
        assert_eq!(stalled_result, Ok(b"stalled".to_vec()));
    });

    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "stalled + replacement + fresh are the only upstream fetches; \
         the late caller must not fetch"
    );
    assert!(
        peak.load(Ordering::SeqCst) <= 2,
        "at most two concurrent upstream fetches per key, saw {}",
        peak.load(Ordering::SeqCst)
    );
}
