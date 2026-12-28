use nntune_stream::pool::{
    CircuitState, Lane, Pool, CIRCUIT_FAILURE_THRESHOLD, CIRCUIT_OPEN_MS, CIRCUIT_WINDOW_MS,
};

#[path = "support/provider_failure.rs"]
mod provider_failure;

#[test]
fn two_close_failures_then_window_expiry_restarts_streak() {
    let mut pool: Pool<()> = Pool::new(4);
    provider_failure::record(&mut pool);
    provider_failure::record(&mut pool);
    assert!(!pool.quarantined(), "2 failures must not open");
    pool.advance(CIRCUIT_WINDOW_MS + 1);
    provider_failure::record(&mut pool);
    assert!(
        !pool.quarantined(),
        "window expired: count restarts at 1, breaker stays closed"
    );
    assert_eq!(pool.circuit_state(), CircuitState::Closed);
    provider_failure::record(&mut pool);
    assert!(!pool.quarantined());
    provider_failure::record(&mut pool);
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
        provider_failure::record(&mut pool);
    }
    pool.advance(CIRCUIT_OPEN_MS);
    pool.record_provider_error_for(stale.id);
    pool.release(stale, None);

    assert_eq!(pool.circuit_state(), CircuitState::HalfOpen);
    let probe = pool.try_acquire(Lane::Playback).expect("probe admitted");
    assert!(pool.record_probe_success_for(probe.id));
    assert_eq!(pool.circuit_state(), CircuitState::Closed);
}

#[test]
fn a_failure_counts_once_for_a_live_lease_of_this_pool() {
    let mut pool = Pool::<()>::new(4);
    let mut other = Pool::<()>::new(1);
    let foreign = other.try_acquire(Lane::Playback).unwrap();
    let first = pool.try_acquire(Lane::Playback).unwrap();
    let id = first.id;
    pool.record_provider_error_for(id);
    pool.record_provider_error_for(id);
    pool.release(first, None);
    pool.record_provider_error_for(id);
    pool.record_provider_error_for(foreign.id);
    let second = pool.try_acquire(Lane::Playback).unwrap();
    pool.record_provider_error_for(second.id);
    assert_eq!(pool.circuit_state(), CircuitState::Closed);
    let third = pool.try_acquire(Lane::Playback).unwrap();
    pool.record_provider_error_for(third.id);
    assert_eq!(pool.circuit_state(), CircuitState::Open);
}
