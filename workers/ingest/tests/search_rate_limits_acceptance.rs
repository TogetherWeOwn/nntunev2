use nntune_ingest::rate_limit::{
    check_search_throttle, search_retry_after_header, SearchDecision, SearchRateLimitConfig,
    SearchThrottleKey, TokenBucket, RETRY_AFTER_HEADER, SEARCH_RATE_LIMIT_STATUS,
};
use std::collections::HashMap;

const NOW: u64 = 1_700_000_000;
const TEST_IP: &str = "203.0.113.9";
const TEST_ACCOUNT: &str = "user-acceptance";

fn is_allow(d: &SearchDecision) -> bool {
    matches!(d, SearchDecision::Allow)
}

fn denied_retry(d: &SearchDecision) -> u64 {
    match d {
        SearchDecision::Deny { retry_after_secs } => *retry_after_secs,
        SearchDecision::Allow => panic!("expected Deny, got Allow"),
    }
}

fn vars(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn search_buckets(cfg: &SearchRateLimitConfig, now: u64) -> (TokenBucket, TokenBucket) {
    (
        TokenBucket::per_window(cfg.max_attempts, cfg.window_secs, now),
        TokenBucket::per_window(cfg.max_attempts, cfg.window_secs, now),
    )
}

#[test]
fn bucket_burst_then_denies_without_overdraft() {
    let mut b = TokenBucket::per_window(4, 8, NOW);
    for _ in 0..4 {
        assert!(b.take(NOW, 1.0));
    }
    assert!(!b.take(NOW, 1.0), "exhausted bucket must deny");
    assert_eq!(b.remaining(NOW), 0.0);
    let mut full = TokenBucket::per_window(4, 8, NOW);
    assert!(!full.take(NOW, 5.0), "over-capacity take must fail");
    assert_eq!(full.remaining(NOW), 4.0);
}

#[test]
fn bucket_backwards_clock_never_grants_extra() {
    let mut b = TokenBucket::per_window(4, 8, NOW);
    for _ in 0..4 {
        assert!(b.take(NOW, 1.0));
    }
    assert!(!b.take(NOW - 1_000, 1.0), "clock skew must not refill");
    assert_eq!(b.remaining(NOW - 1_000), 0.0);
}

#[test]
fn dual_gate_allows_single_legit_search_and_counts_one_each() {
    let cfg = SearchRateLimitConfig::default();
    let (mut ip, mut account) = search_buckets(&cfg, NOW);
    assert!(is_allow(&check_search_throttle(&mut ip, &mut account, NOW)));
    assert_eq!(ip.remaining(NOW), 9.0);
    assert_eq!(account.remaining(NOW), 9.0);
}

#[test]
fn dual_gate_denies_when_either_bucket_is_empty() {
    let mut ip = TokenBucket::per_window(1, 60, NOW);
    let mut account = TokenBucket::per_window(100, 60, NOW);
    assert!(ip.take(NOW, 1.0));
    let d = check_search_throttle(&mut ip, &mut account, NOW);
    assert!(!is_allow(&d));
    assert!(denied_retry(&d) >= 1);
    let mut ip2 = TokenBucket::per_window(100, 60, NOW);
    let mut account2 = TokenBucket::per_window(1, 60, NOW);
    assert!(account2.take(NOW, 1.0));
    let d2 = check_search_throttle(&mut ip2, &mut account2, NOW);
    assert!(!is_allow(&d2));
    assert!(denied_retry(&d2) >= 1);
}

#[test]
fn dual_gate_denied_attempt_consumes_nothing() {
    let mut ip = TokenBucket::per_window(2, 8, NOW);
    let mut account = TokenBucket::per_window(1, 8, NOW);
    assert!(is_allow(&check_search_throttle(&mut ip, &mut account, NOW)));
    assert_eq!((ip.remaining(NOW), account.remaining(NOW)), (1.0, 0.0));
    assert!(!is_allow(&check_search_throttle(
        &mut ip,
        &mut account,
        NOW
    )));
    assert!(!is_allow(&check_search_throttle(
        &mut ip,
        &mut account,
        NOW
    )));
    assert_eq!(ip.remaining(NOW), 1.0, "denials must not consume");
    assert_eq!(account.remaining(NOW), 0.0);
}

#[test]
fn throttled_searcher_recovers_after_window_for_one_legit_search() {
    let cfg = SearchRateLimitConfig::default();
    let (mut ip, mut account) = search_buckets(&cfg, NOW);
    for _ in 0..cfg.max_attempts {
        assert!(is_allow(&check_search_throttle(&mut ip, &mut account, NOW)));
    }
    assert!(!is_allow(&check_search_throttle(
        &mut ip,
        &mut account,
        NOW
    )));
    assert!(is_allow(&check_search_throttle(
        &mut ip,
        &mut account,
        NOW + cfg.window_secs
    )));
}

#[test]
fn rate_limited_status_is_429_with_retry_after_header() {
    assert_eq!(SEARCH_RATE_LIMIT_STATUS, 429);
    assert_eq!(RETRY_AFTER_HEADER, "retry-after");
    assert_eq!(search_retry_after_header(2), "2");
    assert_eq!(search_retry_after_header(0), "0");
    assert_eq!(search_retry_after_header(3_600), "3600");
}

#[test]
fn invalid_config_fails_closed_to_documented_defaults() {
    assert_eq!(
        SearchRateLimitConfig::from_vars(&HashMap::new()),
        SearchRateLimitConfig::default()
    );
    for pairs in [
        &[("SEARCH_RATE_LIMIT_MAX", "abc")][..],
        &[("SEARCH_RATE_LIMIT_MAX", "")][..],
        &[("SEARCH_RATE_LIMIT_MAX", "0")][..],
        &[("SEARCH_RATE_LIMIT_WINDOW_SECS", "-5")][..],
        &[("SEARCH_RATE_LIMIT_WINDOW_SECS", "0")][..],
    ] {
        let cfg = SearchRateLimitConfig::from_vars(&vars(pairs));
        assert_eq!(
            cfg,
            SearchRateLimitConfig::default(),
            "invalid vars must fall back to defaults: {pairs:?}"
        );
    }
}

#[test]
fn throttle_keys_never_print_ip_in_cleartext() {
    let key = SearchThrottleKey::new(TEST_IP, TEST_ACCOUNT);
    let dumped = format!("{key:?}");
    assert!(
        !dumped.contains(TEST_IP),
        "throttle key Debug leaked the IP: {dumped}"
    );
    assert!(
        !dumped.contains("113.9"),
        "throttle key Debug leaked IP material: {dumped}"
    );
}
