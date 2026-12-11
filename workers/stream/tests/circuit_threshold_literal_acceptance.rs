use nntune_stream::pool::{
    CircuitState, Lane, Pool, PoolError, CIRCUIT_FAILURE_THRESHOLD, CIRCUIT_OPEN_MS,
};

#[test]
fn circuit_failure_threshold_is_three() {
    assert_eq!(
        CIRCUIT_FAILURE_THRESHOLD, 3,
        "circuit breaker must open after exactly 3 consecutive windowed failures"
    );
}

#[test]
fn two_windowed_failures_leave_breaker_closed_third_opens_it() {
    let mut pool: Pool<()> = Pool::new(4);

    pool.record_provider_error();
    assert!(
        !pool.quarantined(),
        "failure 1 of 3 must not open the breaker"
    );
    assert_eq!(pool.circuit_state(), CircuitState::Closed);
    pool.try_acquire(Lane::Playback)
        .expect("one failure still acquires");

    pool.record_provider_error();
    assert!(
        !pool.quarantined(),
        "failure 2 of 3 must not open the breaker"
    );
    assert_eq!(pool.circuit_state(), CircuitState::Closed);
    pool.try_acquire(Lane::Playback)
        .expect("two failures still acquire");

    pool.record_provider_error();
    assert!(pool.quarantined(), "failure 3 of 3 must open the breaker");
    assert_eq!(pool.circuit_state(), CircuitState::Open);
    let err = pool
        .try_acquire(Lane::Playback)
        .expect_err("open breaker denies acquires");
    assert_eq!(
        err,
        PoolError::Quarantined {
            retry_after_ms: 30_000,
        }
    );
    assert_eq!(
        err,
        PoolError::Quarantined {
            retry_after_ms: CIRCUIT_OPEN_MS,
        }
    );
}
