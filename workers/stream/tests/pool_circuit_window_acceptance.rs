use nntune_stream::pool::{CircuitState, Pool, CIRCUIT_WINDOW_MS};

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
