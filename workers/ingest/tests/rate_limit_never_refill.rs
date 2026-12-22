use nntune_ingest::rate_limit::TokenBucket;

const NOW: u64 = 1_700_000_000;

#[test]
fn exhausted_zero_window_reports_max() {
    let mut b = TokenBucket::per_window(4, 0, NOW);
    for _ in 0..4 {
        assert!(b.take(NOW, 1.0), "zero-window bucket starts full");
    }
    assert!(!b.take(NOW, 1.0), "exhausted bucket must deny");
    assert_eq!(b.remaining(NOW), 0.0);
    assert_eq!(
        b.retry_after_secs(NOW),
        u64::MAX,
        "never-refilling bucket must report u64::MAX"
    );
    assert_eq!(b.remaining(NOW + 3_600), 0.0);
    assert_eq!(
        b.retry_after_secs(NOW + 3_600),
        u64::MAX,
        "never-refilling bucket must stay u64::MAX after time passes"
    );
}
