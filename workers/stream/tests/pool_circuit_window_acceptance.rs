use nntune_stream::pool::{
    CircuitState, Lane, Pool, CIRCUIT_FAILURE_THRESHOLD, CIRCUIT_OPEN_MS, CIRCUIT_WINDOW_MS,
};

#[test]
fn two_close_failures_then_window_expiry_restarts_streak() {
    let mut pool: Pool<()> = Pool::new(4);
    pool.record_provider_error();
    pool.record_provider_error();
    assert!(!pool.quarantined(), "2 failures must not open");
    pool.advance(CIRCUIT_WINDOW_MS + 1);
    pool.record_provider_error();
    assert!(
        !pool.quarantined(),
        "window expired: count restarts at 1, breaker stays closed"
    );
    assert_eq!(pool.circuit_state(), CircuitState::Closed);
    pool.record_provider_error();
    assert!(!pool.quarantined());
    pool.record_provider_error();
    assert!(
        pool.quarantined(),
        "three new-window failures must open the breaker"
    );
}

#[test]
fn stale_failure_at_cooldown_expiry_still_allows_recovery_probe() {
    let mut pool = Pool::<()>::new(4);
    let stale = pool.try_acquire(Lane::Playback).unwrap();
    for _ in 0..CIRCUIT_FAILURE_THRESHOLD {
        pool.record_provider_error();
    }
    pool.advance(CIRCUIT_OPEN_MS);
    pool.record_provider_error_for(stale.id);
    pool.release(stale, None);

    assert_eq!(pool.circuit_state(), CircuitState::HalfOpen);
    let probe = pool.try_acquire(Lane::Playback).expect("probe admitted");
    assert!(pool.record_probe_success_for(probe.id));
    assert_eq!(pool.circuit_state(), CircuitState::Closed);
}
