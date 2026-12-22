use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::api_error::ApiError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanLimits {
    pub max_concurrent_jobs: u32,
    pub searches_per_min: u32,
    pub nzb_per_hour: u32,
}

pub const PLAN_BASE: PlanLimits = PlanLimits {
    max_concurrent_jobs: 2,
    searches_per_min: 10,
    nzb_per_hour: 20,
};
pub const PLAN_5X: PlanLimits = PlanLimits {
    max_concurrent_jobs: 6,
    searches_per_min: 40,
    nzb_per_hour: 80,
};
pub const PLAN_20X: PlanLimits = PlanLimits {
    max_concurrent_jobs: 12,
    searches_per_min: 120,
    nzb_per_hour: 240,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TokenBucket {
    capacity: f64,
    tokens: f64,
    refill_per_sec: f64,
    last_tick_s: u64,
}

impl TokenBucket {
    pub fn new(capacity: f64, refill_per_sec: f64, now_s: u64) -> Self {
        Self {
            capacity: capacity.max(0.0),
            tokens: capacity.max(0.0),
            refill_per_sec: refill_per_sec.max(0.0),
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

    pub fn take(&mut self, now_s: u64, n: f64) -> bool {
        if !n.is_finite() || n <= 0.0 {
            return false;
        }
        if now_s > self.last_tick_s {
            let dt = (now_s - self.last_tick_s) as f64;
            self.tokens = (self.tokens + dt * self.refill_per_sec).min(self.capacity);
            self.last_tick_s = now_s;
        }
        if self.tokens >= n {
            self.tokens -= n;
            true
        } else {
            false
        }
    }

    pub fn remaining(&self, now_s: u64) -> f64 {
        if now_s > self.last_tick_s {
            let dt = (now_s - self.last_tick_s) as f64;
            (self.tokens + dt * self.refill_per_sec).min(self.capacity)
        } else {
            self.tokens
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

pub const SEARCH_MAX_ATTEMPTS: u32 = PLAN_BASE.searches_per_min;
pub const SEARCH_WINDOW_SECS: u64 = 60;
pub const SEARCH_RATE_LIMIT_STATUS: u16 = 429;
pub const RETRY_AFTER_HEADER: &str = "retry-after";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchDecision {
    Allow,
    Deny { retry_after_secs: u64 },
}

pub fn check_search_throttle(
    ip: &mut TokenBucket,
    account: &mut TokenBucket,
    now_s: u64,
) -> SearchDecision {
    if ip.remaining(now_s) >= 1.0 && account.remaining(now_s) >= 1.0 {
        let _ = ip.take(now_s, 1.0);
        let _ = account.take(now_s, 1.0);
        SearchDecision::Allow
    } else {
        SearchDecision::Deny {
            retry_after_secs: ip
                .retry_after_secs(now_s)
                .max(account.retry_after_secs(now_s)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchRateLimitConfig {
    pub max_attempts: u32,
    pub window_secs: u64,
}

impl Default for SearchRateLimitConfig {
    fn default() -> Self {
        Self {
            max_attempts: SEARCH_MAX_ATTEMPTS,
            window_secs: SEARCH_WINDOW_SECS,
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

impl SearchRateLimitConfig {
    pub fn from_vars(vars: &HashMap<String, String>) -> Self {
        let defaults = Self::default();
        Self {
            max_attempts: parse_nonzero(vars, "SEARCH_RATE_LIMIT_MAX", defaults.max_attempts),
            window_secs: parse_nonzero(vars, "SEARCH_RATE_LIMIT_WINDOW_SECS", defaults.window_secs),
        }
    }
}

pub fn search_retry_after_header(secs: u64) -> String {
    secs.to_string()
}

pub fn search_rate_limited_body() -> String {
    ApiError::rate_limited("too many requests").body_json()
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SearchThrottleKey {
    ip: String,
    account: String,
}

impl SearchThrottleKey {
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

impl std::fmt::Debug for SearchThrottleKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchThrottleKey")
            .field("ip", &"[redacted]")
            .field("account", &self.account)
            .finish()
    }
}

pub const SEARCH_THROTTLE_MAX_KEYS: usize = 4096;

#[derive(Debug, Default)]
pub struct SearchThrottleStore {
    by_ip: HashMap<String, TokenBucket>,
    by_account: HashMap<String, TokenBucket>,
    last_pruned_s: Option<u64>,
}

impl SearchThrottleStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check(
        &mut self,
        key: &SearchThrottleKey,
        cfg: &SearchRateLimitConfig,
        now_s: u64,
    ) -> SearchDecision {
        let now_s = now_s.max(self.last_pruned_s.unwrap_or_default());
        let fresh = || TokenBucket::per_window(cfg.max_attempts, cfg.window_secs, now_s);
        let mut ip_bucket = self.by_ip.get(key.ip()).copied().unwrap_or_else(fresh);
        let mut account_bucket = self
            .by_account
            .get(key.account())
            .copied()
            .unwrap_or_else(fresh);
        let decision = check_search_throttle(&mut ip_bucket, &mut account_bucket, now_s);
        if decision == SearchDecision::Allow {
            if self.needs_slot(key) && self.last_pruned_s != Some(now_s) {
                self.by_ip
                    .retain(|_, bucket| bucket.remaining(now_s) < bucket.capacity);
                self.by_account
                    .retain(|_, bucket| bucket.remaining(now_s) < bucket.capacity);
                self.last_pruned_s = Some(now_s);
            }
            if self.needs_slot(key) {
                return SearchDecision::Deny {
                    retry_after_secs: 1,
                };
            }
            self.by_ip.insert(key.ip().to_string(), ip_bucket);
            self.by_account
                .insert(key.account().to_string(), account_bucket);
        }
        decision
    }

    fn needs_slot(&self, key: &SearchThrottleKey) -> bool {
        (self.by_ip.len() >= SEARCH_THROTTLE_MAX_KEYS && !self.by_ip.contains_key(key.ip()))
            || (self.by_account.len() >= SEARCH_THROTTLE_MAX_KEYS
                && !self.by_account.contains_key(key.account()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_exhausts_then_refills() {
        let mut b = TokenBucket::per_window(10, 60, 1_000);
        for _ in 0..10 {
            assert!(b.take(1_000, 1.0));
        }
        assert!(!b.take(1_000, -1.0));
        assert!(!b.take(1_000, 1.0));
        assert!(b.take(1_060, 1.0));
    }

    #[test]
    fn backwards_clock_never_grants_extra() {
        let mut b = TokenBucket::per_window(1, 60, 1_000);
        assert!(b.take(1_000, 1.0));
        assert!(!b.take(1_000, 1.0));
        assert!(!b.take(900, 1.0));
        assert!(b.take(1_060, 1.0));
    }
}
