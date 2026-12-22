use std::collections::HashMap;

pub const AUTH_MAX_ATTEMPTS: u32 = 10;
pub const AUTH_WINDOW_SECS: u64 = 60;
pub const VAULT_TEST_MAX_ATTEMPTS: u32 = crate::vault::TEST_CONNECTION_MAX_ATTEMPTS;
pub const VAULT_TEST_WINDOW_SECS: u64 = crate::vault::TEST_CONNECTION_WINDOW_SECS;
pub const VAULT_TEST_IP_MAX_ATTEMPTS: u32 = VAULT_TEST_MAX_ATTEMPTS * 5;

pub const MAX_BUDGET_SLOTS: u32 = 3000;

pub const RATE_LIMIT_STATUS: u16 = 429;
pub const RETRY_AFTER_HEADER: &str = "retry-after";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TokenBucket {
    capacity: f64,
    tokens: f64,
    refill_per_sec: f64,
    last_tick_s: u64,
}

impl TokenBucket {
    pub fn new(capacity: f64, refill_per_sec: f64, now_s: u64) -> Self {
        let nonnegative_finite = |value: f64| {
            if value.is_finite() {
                value.max(0.0)
            } else {
                0.0
            }
        };
        let capacity = nonnegative_finite(capacity);
        Self {
            capacity,
            tokens: capacity,
            refill_per_sec: nonnegative_finite(refill_per_sec),
            last_tick_s: now_s,
        }
    }

    pub fn per_window(n: u32, window_s: u64, now_s: u64) -> Self {
        let rate = if window_s == 0 {
            0.0
        } else {
            f64::from(n) / window_s as f64
        };
        Self::new(f64::from(n), rate, now_s)
    }

    pub fn remaining(&self, now_s: u64) -> f64 {
        if now_s > self.last_tick_s {
            let dt = (now_s - self.last_tick_s) as f64;
            (self.tokens + dt * self.refill_per_sec).min(self.capacity)
        } else {
            self.tokens
        }
    }

    pub fn take(&mut self, now_s: u64, n: f64) -> bool {
        if !n.is_finite() || n < 0.0 {
            return false;
        }
        let available = self.remaining(now_s);
        if available >= n {
            self.tokens = available - n;
            if now_s > self.last_tick_s {
                self.last_tick_s = now_s;
            }
            true
        } else {
            false
        }
    }

