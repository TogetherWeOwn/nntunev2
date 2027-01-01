use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::Duration;

pub const SINGLEFLIGHT_WAIT_TIMEOUT_MS: u64 = 5_000;

pub fn flight_key(segment_id: &str) -> String {
    segment_id
        .trim()
        .trim_matches(|c| c == '<' || c == '>')
        .to_string()
}

struct FlightState<T, E> {
    abandoned: bool,
    result: Option<Result<T, E>>,
    successor: Option<Arc<Flight<T, E>>>,
}

enum Generation<T, E> {
    Original,
    Replacement(Weak<Flight<T, E>>),
}

struct Flight<T, E> {
    state: Mutex<FlightState<T, E>>,
    ready: Condvar,
    generation: Generation<T, E>,
}

impl<T, E> Flight<T, E> {
    fn finish_once(&self, result: Result<T, E>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.result.is_none() {
            state.result = Some(result);
            self.ready.notify_all();
        }
    }

    fn new(generation: Generation<T, E>) -> Self {
        Self {
            state: Mutex::new(FlightState {
                abandoned: false,
                result: None,
                successor: None,
            }),
            ready: Condvar::new(),
            generation,
        }
    }
}

struct Slot<T, E> {
    current: Option<Arc<Flight<T, E>>>,
    outstanding: usize,
}

type Registry<T, E> = HashMap<String, Slot<T, E>>;

pub struct Singleflight<T, E> {
    inner: Mutex<Registry<T, E>>,
    timeout: Duration,
}

impl<T, E> Singleflight<T, E>
where
    T: Clone + Send,
    E: Clone + Send,
{
    pub fn new() -> Self {
        Self::with_timeout(Duration::from_millis(SINGLEFLIGHT_WAIT_TIMEOUT_MS))
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            timeout,
        }
    }

    pub fn call(&self, key: &str, fetch: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let mut fetch = Some(fetch);
        let mut joined: Option<Arc<Flight<T, E>>> = None;
        let mut re_electing = false;
        loop {
            let flight = match joined.take() {
                Some(flight) => flight,
                None => {
                    let mut registry = self.registry();
                    let slot = registry.entry(key.to_string()).or_insert_with(|| Slot {
                        current: None,
                        outstanding: 0,
                    });
                    if let Some(flight) = slot.current.clone() {
                        flight
                    } else {
                        let generation = if re_electing || slot.outstanding > 0 {
                            Generation::Replacement(Weak::new())
                        } else {
                            Generation::Original
                        };
                        let flight = Arc::new(Flight::new(generation));
                        slot.current = Some(Arc::clone(&flight));
                        slot.outstanding += 1;
                        drop(registry);
                        let fetch = fetch.take().expect("fetch is consumed only by a leader");
                        return self.lead(key, flight, fetch);
                    }
                }
            };

            let state = flight.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(result) = Self::wait(&flight, state, self.timeout) {
                return result;
            }

            re_electing = true;
            let mut registry = self.registry();
            if let Some(result) = Self::completed(&flight) {
                return result;
            }
            if let Some(successor) = Self::successor(&flight) {
                joined = Some(successor);
                continue;
            }
            let current = registry.get(key).and_then(|slot| slot.current.clone());
            match current {
                Some(current) if Arc::ptr_eq(&current, &flight) => {
                    debug_assert!(matches!(flight.generation, Generation::Original));
                    let replacement = Arc::new(Flight::new(Generation::Replacement(
                        Arc::downgrade(&flight),
                    )));
                    flight
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .successor = Some(Arc::clone(&replacement));
                    let slot = registry
                        .get_mut(key)
                        .expect("a registered flight has a slot");
                    slot.current = Some(Arc::clone(&replacement));
                    slot.outstanding += 1;
                    drop(registry);
                    let fetch = fetch.take().expect("fetch is consumed only by a leader");
                    return self.lead(key, replacement, fetch);
                }
                Some(current) => joined = Some(current),
                None => {}
            }
        }
    }

    fn lead(
        &self,
        key: &str,
        flight: Arc<Flight<T, E>>,
        fetch: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let mut unsettled = Unsettled {
            registry: &self.inner,
            key,
            flight: &flight,
            armed: true,
        };
        let result = fetch();
        let mut registry = self.registry();
        Self::publish(&flight, result.clone());
        release(&mut registry, key, &flight);
        unsettled.armed = false;
        result
    }

    fn registry(&self) -> MutexGuard<'_, Registry<T, E>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn publish(flight: &Flight<T, E>, result: Result<T, E>) {
        let peer = match &flight.generation {
            Generation::Original => Self::successor(flight),
            Generation::Replacement(original) => original.upgrade(),
        };
        if let (Ok(value), Some(peer)) = (&result, peer) {
            peer.finish_once(Ok(value.clone()));
        }
        flight.finish_once(result);
    }

    fn wait(
        flight: &Flight<T, E>,
        state: MutexGuard<'_, FlightState<T, E>>,
        timeout: Duration,
    ) -> Option<Result<T, E>> {
        let pending = |s: &mut FlightState<T, E>| s.result.is_none() && !s.abandoned;
        let state = if matches!(flight.generation, Generation::Replacement(_)) {
            flight
                .ready
                .wait_while(state, pending)
                .unwrap_or_else(|e| e.into_inner())
        } else {
            flight
                .ready
                .wait_timeout_while(state, timeout, pending)
                .unwrap_or_else(|e| e.into_inner())
                .0
        };
        state.result.clone()
    }

    fn successor(flight: &Flight<T, E>) -> Option<Arc<Flight<T, E>>> {
        flight
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .successor
            .clone()
    }

    fn completed(flight: &Flight<T, E>) -> Option<Result<T, E>> {
        let state = flight.state.lock().unwrap_or_else(|e| e.into_inner());
        state.result.clone()
    }
}

