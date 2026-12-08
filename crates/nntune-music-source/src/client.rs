//! HTTP client core: request building, bounded retries and status mapping.
//! The [`crate::MusicSource`] operations live in `client_ops`.

use std::cell::RefCell;

use serde::de::DeserializeOwned;

use crate::link::WireFileList;
use crate::{
    HttpRequest, HttpResponse, HttpTransport, Method, MusicSourceConfig, MusicSourceError,
    TransportError,
};

/// Larger JSON bodies are refused rather than parsed.
pub const MAX_RESPONSE_BYTES: usize = 1 << 20;
const BACKOFF_BASE_MS: u32 = 500;
const BACKOFF_CAP_MS: u32 = 4_000;

/// A [`crate::MusicSource`] over HTTP. The per-key job cap
/// (`max_concurrent_jobs`) is enforced by the caller's queue; the source's
/// own `429 jobs_in_flight_limit` surfaces as
/// [`MusicSourceError::ConcurrencyCapReached`] and is never retried inline.
pub struct HttpMusicSource<T> {
    config: MusicSourceConfig,
    transport: T,
    /// The last file listing, reused for that job's other files while its
    /// grants last: the source key allows only so many requests a minute.
    pub(crate) listing: RefCell<Option<WireFileList>>,
}

impl<T: HttpTransport> HttpMusicSource<T> {
    pub fn new(config: MusicSourceConfig, transport: T) -> Self {
        let listing = RefCell::new(None);
        Self {
            config,
            transport,
            listing,
        }
    }

    pub fn config(&self) -> &MusicSourceConfig {
        &self.config
    }

    /// Authenticated JSON request to `base_url + path_and_query`.
    pub(crate) fn request(&self, method: Method, path_and_query: &str) -> HttpRequest {
        HttpRequest {
            method,
            url: format!("{}{path_and_query}", self.config.base_url()),
            headers: vec![
                (
                    "Authorization".into(),
                    self.config.api_key().bearer_header(),
                ),
                ("Accept".into(), "application/json".into()),
            ],
            body: None,
        }
    }

    /// Send with bounded retries on transient failures only. Only for
    /// calls that are safe to repeat: reads, and job starts (which carry
    /// an idempotency key).
    pub(crate) async fn call<R: DeserializeOwned>(
        &self,
        request: HttpRequest,
    ) -> Result<R, MusicSourceError> {
        self.send_json(request, self.config.max_attempts()).await
    }

    /// Send exactly once, for calls the contract does not make idempotent.
    pub(crate) async fn call_once<R: DeserializeOwned>(
        &self,
        request: HttpRequest,
    ) -> Result<R, MusicSourceError> {
        self.send_json(request, 1).await
    }

    async fn send_json<R: DeserializeOwned>(
        &self,
        request: HttpRequest,
        max_attempts: u32,
    ) -> Result<R, MusicSourceError> {
        let mut attempt = 1;
        loop {
            let sent = self
                .transport
                .send(request.clone(), self.config.timeout_ms());
            let result = match sent.await {
                Ok(response) => decode(&response),
                Err(TransportError::Timeout) => Err(MusicSourceError::Timeout),
                Err(TransportError::Network) => Err(MusicSourceError::Transport),
            };
            match result {
                Err(e) if e.is_retryable() && attempt < max_attempts => {
                    let backoff = BACKOFF_BASE_MS << (attempt - 1).min(8);
                    self.transport.sleep_ms(backoff.min(BACKOFF_CAP_MS)).await;
                    attempt += 1;
                }
                other => return other,
            }
        }
    }
}

fn decode<R: DeserializeOwned>(response: &HttpResponse) -> Result<R, MusicSourceError> {
    // Status first, so an oversized error body never hides a retry signal;
    // the size cap applies only before a body is parsed.
    let fits = response.body.len() <= MAX_RESPONSE_BYTES;
    let retry_after_s = response
        .header("Retry-After")
        .and_then(|v| v.trim().parse::<u32>().ok());
    match response.status {
        200..=299 if !fits => Err(MusicSourceError::BadResponse("response too large")),
        200..=299 => serde_json::from_slice(&response.body)
            .map_err(|_| MusicSourceError::BadResponse("invalid JSON")),
        400 | 422 => Err(MusicSourceError::BadRequest),
        401 | 403 => Err(MusicSourceError::Unauthorized),
        404 => Err(MusicSourceError::NotFound),
        429 => {
            let body: serde_json::Value = match fits {
                true => serde_json::from_slice(&response.body).unwrap_or_default(),
                false => serde_json::Value::Null,
            };
            if body["error"] == "jobs_in_flight_limit" {
                Err(MusicSourceError::ConcurrencyCapReached { retry_after_s })
            } else {
                Err(MusicSourceError::RateLimited { retry_after_s })
            }
        }
        status => Err(MusicSourceError::Server { status }),
    }
}

/// Percent-encode a query value: RFC 3986 unreserved characters pass.
pub(crate) fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
#[path = "client_tests.rs"]
pub(crate) mod tests;
