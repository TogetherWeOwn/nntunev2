use nntune_api::auth::AuthError;
use nntune_api::rate_limit::{
    check_dual_throttle, rate_limited_body, RateLimitConfig, ThrottleDecision, ThrottleKey,
    TokenBucket,
};
use std::collections::HashMap;

const NOW: u64 = 1_700_000_000;
const TEST_IP: &str = "203.0.113.7";
const TEST_ACCOUNT: &str = "user-acceptance";

fn is_allow(d: &ThrottleDecision) -> bool {
    matches!(d, ThrottleDecision::Allow)
}

fn denied_retry(d: &ThrottleDecision) -> u64 {
    match d {
        ThrottleDecision::Deny { retry_after_secs } => *retry_after_secs,
        ThrottleDecision::Allow => panic!("expected Deny, got Allow"),
    }
}

fn vars(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn auth_buckets(cfg: &RateLimitConfig, now: u64) -> (TokenBucket, TokenBucket) {
    (
        TokenBucket::per_window(cfg.auth_max_attempts, cfg.auth_window_secs, now),
        TokenBucket::per_window(cfg.auth_max_attempts, cfg.auth_window_secs, now),
    )
}

// NOTE: exact `retry_after_secs` / `remaining` values are asserted only on
// binary-exact buckets (capacity 4, window 8, rate 0.5/s). Decimal-rate
// buckets (10/60) assert `>= 1` only — `ceil` on inexact floats must not be
// pinned to a single integer here.

#[test]
fn bucket_burst_then_denies_without_overdraft() {
    let mut b = TokenBucket::per_window(4, 8, NOW);
    for _ in 0..4 {
        assert!(b.take(NOW, 1.0));
    }
    assert!(!b.take(NOW, 1.0), "exhausted bucket must deny");
    assert_eq!(b.remaining(NOW), 0.0);
    let mut full = TokenBucket::per_window(4, 8, NOW);
    assert!(!full.take(NOW, 5.0));
    assert_eq!(full.remaining(NOW), 4.0);
}

#[test]
fn bucket_refills_after_window_and_recovers_full_burst() {
    let mut b = TokenBucket::per_window(4, 8, NOW);
    for _ in 0..4 {
        assert!(b.take(NOW, 1.0));
    }
    assert!(!b.take(NOW, 1.0));
    assert_eq!(b.remaining(NOW + 4), 2.0);
    assert!(b.take(NOW + 4, 1.0));
    assert!(b.take(NOW + 4, 1.0));
    assert!(!b.take(NOW + 4, 1.0));
    let mut c = TokenBucket::per_window(4, 8, NOW);
    for _ in 0..4 {
        assert!(c.take(NOW, 1.0));
    }
    for _ in 0..4 {
        assert!(c.take(NOW + 8, 1.0), "window must fully refill");
    }
    assert!(!c.take(NOW + 8, 1.0));
}

#[test]
fn bucket_backwards_clock_never_grants_extra() {
    let mut b = TokenBucket::per_window(4, 8, NOW);
    for _ in 0..4 {
        assert!(b.take(NOW, 1.0));
    }
    assert!(!b.take(NOW, 1.0));
    assert!(!b.take(NOW - 1_000, 1.0), "clock skew must not refill");
    assert_eq!(b.remaining(NOW - 1_000), 0.0);
}

#[test]
fn bucket_retry_after_counts_down_to_next_token() {
    let mut b = TokenBucket::per_window(4, 8, NOW);
    assert_eq!(b.retry_after_secs(NOW), 0, "full bucket: no wait");
    assert!(b.take(NOW, 3.0));
    assert_eq!(b.retry_after_secs(NOW), 0, "one token left: no wait");
    assert!(b.take(NOW, 1.0));
    assert_eq!(b.retry_after_secs(NOW), 2);
    assert_eq!(b.retry_after_secs(NOW + 1), 1);
    assert_eq!(b.retry_after_secs(NOW + 2), 0);
}

#[test]
fn dual_gate_allows_single_legit_flow_and_counts_one_each() {
    let (mut ip, mut account) = auth_buckets(&RateLimitConfig::default(), NOW);
    assert!(is_allow(&check_dual_throttle(&mut ip, &mut account, NOW)));
    assert_eq!(ip.remaining(NOW), 9.0);
    assert_eq!(account.remaining(NOW), 9.0);
}

#[test]
fn dual_gate_denies_when_either_bucket_is_empty() {
    let mut ip = TokenBucket::per_window(1, 60, NOW);
    let mut account = TokenBucket::per_window(100, 60, NOW);
    assert!(ip.take(NOW, 1.0));
    let d = check_dual_throttle(&mut ip, &mut account, NOW);
    assert!(!is_allow(&d));
    assert!(denied_retry(&d) >= 1);
    let mut ip2 = TokenBucket::per_window(100, 60, NOW);
    let mut account2 = TokenBucket::per_window(1, 60, NOW);
    assert!(account2.take(NOW, 1.0));
    let d2 = check_dual_throttle(&mut ip2, &mut account2, NOW);
    assert!(!is_allow(&d2));
    assert!(denied_retry(&d2) >= 1);
}

#[test]
fn dual_gate_denial_retry_after_is_the_max_of_both_buckets() {
    let mut ip = TokenBucket::per_window(4, 8, NOW);
    for _ in 0..4 {
        assert!(ip.take(NOW, 1.0));
    }
    let mut account = TokenBucket::per_window(1, 60, NOW);
    assert!(account.take(NOW, 1.0));
    let d = check_dual_throttle(&mut ip, &mut account, NOW);
    assert_eq!(denied_retry(&d), 60);
}

#[test]
fn dual_gate_denied_attempt_consumes_nothing() {
    let mut ip = TokenBucket::per_window(2, 8, NOW);
    let mut account = TokenBucket::per_window(1, 8, NOW);
    assert!(is_allow(&check_dual_throttle(&mut ip, &mut account, NOW)));
    assert_eq!((ip.remaining(NOW), account.remaining(NOW)), (1.0, 0.0));
    assert!(!is_allow(&check_dual_throttle(&mut ip, &mut account, NOW)));
    assert!(!is_allow(&check_dual_throttle(&mut ip, &mut account, NOW)));
    assert_eq!(ip.remaining(NOW), 1.0, "denials must not consume");
    assert_eq!(account.remaining(NOW), 0.0);
}

#[test]
fn rate_limited_body_is_generic_and_leaks_nothing() {
    let body = rate_limited_body();
    let parsed: serde_json::Value = serde_json::from_str(&body).expect("body must be JSON");
    assert_eq!(parsed["error"], "too many requests");
    for secret in [
        TEST_IP,
        TEST_ACCOUNT,
        "s3cret",
        "super-secret-pw",
        "test-api-key-1",
        "acceptance-magic-token",
    ] {
        assert!(
            !body.contains(secret),
            "rate-limit body must not echo per-request data: {secret}"
        );
    }
}

#[test]
fn invalid_config_fails_closed_to_documented_defaults() {
    assert_eq!(
        RateLimitConfig::from_vars(&HashMap::new()),
        RateLimitConfig::default()
    );
    for pairs in [
        &[("AUTH_RATE_LIMIT_MAX", "abc")][..],
        &[("AUTH_RATE_LIMIT_MAX", "")][..],
        &[("AUTH_RATE_LIMIT_MAX", "0")][..],
        &[("AUTH_RATE_LIMIT_WINDOW_SECS", "-5")][..],
        &[("VAULT_TEST_RATE_LIMIT_MAX", "unlimited")][..],
        &[("VAULT_TEST_RATE_LIMIT_WINDOW_SECS", "0")][..],
    ] {
        let cfg = RateLimitConfig::from_vars(&vars(pairs));
        assert_eq!(
            cfg,
            RateLimitConfig::default(),
            "invalid vars must fall back to defaults: {pairs:?}"
        );
    }
}

#[test]
fn throttle_keys_never_print_ip_in_cleartext() {
    let key = ThrottleKey::new(TEST_IP, TEST_ACCOUNT);
    let dumped = format!("{key:?}");
    assert!(
        !dumped.contains(TEST_IP),
        "throttle key Debug leaked the IP: {dumped}"
    );
    assert!(
        !dumped.contains("113.7"),
        "throttle key Debug leaked IP material: {dumped}"
    );
    assert_eq!(
        AuthError::Invalid.to_string(),
        "check your email and try again"
    );
}
