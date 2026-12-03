//! Polite, source-neutral HTTP reads for one feed run: request spacing,
//! bounded `429`/`503` retries after `Retry-After` (seconds) or
//! `X-RateLimit-Reset-In`, a pause after `X-RateLimit-Remaining: 0`, and
//! one wait budget. URLs are set at runtime; the User-Agent is generic.
//! Only parsed results are cached, so data a parser drops (such as
//! ListenBrainz tags) is never stored.

use crate::{FeedError, MAX_BODY};
use serde::{de::DeserializeOwned, Serialize};
use std::fmt;

#[cfg(test)]
mod tests;

/// Generic and non-identifying.
pub const USER_AGENT: &str = "popularity-feed/1.0";
const MAX_RETRIES: u32 = 2;
const DEFAULT_BACKOFF_SECS: u64 = 10;
const MAX_BACKOFF_SECS: u64 = 60;

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// The decoded body. The transport stops reading after
    /// `MAX_BODY + 1` bytes, so an oversized body is still rejected here.
    pub body: Vec<u8>,
}

impl Response {
    fn secs(&self, name: &str) -> Option<u64> {
        let (_, v) = self
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))?;
        v.trim().parse().ok()
    }

    /// The server's requested pause. A `Retry-After` date is not parsed
    /// and falls back to the default.
    fn backoff_ms(&self) -> u64 {
        let secs = self
            .secs("retry-after")
            .or_else(|| self.secs("x-ratelimit-reset-in"));
        secs.unwrap_or(DEFAULT_BACKOFF_SECS).min(MAX_BACKOFF_SECS) * 1_000
    }
}

/// HTTP GET with a timeout and a bounded decoded body, and sleep;
/// supplied by the Worker or a test fake.
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait Transport {
    async fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<Response, FeedError>;
    async fn sleep_ms(&self, ms: u64);
}

/// Best-effort response cache (a cache error is a miss).
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait Cache {
    async fn get(&self, key: &str) -> Option<String>;
    async fn put(&self, key: &str, value: &str, ttl_secs: u32);
}

/// An API token read from a Worker secret, sent as
/// `Authorization: Token <value>`. It never prints, so it can't reach a log.
pub struct Secret(String);

impl Secret {
    /// `None` for an empty value or one with whitespace or control
    /// characters, which could split the header.
    pub fn token(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let valid = !raw.is_empty() && !raw.chars().any(|c| c.is_whitespace() || c.is_control());
        valid.then(|| Self(format!("Token {raw}")))
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

pub struct Request<'a> {
    pub url: &'a str,
    /// Must cover every input the parser uses besides the body.
    pub cache_key: &'a str,
    pub ttl_secs: u32,
    pub auth: Option<&'a Secret>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub spacing_ms: u64,
    /// Total time one run may spend waiting, spacing included.
    pub wait_budget_ms: u64,
}

impl Policy {
    pub const DEFAULT: Self = Self {
        spacing_ms: 1_000,
        wait_budget_ms: 600_000,
    };
}

/// One run's client. Not shared across runs.
pub struct Fetcher<'a, T, C> {
    transport: &'a T,
    cache: &'a C,
    policy: Policy,
    sent: u32,
    next_wait_ms: u64,
    waited_ms: u64,
}

impl<'a, T: Transport, C: Cache> Fetcher<'a, T, C> {
    pub fn new(transport: &'a T, cache: &'a C, policy: Policy) -> Self {
        Self {
            transport,
            cache,
            policy,
            sent: 0,
            next_wait_ms: 0,
            waited_ms: 0,
        }
    }

    /// The cached result, or a fetch parsed by `parse`. `204` and `404`
    /// are an empty result and are cached too.
    pub async fn get<V: Serialize + DeserializeOwned + Default>(
        &mut self,
        request: &Request<'_>,
        parse: impl FnOnce(&[u8]) -> Result<V, FeedError>,
    ) -> Result<V, FeedError> {
        let key = format!("pf:v1:{}", request.cache_key);
        if let Some(hit) = self.cache.get(&key).await {
            if let Ok(value) = serde_json::from_str(&hit) {
                return Ok(value);
            }
        }
        let response = self.fetch(request).await?;
        let value = match response.status {
            200 if response.body.len() > MAX_BODY => return Err(FeedError::Malformed),
            200 => parse(&response.body)?,
            204 | 404 => V::default(),
            status => return Err(FeedError::Upstream(status)),
        };
        if let Ok(text) = serde_json::to_string(&value) {
            self.cache.put(&key, &text, request.ttl_secs).await;
        }
        Ok(value)
    }

    async fn wait(&mut self, ms: u64) -> Result<(), FeedError> {
        if ms == 0 {
            return Ok(());
        }
        if self.waited_ms + ms > self.policy.wait_budget_ms {
            return Err(FeedError::RateLimited);
        }
        self.waited_ms += ms;
        self.transport.sleep_ms(ms).await;
        Ok(())
    }

    async fn fetch(&mut self, request: &Request<'_>) -> Result<Response, FeedError> {
        let mut headers = vec![("User-Agent", USER_AGENT)];
        if let Some(Secret(value)) = request.auth {
            headers.push(("Authorization", value));
        }
        let mut retries = 0;
        loop {
            let spacing = if self.sent > 0 {
                self.policy.spacing_ms
            } else {
                0
            };
            let pending = std::mem::take(&mut self.next_wait_ms);
            self.wait(spacing.max(pending)).await?;
            self.sent += 1;
            let response = self.transport.get(request.url, &headers).await?;
            if matches!(response.status, 429 | 503) {
                // Later requests on this client honour the window too.
                self.next_wait_ms = response.backoff_ms();
                if retries == MAX_RETRIES {
                    return Err(FeedError::RateLimited);
                }
                retries += 1;
                continue;
            }
            if response.secs("x-ratelimit-remaining") == Some(0) {
                self.next_wait_ms = response.backoff_ms();
            }
            return Ok(response);
        }
    }
}
