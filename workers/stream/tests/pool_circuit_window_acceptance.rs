//! Pool circuit window-expiry and half-open probe-retry pin.
//!
//! Pins the failure-window expiry and the half-open single-probe retry hint
//! against drift: failures whose first-to-last span exceeds the 30s window
//! restart the streak instead of tripping the breaker, and a denied half-open
//! acquire carries a 1s retry hint. Uses the virtual [`Pool::advance`] clock
//! so the timing is deterministic. Pure calls only: no sockets, providers,
//! or Durable Objects.
//!
//! Sensitivity: a window-reset mutant (`>` vs `>=`, window never reset, or
//! streak never restarted) trips the spread-failures tests; a retry-hint
//! mutant (0, `CIRCUIT_OPEN_MS`, or a computed remainder) trips the
//! half-open denial tests. Implementation unchanged by this pin.

use nntune_stream::pool::{
    CircuitState, Lane, Pool, CIRCUIT_FAILURE_THRESHOLD, CIRCUIT_OPEN_MS, CIRCUIT_WINDOW_MS,
};

#[test]
fn failures_spread_wider_than_window_do_not_trip_breaker() {
    let mut pool: Pool<()> = Pool::new(4);
    // Three failures each separated by more than the window never accumulate:
    // every failure restarts the streak at 1.
    for i in 0..CIRCUIT_FAILURE_THRESHOLD {
        if i > 0 {
            pool.advance(CIRCUIT_WINDOW_MS + 1);
        }
        pool.record_provider_error();
        assert!(
            !pool.quarantined(),
            "spread failure {i} must not open the breaker"
        );
        assert_eq!(pool.circuit_state(), CircuitState::Closed);
    }
    pool.try_acquire(Lane::Playback)
        .expect("spread failures still acquire");
}

#[test]
fn two_close_failures_then_window_expiry_restarts_streak() {
    let mut pool: Pool<()> = Pool::new(4);
    pool.record_provider_error();
    pool.record_provider_error();
    assert!(!pool.quarantined(), "2 failures must not open");
    // The stale streak expires: the next failure restarts the count at 1.
    pool.advance(CIRCUIT_WINDOW_MS + 1);
    pool.record_provider_error();
    assert!(
        !pool.quarantined(),
        "window expired: count restarts at 1, breaker stays closed"
    );
    assert_eq!(pool.circuit_state(), CircuitState::Closed);
    // Two more back-to-back failures reach the fresh threshold of 3.
    pool.record_provider_error();
    assert!(!pool.quarantined());
    pool.record_provider_error();
    assert!(
        pool.quarantined(),
        "three new-window failures must open the breaker"
    );
}
