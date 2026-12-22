use nntune_api::rate_limit::{
    RateLimitConfig, TokenBucket, MAX_BUDGET_SLOTS, VAULT_TEST_IP_MAX_ATTEMPTS,
    VAULT_TEST_MAX_ATTEMPTS,
};
use std::collections::HashMap;

fn vars(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn clamped_config_admits_exactly_a_full_cap_burst() {
    let cfg = RateLimitConfig::from_vars(&vars(&[("AUTH_RATE_LIMIT_MAX", "9999")]));
    assert_eq!(cfg.auth_max_attempts, MAX_BUDGET_SLOTS);
    let now = 1_700_000_000u64;
    let mut bucket = TokenBucket::per_window(cfg.auth_max_attempts, cfg.auth_window_secs, now);
    for i in 0..MAX_BUDGET_SLOTS {
        assert!(
            bucket.take(now, 1.0),
            "take {i} of the capped burst must pass"
        );
    }
    assert!(!bucket.take(now, 1.0), "take past the cap must deny");
    let defaults = RateLimitConfig::default();
    assert_eq!(defaults.vault_test_max_attempts, VAULT_TEST_MAX_ATTEMPTS);
    assert_eq!(
        defaults.vault_test_ip_max_attempts,
        VAULT_TEST_IP_MAX_ATTEMPTS
    );
}