    pub fn retry_after_secs(&self, now_s: u64) -> u64 {
        let available = self.remaining(now_s);
        if available >= 1.0 {
            return 0;
        }
        if self.refill_per_sec <= 0.0 {
            return u64::MAX;
        }
        let wait = (1.0 - available) / self.refill_per_sec;
        (wait - 1e-9).ceil().max(1.0) as u64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThrottleDecision {
    Allow,
    Deny { retry_after_secs: u64 },
}

pub fn check_dual_throttle(
    ip: &mut TokenBucket,
    account: &mut TokenBucket,
    now_s: u64,
) -> ThrottleDecision {
    if ip.remaining(now_s) >= 1.0 && account.remaining(now_s) >= 1.0 {
        let _ = ip.take(now_s, 1.0);
        let _ = account.take(now_s, 1.0);
        ThrottleDecision::Allow
    } else {
        ThrottleDecision::Deny {
            retry_after_secs: ip
                .retry_after_secs(now_s)
                .max(account.retry_after_secs(now_s)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitConfig {
    pub auth_max_attempts: u32,
    pub auth_window_secs: u64,
    pub vault_test_max_attempts: u32,
    pub vault_test_window_secs: u64,
    pub vault_test_ip_max_attempts: u32,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            auth_max_attempts: AUTH_MAX_ATTEMPTS,
            auth_window_secs: AUTH_WINDOW_SECS,
            vault_test_max_attempts: VAULT_TEST_MAX_ATTEMPTS,
            vault_test_window_secs: VAULT_TEST_WINDOW_SECS,
            vault_test_ip_max_attempts: VAULT_TEST_IP_MAX_ATTEMPTS,
        }
    }
}

fn parse_nonzero<T: std::str::FromStr + Default + PartialEq>(
    vars: &HashMap<String, String>,
    key: &str,
    fallback: T,
) -> T {
    match vars.get(key).and_then(|v| v.parse::<T>().ok()) {
        Some(value) if value != T::default() => value,
        _ => fallback,
    }
}

fn parse_capped_max(vars: &HashMap<String, String>, key: &str, fallback: u32) -> u32 {
    parse_nonzero::<u32>(vars, key, fallback).min(MAX_BUDGET_SLOTS)
}

impl RateLimitConfig {
    pub fn from_vars(vars: &HashMap<String, String>) -> Self {
        let defaults = Self::default();
        let vault_test_max_attempts = parse_capped_max(
            vars,
            "VAULT_TEST_RATE_LIMIT_MAX",
            defaults.vault_test_max_attempts,
        );
        Self {
            auth_max_attempts: parse_capped_max(
                vars,
                "AUTH_RATE_LIMIT_MAX",
                defaults.auth_max_attempts,
            ),
            auth_window_secs: parse_nonzero(
                vars,
                "AUTH_RATE_LIMIT_WINDOW_SECS",
                defaults.auth_window_secs,
            ),
            vault_test_max_attempts,
            vault_test_window_secs: parse_nonzero(
                vars,
                "VAULT_TEST_RATE_LIMIT_WINDOW_SECS",
                defaults.vault_test_window_secs,
            ),
            vault_test_ip_max_attempts: parse_capped_max(
                vars,
                "VAULT_TEST_IP_RATE_LIMIT_MAX",
                vault_test_max_attempts.saturating_mul(5),
            ),
        }
    }
}

pub fn retry_after_header_value(secs: u64) -> String {
    secs.to_string()
}

pub fn rate_limited_body() -> String {
    r#"{"error":"too many requests"}"#.to_string()
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ThrottleKey {
    ip: String,
    account: String,
}

impl ThrottleKey {
    pub fn new(ip: &str, account: &str) -> Self {
        Self {
            ip: ip.to_string(),
            account: account.to_string(),
        }
    }

    pub fn ip(&self) -> &str {
        &self.ip
    }

    pub fn account(&self) -> &str {
        &self.account
    }
}

impl std::fmt::Debug for ThrottleKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThrottleKey")
            .field("ip", &"[redacted]")
            .field("account", &self.account)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn configured_max_above_store_cap_clamps_instead_of_denying_all() {
        for raw in ["3001", "5000", &u32::MAX.to_string()] {
            let cfg = RateLimitConfig::from_vars(&vars(&[
                ("AUTH_RATE_LIMIT_MAX", raw),
                ("VAULT_TEST_RATE_LIMIT_MAX", raw),
                ("VAULT_TEST_IP_RATE_LIMIT_MAX", raw),
            ]));
            assert_eq!(cfg.auth_max_attempts, MAX_BUDGET_SLOTS, "{raw}");
            assert_eq!(cfg.vault_test_max_attempts, MAX_BUDGET_SLOTS, "{raw}");
            assert_eq!(cfg.vault_test_ip_max_attempts, MAX_BUDGET_SLOTS, "{raw}");
        }
        let cfg = RateLimitConfig::from_vars(&vars(&[("AUTH_RATE_LIMIT_MAX", "100")]));
        assert_eq!(cfg.auth_max_attempts, 100);
        let cfg = RateLimitConfig::from_vars(&vars(&[("AUTH_RATE_LIMIT_MAX", "200")]));
        assert_eq!(cfg.auth_max_attempts, 200);
        let cfg = RateLimitConfig::from_vars(&vars(&[("AUTH_RATE_LIMIT_MAX", "3000")]));
        assert_eq!(cfg.auth_max_attempts, MAX_BUDGET_SLOTS);
    }

    #[test]
    fn vault_ip_cap_defaults_above_account_cap_and_has_own_var() {
        let defaults = RateLimitConfig::default();
        assert_eq!(
            defaults.vault_test_ip_max_attempts,
            VAULT_TEST_IP_MAX_ATTEMPTS
        );
        assert!(
            defaults.vault_test_ip_max_attempts > defaults.vault_test_max_attempts,
            "NAT-shared IP budget must exceed the per-account budget"
        );
        let cfg = RateLimitConfig::from_vars(&vars(&[("VAULT_TEST_IP_RATE_LIMIT_MAX", "7")]));
        assert_eq!(cfg.vault_test_ip_max_attempts, 7);
        assert_eq!(cfg.vault_test_max_attempts, VAULT_TEST_MAX_ATTEMPTS);
        let cfg = RateLimitConfig::from_vars(&vars(&[("VAULT_TEST_RATE_LIMIT_MAX", "10")]));
        assert_eq!(cfg.vault_test_max_attempts, 10);
        assert_eq!(cfg.vault_test_ip_max_attempts, 50);
        let cfg = RateLimitConfig::from_vars(&vars(&[("VAULT_TEST_RATE_LIMIT_MAX", "30")]));
        assert_eq!(cfg.vault_test_ip_max_attempts, 150);
        let cfg = RateLimitConfig::from_vars(&vars(&[("VAULT_TEST_RATE_LIMIT_MAX", "1000")]));
        assert_eq!(cfg.vault_test_ip_max_attempts, MAX_BUDGET_SLOTS);
        let cfg = RateLimitConfig::from_vars(&vars(&[
            ("VAULT_TEST_RATE_LIMIT_MAX", "10"),
            ("VAULT_TEST_IP_RATE_LIMIT_MAX", "12"),
        ]));
        assert_eq!(cfg.vault_test_ip_max_attempts, 12);
    }

    #[test]
    fn fractional_and_invalid_takes_are_safe() {
        let mut b = TokenBucket::per_window(4, 8, 100);
        assert!(!b.take(100, f64::NAN));
        assert!(!b.take(100, -1.0));
        assert_eq!(b.remaining(100), 4.0);
        assert!(b.take(100, 0.5));
        assert_eq!(b.remaining(100), 3.5);
    }

    #[test]
    fn constructor_table_pins_capacity_and_refill_floors() {
        for (capacity, refill, want_remaining) in [
            (-5.0, 1.0, 0.0),
            (-0.5, 10.0, 0.0),
            (0.0, 1.0, 0.0),
            (0.0, 0.0, 0.0),
            (5.0, -2.0, 5.0),
            (5.0, 0.0, 5.0),
            (f64::NAN, 1.0, 0.0),
            (5.0, f64::NAN, 5.0),
            (f64::NAN, f64::NAN, 0.0),
        ] {
            let b = TokenBucket::new(capacity, refill, 100);
            assert_eq!(
                b.remaining(100),
                want_remaining,
                "capacity={capacity} refill={refill}"
            );
        }
        let mut b = TokenBucket::new(-4.0, 2.0, 100);
        assert!(!b.take(100, 1.0));
        assert_eq!(b.remaining(1_000), 0.0);
        for refill in [-3.0, f64::NAN] {
            let mut b = TokenBucket::new(2.0, refill, 100);
            assert!(b.take(100, 2.0), "refill={refill}");
            assert_eq!(b.remaining(100), 0.0, "refill={refill}");
            assert_eq!(b.remaining(100 + 3_600), 0.0, "refill={refill}");
            assert_eq!(b.retry_after_secs(100 + 3_600), u64::MAX, "refill={refill}");
        }
    }

    #[test]
    fn retry_after_secs_ceils_subsecond_waits_to_one() {
        for (capacity, refill, take) in [
            (1.0, 10.0, 1.0),
            (1.0, 100.0, 1.0),
            (2.0, 4.0, 1.9),
            (10.0, 1.0, 9.5),
        ] {
            let mut b = TokenBucket::new(capacity, refill, 100);
            assert!(b.take(100, take), "cap={capacity} refill={refill}");
            assert!(
                b.remaining(100) < 1.0,
                "cap={capacity} refill={refill}: test setup must leave <1 token"
            );
            assert_eq!(
                b.retry_after_secs(100),
                1,
                "cap={capacity} refill={refill} take={take}"
            );
        }
        let mut b = TokenBucket::new(1.0, 1.0, 100);
        assert!(b.take(100, 1e-10));
        assert!(b.remaining(100) < 1.0);
        assert_eq!(b.retry_after_secs(100), 1);
        let mut b = TokenBucket::new(2.0, 1.0, 100);
        assert!(b.take(100, 2.0));
        assert_eq!(b.retry_after_secs(100), 1);
        let mut b = TokenBucket::new(3.0, 0.5, 100);
        assert!(b.take(100, 3.0));
        assert_eq!(b.retry_after_secs(100), 2);
    }
}