impl<T, E> Default for Singleflight<T, E>
where
    T: Clone + Send,
    E: Clone + Send,
{
    fn default() -> Self {
        Self::new()
    }
}

struct Unsettled<'a, T, E> {
    registry: &'a Mutex<Registry<T, E>>,
    key: &'a str,
    flight: &'a Arc<Flight<T, E>>,
    armed: bool,
}

impl<T, E> Drop for Unsettled<'_, T, E> {
    fn drop(&mut self) {
        if self.armed {
            let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            release(&mut registry, self.key, self.flight);
            let mut state = self.flight.state.lock().unwrap_or_else(|e| e.into_inner());
            state.abandoned = true;
            self.flight.ready.notify_all();
        }
    }
}

fn release<T, E>(registry: &mut Registry<T, E>, key: &str, flight: &Arc<Flight<T, E>>) {
    let Some(slot) = registry.get_mut(key) else {
        return;
    };
    slot.outstanding -= 1;
    if slot
        .current
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, flight))
    {
        slot.current = None;
    }
    if slot.outstanding == 0 && slot.current.is_none() {
        registry.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Barrier,
    };
    use std::thread;
    use std::time::{Duration, Instant};

    use super::{flight_key, Singleflight, SINGLEFLIGHT_WAIT_TIMEOUT_MS};

    fn tracked_fetch(
        inflight: &AtomicUsize,
        peak: &AtomicUsize,
        hold: Duration,
        body: &str,
    ) -> Result<Vec<u8>, String> {
        let now = inflight.fetch_add(1, Ordering::SeqCst) + 1;
        peak.fetch_max(now, Ordering::SeqCst);
        thread::sleep(hold);
        inflight.fetch_sub(1, Ordering::SeqCst);
        Ok(body.as_bytes().to_vec())
    }

    #[test]
    fn flight_key_is_the_normalized_segment_id_only() {
        assert_eq!(
            flight_key("<a-seg0@synthetic.test>"),
            "a-seg0@synthetic.test"
        );
        assert_eq!(
            flight_key("  <a-seg0@synthetic.test>  "),
            flight_key("a-seg0@synthetic.test")
        );
        assert_ne!(
            flight_key("<a-seg0@synthetic.test>"),
            flight_key("<a-seg1@synthetic.test>"),
            "different segments must not share a flight"
        );
    }

    #[test]
    fn default_wait_timeout_is_the_documented_5s() {
        assert_eq!(
            SINGLEFLIGHT_WAIT_TIMEOUT_MS, 5_000,
            "worker README documents this value; change both together"
        );
    }

    #[test]
    fn fifty_way_concurrent_same_segment_coalesces_to_one_fetch() {
        let group = Arc::new(Singleflight::<Vec<u8>, String>::new());
        let upstream_calls = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(Barrier::new(50));
        let key = flight_key("<a-seg0@synthetic.test>");

        thread::scope(|s| {
            let mut handles = Vec::with_capacity(50);
            for _ in 0..50 {
                let (group, upstream_calls, start) = (
                    Arc::clone(&group),
                    Arc::clone(&upstream_calls),
                    Arc::clone(&start),
                );
                let key = key.clone();
                handles.push(s.spawn(move || {
                    start.wait();
                    group.call(&key, || {
                        upstream_calls.fetch_add(1, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(100));
                        Ok::<_, String>(b"segment-bytes".to_vec())
                    })
                }));
            }
            for h in handles {
                let got = h.join().expect("worker thread").expect("fetch ok");
                assert_eq!(got, b"segment-bytes");
            }
        });
        assert_eq!(
            upstream_calls.load(Ordering::SeqCst),
            1,
            "50 concurrent identical fetches must cost 1 upstream call"
        );
    }

    #[test]
    fn timed_out_waiters_elect_exactly_one_replacement_leader() {
        const WAITERS: usize = 12;
        let group = Arc::new(Singleflight::<Vec<u8>, String>::with_timeout(
            Duration::from_millis(50),
        ));
        let upstream_calls = Arc::new(AtomicUsize::new(0));
        let leader_registered = Arc::new(AtomicBool::new(false));
        let start = Arc::new(Barrier::new(WAITERS));
        let key = flight_key("<slow-seg@synthetic.test>");

        thread::scope(|s| {
            let (group_l, calls_l, registered_l) = (
                Arc::clone(&group),
                Arc::clone(&upstream_calls),
                Arc::clone(&leader_registered),
            );
            let key_l = key.clone();
            let leader = s.spawn(move || {
                group_l.call(&key_l, || {
                    calls_l.fetch_add(1, Ordering::SeqCst);
                    registered_l.store(true, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(600));
                    Ok::<_, String>(b"leader-bytes".to_vec())
                })
            });

            let deadline = Instant::now() + Duration::from_secs(5);
            while !leader_registered.load(Ordering::SeqCst) {
                assert!(Instant::now() < deadline, "leader never registered");
                thread::yield_now();
            }

            let mut waiters = Vec::with_capacity(WAITERS);
            for _ in 0..WAITERS {
                let (group_w, calls_w, start_w) = (
                    Arc::clone(&group),
                    Arc::clone(&upstream_calls),
                    Arc::clone(&start),
                );
                let key_w = key.clone();
                waiters.push(s.spawn(move || {
                    start_w.wait();
                    group_w.call(&key_w, || {
                        calls_w.fetch_add(1, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(150));
                        Ok::<_, String>(b"replacement-bytes".to_vec())
                    })
                }));
            }

            for waiter in waiters {
                assert_eq!(
                    waiter.join().expect("waiter thread").unwrap(),
                    b"replacement-bytes",
                    "every waiter rides the one replacement flight"
                );
            }
            assert_eq!(
                leader.join().expect("leader thread").unwrap(),
                b"leader-bytes",
                "the replaced leader still completes with its own result"
            );
        });

        assert_eq!(
            upstream_calls.load(Ordering::SeqCst),
            2,
            "12 timed-out waiters must cost exactly one extra fetch, not 12"
        );
    }

    #[test]
    fn original_error_does_not_fail_waiters_parked_on_a_successful_replacement() {
        let group = Arc::new(Singleflight::<Vec<u8>, String>::with_timeout(
            Duration::from_millis(100),
        ));
        let upstream_calls = Arc::new(AtomicUsize::new(0));
        let leader_registered = Arc::new(AtomicBool::new(false));
        let key = flight_key("<slow-seg@synthetic.test>");

        thread::scope(|s| {
            let (group_l, calls_l, registered_l) = (
                Arc::clone(&group),
                Arc::clone(&upstream_calls),
                Arc::clone(&leader_registered),
            );
            let key_l = key.clone();
            let leader = s.spawn(move || {
                group_l.call(&key_l, || {
                    calls_l.fetch_add(1, Ordering::SeqCst);
                    registered_l.store(true, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(200));
                    Err::<Vec<u8>, _>("original-failed".to_string())
                })
            });

            let deadline = Instant::now() + Duration::from_secs(5);
            while !leader_registered.load(Ordering::SeqCst) {
                assert!(Instant::now() < deadline, "leader never registered");
                thread::yield_now();
            }

            let (group_r, calls_r) = (Arc::clone(&group), Arc::clone(&upstream_calls));
            let key_r = key.clone();
            let replacement = s.spawn(move || {
                group_r.call(&key_r, || {
                    calls_r.fetch_add(1, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(160));
                    Ok::<_, String>(b"replacement-bytes".to_vec())
                })
            });

            thread::sleep(Duration::from_millis(50));
            let (group_w, calls_w) = (Arc::clone(&group), Arc::clone(&upstream_calls));
            let key_w = key.clone();
            let staggered = s.spawn(move || {
                group_w.call(&key_w, || {
                    calls_w.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, String>(b"third-fetch".to_vec())
                })
            });

            assert_eq!(
                staggered.join().expect("staggered waiter thread"),
                Ok(b"replacement-bytes".to_vec()),
                "a parked replacement waiter takes the replacement's success, not the original's error"
            );
            assert_eq!(
                replacement.join().expect("replacement thread"),
                Ok(b"replacement-bytes".to_vec())
            );
            assert_eq!(
                leader.join().expect("leader thread"),
                Err("original-failed".to_string())
            );
        });

        assert_eq!(upstream_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn no_third_concurrent_fetch_beside_a_superseded_leader() {
        let group = Singleflight::<Vec<u8>, String>::with_timeout(Duration::from_millis(50));
        let inflight = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let leader_registered = AtomicBool::new(false);
        let fresh_registered = AtomicBool::new(false);
        let key = flight_key("<stall-seg@synthetic.test>");

        thread::scope(|s| {
            let stalled = s.spawn(|| {
                group.call(&key, || {
                    leader_registered.store(true, Ordering::SeqCst);
                    tracked_fetch(&inflight, &peak, Duration::from_millis(1_000), "stalled")
                })
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !leader_registered.load(Ordering::SeqCst) {
                assert!(Instant::now() < deadline, "leader never registered");
                thread::yield_now();
            }

            let replaced = group.call(&key, || {
                tracked_fetch(&inflight, &peak, Duration::from_millis(20), "replacement")
            });
            assert_eq!(replaced, Ok(b"replacement".to_vec()));

            let fresh = s.spawn(|| {
                group.call(&key, || {
                    fresh_registered.store(true, Ordering::SeqCst);
                    tracked_fetch(&inflight, &peak, Duration::from_millis(400), "fresh")
                })
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !fresh_registered.load(Ordering::SeqCst) {
                assert!(Instant::now() < deadline, "fresh leader never registered");
                thread::yield_now();
            }
            let late = s.spawn(|| {
                group.call(&key, || {
                    tracked_fetch(&inflight, &peak, Duration::from_millis(400), "late")
                })
            });

            assert_eq!(fresh.join().expect("fresh thread"), Ok(b"fresh".to_vec()));
            assert_eq!(late.join().expect("late thread"), Ok(b"fresh".to_vec()));
            assert_eq!(
                stalled.join().expect("stalled thread"),
                Ok(b"stalled".to_vec())
            );
        });

        assert!(
            peak.load(Ordering::SeqCst) <= 2,
            "at most two concurrent upstream fetches per key, saw {}",
            peak.load(Ordering::SeqCst)
        );
    }

    #[test]
    fn panicking_leader_releases_key_for_a_later_successful_fetch() {
        let group = Singleflight::<Vec<u8>, String>::new();
        let key = flight_key("<panic-seg@synthetic.test>");
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = group.call(&key, || -> Result<Vec<u8>, String> {
                panic!("simulated upstream panic")
            });
        }));
        assert!(panic.is_err());

        let result = group.call(&key, || Ok::<_, String>(b"recovered".to_vec()));
        assert_eq!(result.unwrap(), b"recovered");
    }

    #[test]
    fn panicking_result_clone_releases_the_leaders_claim() {
        struct PanicOnClone;

        impl Clone for PanicOnClone {
            fn clone(&self) -> Self {
                panic!("simulated panic while publishing a fetch result")
            }
        }

        let group = Singleflight::<PanicOnClone, &str>::new();
        let key = "segment";
        let panic = std::panic::catch_unwind(|| group.call(key, || Ok(PanicOnClone)));
        assert!(panic.is_err());
        assert!(group.registry().is_empty());
        assert!(matches!(
            group.call(key, || Err("next fetch")),
            Err("next fetch")
        ));
        assert!(group.registry().is_empty());
    }

    #[test]
    fn replacement_panic_wakes_a_parked_waiter() {
        let group = Singleflight::<(), ()>::with_timeout(Duration::ZERO);
        let group = &group;
        let key = "segment";
        thread::scope(|scope| {
            group
                .call(key, || {
                    let mut waiter = None;
                    let mut replacement = None;
                    let mut synchronized = false;
                    let (finished, outcome) = std::sync::mpsc::channel();
                    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        group.call(key, || {
                            let flight =
                                group.registry().get(key).unwrap().current.clone().unwrap();
                            replacement = Some(Arc::clone(&flight));
                            let (entering_wait, ready) = std::sync::mpsc::channel();
                            waiter = Some(scope.spawn(move || {
                                let state = flight.state.lock().unwrap();
                                entering_wait.send(()).unwrap();
                                let result = Singleflight::wait(&flight, state, Duration::ZERO);
                                if result.is_none() {
                                    group.call(key, || Ok(())).unwrap();
                                }
                                finished.send(result).unwrap();
                            }));
                            synchronized = ready.recv_timeout(Duration::from_secs(2)).is_ok();
                            panic!("simulated replacement panic");
                        })
                    }));
                    let result = outcome.recv_timeout(Duration::from_secs(2));
                    if result.is_err() {
                        Singleflight::publish(&replacement.unwrap(), Ok(()));
                    }
                    assert!(panic.is_err());
                    assert!(synchronized, "the waiter must park before the panic");
                    waiter.unwrap().join().unwrap();
                    assert_eq!(result, Ok(None), "abandonment must notify parked waiters");
                    Ok(())
                })
                .unwrap();
        });
    }

    #[test]
    fn singleflight_shares_in_flight_only_not_as_a_cache() {
        let group = Singleflight::<Vec<u8>, String>::new();
        let key = flight_key("<a-seg0@synthetic.test>");
        let calls = AtomicUsize::new(0);
        for _ in 0..2 {
            let got = group
                .call(&key, || {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, String>(b"v".to_vec())
                })
                .unwrap();
            assert_eq!(got, b"v");
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "a completed flight must not serve later calls; freshness is the cache's job"
        );
    }
}

#[cfg(test)]
mod bug_0e1b94f1;
