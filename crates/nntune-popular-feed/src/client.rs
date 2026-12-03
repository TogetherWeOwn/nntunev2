//! Polite ListenBrainz reads for one feed run: a response cache, at least
//! one second between requests, `X-RateLimit-*` back-off, bounded 429
//! retries and a total wait budget. The User-Agent is generic.
//!
//! The cache holds parsed entries only (see [`crate::listenbrainz`] for the
//! tag rule), keyed by the genre blocklist fingerprint so a changed
//! blocklist refetches.

use crate::listenbrainz::{parse_artist_top, parse_sitewide};
use crate::{is_mbid, Entry, FeedError};

#[cfg(test)]
mod tests;

pub const BASE_URL: &str = "https://api.listenbrainz.org";
/// Generic and non-identifying, as the feed's source etiquette requires.
pub const USER_AGENT: &str = "popularity-feed/1.0";
/// Minimum gap between two network requests in one run.
pub const MIN_SPACING_MS: u64 = 1_000;
const MAX_429_RETRIES: u32 = 2;
const DEFAULT_RESET_SECS: u64 = 10;
const MAX_RESET_SECS: u64 = 60;
/// Total time one run may spend waiting on the source.
pub const WAIT_BUDGET_MS: u64 = 90_000;
const SITEWIDE_TTL_SECS: u32 = 6 * 3600;
const ARTIST_TTL_SECS: u32 = 24 * 3600;

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    fn header_u64(&self, name: &str) -> Option<u64> {
        let (_, v) = self
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))?;
        v.trim().parse().ok()
    }
}

/// HTTP GET (with a timeout and a bounded body) and sleep, supplied by
/// the Worker or a test fake.
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait Transport {
    async fn get(&self, url: &str, user_agent: &str) -> Result<Response, FeedError>;
    async fn sleep_ms(&self, ms: u64);
}

/// Best-effort response cache (a cache error is a miss).
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait Cache {
    async fn get(&self, key: &str) -> Option<String>;
    async fn put(&self, key: &str, value: &str, ttl_secs: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Range {
    Week,
    Month,
}

impl Range {
    fn as_str(self) -> &'static str {
        match self {
            Range::Week => "week",
            Range::Month => "month",
        }
    }
}

/// FNV-1a over the sorted blocklist, so a changed blocklist misses the cache.
fn fingerprint(genres: &[String]) -> u64 {
    let mut sorted: Vec<&str> = genres.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    sorted
        .iter()
        .flat_map(|g| g.bytes().chain(*b","))
        .fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        })
}

/// One run's polite client. Not shared across runs.
pub struct Client<'a, T, C> {
    transport: &'a T,
    cache: &'a C,
    sent: u32,
    next_wait_ms: u64,
    waited_ms: u64,
}

impl<'a, T: Transport, C: Cache> Client<'a, T, C> {
    pub fn new(transport: &'a T, cache: &'a C) -> Self {
        Self {
            transport,
            cache,
            sent: 0,
            next_wait_ms: 0,
            waited_ms: 0,
        }
    }

    pub fn requests_sent(&self) -> u32 {
        self.sent
    }

    pub async fn sitewide(&mut self, range: Range, count: u32) -> Result<Vec<Entry>, FeedError> {
        let count = count.clamp(1, 100);
        let key = format!("lb:v1:sitewide:{}:{count}", range.as_str());
        let url = format!(
            "{BASE_URL}/1/stats/sitewide/recordings?range={}&count={count}",
            range.as_str()
        );
        self.cached(&key, &url, SITEWIDE_TTL_SECS, parse_sitewide)
            .await
    }

    pub async fn artist_top(
        &mut self,
        artist: &str,
        blocked_genres: &[String],
    ) -> Result<Vec<Entry>, FeedError> {
        if !is_mbid(artist) {
            return Err(FeedError::Malformed);
        }
        let key = format!("lb:v1:artist:{artist}:{:016x}", fingerprint(blocked_genres));
        let url = format!("{BASE_URL}/1/popularity/top-recordings-for-artist/{artist}");
        self.cached(&key, &url, ARTIST_TTL_SECS, |b| {
            parse_artist_top(b, blocked_genres)
        })
        .await
    }

    async fn cached(
        &mut self,
        key: &str,
        url: &str,
        ttl: u32,
        parse: impl Fn(&[u8]) -> Result<Vec<Entry>, FeedError>,
    ) -> Result<Vec<Entry>, FeedError> {
        if let Some(hit) = self.cache.get(key).await {
            if let Ok(entries) = serde_json::from_str(&hit) {
                return Ok(entries);
            }
        }
        let response = self.fetch(url).await?;
        let entries = match response.status {
            200 => parse(&response.body)?,
            // No statistics yet, or an artist the source does not know.
            204 | 404 => Vec::new(),
            _ => return Err(FeedError::Upstream(response.status)),
        };
        if let Ok(value) = serde_json::to_string(&entries) {
            self.cache.put(key, &value, ttl).await;
        }
        Ok(entries)
    }

    async fn wait(&mut self, ms: u64) -> Result<(), FeedError> {
        if ms == 0 {
            return Ok(());
        }
        if self.waited_ms + ms > WAIT_BUDGET_MS {
            return Err(FeedError::RateLimited);
        }
        self.waited_ms += ms;
        self.transport.sleep_ms(ms).await;
        Ok(())
    }

    async fn fetch(&mut self, url: &str) -> Result<Response, FeedError> {
        let mut retries = 0;
        loop {
            let spacing = if self.sent > 0 { MIN_SPACING_MS } else { 0 };
            let pending = std::mem::take(&mut self.next_wait_ms);
            self.wait(spacing.max(pending)).await?;
            self.sent += 1;
            let response = self.transport.get(url, USER_AGENT).await?;
            let reset_ms = response
                .header_u64("x-ratelimit-reset-in")
                .unwrap_or(DEFAULT_RESET_SECS)
                .min(MAX_RESET_SECS)
                * 1_000;
            if response.status == 429 {
                // Later reads on this client still honour the window.
                self.next_wait_ms = reset_ms;
                if retries == MAX_429_RETRIES {
                    return Err(FeedError::RateLimited);
                }
                retries += 1;
                continue;
            }
            if response.header_u64("x-ratelimit-remaining") == Some(0) {
                self.next_wait_ms = reset_ms;
            }
            return Ok(response);
        }
    }
}
