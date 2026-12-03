//! Generic music-source API client contract for missing-track requests.
//!
//! A music source is any service configured by base URL + API key that can
//! search by ISRC, UPC or artist+title, run track or album fetch jobs,
//! report job status and list finished files behind short-lived signed
//! links. NNTune never names or depends on a
//! particular provider: everything here is the generic wire contract v2
//! (see [`wire`]) and the matcher's input/output types (see [`matching`]).
//!
//! Pure and runtime-free (native + wasm32). The runtime supplies an
//! [`HttpTransport`]; no trait carries `Send` bounds because Workers are
//! single-threaded. All of it is dormant until a caller wires it in behind
//! its own default-off setting.

#![forbid(unsafe_code)]

pub mod callback;
pub mod client;
mod client_ops;
pub mod config;
pub mod ids;
pub mod link;
pub mod matching;
pub mod transport;
pub mod wire;

pub use callback::verify_callback;
pub use client::HttpMusicSource;
pub use config::{ApiKey, MusicSourceConfig};
pub use ids::{FileId, Isrc, JobId, SourceId, Upc};
pub use link::SignedLink;
pub use matching::{
    match_track, MatchBasis, MatchOutcome, MbEvidence, MbRecording, MbRelease, MbReleaseTrack,
    ReviewReason,
};
pub use transport::{HttpRequest, HttpResponse, HttpTransport, Method, TransportError};
pub use wire::{FetchJob, FetchKind, FetchRequest, JobFile, JobState, SearchQuery, SourceTrack};

/// Every failure a [`MusicSource`] call can report. Variants carry no
/// URLs, headers or response bodies so they are always safe to log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MusicSourceError {
    /// The settings are unusable (reason is a static description).
    InvalidConfig(&'static str),
    /// A caller-supplied value was rejected before any request was sent.
    InvalidInput(&'static str),
    /// 401/403 from the source: the key is wrong or revoked.
    Unauthorized,
    /// 404: unknown job or file, or a catalogue entity that is gone.
    NotFound,
    /// 400: the source rejected the request shape; 422: it cannot plan
    /// the job (nothing playable).
    BadRequest,
    /// 429 `jobs_in_flight_limit`: the key's active-job cap is reached.
    ConcurrencyCapReached { retry_after_s: Option<u32> },
    /// Any other 429.
    RateLimited { retry_after_s: Option<u32> },
    /// The transport timed out.
    Timeout,
    /// The transport failed before a response arrived.
    Transport,
    /// 5xx or another unexpected status.
    Server { status: u16 },
    /// A 2xx body did not match the wire contract.
    BadResponse(&'static str),
}

impl MusicSourceError {
    /// Transient failures worth retrying with backoff: timeouts, network
    /// errors and 500/502/503/504. Any other status is permanent. A capped
    /// or rate-limited key is not retried inline: the fulfilment queue
    /// waits for `retry_after_s` instead of holding a request open.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Timeout | Self::Transport => true,
            Self::Server { status } => matches!(status, 500 | 502 | 503 | 504),
            _ => false,
        }
    }
}

impl std::fmt::Display for MusicSourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConfig(why) => write!(f, "invalid music-source config: {why}"),
            Self::InvalidInput(why) => write!(f, "invalid music-source input: {why}"),
            Self::Unauthorized => f.write_str("music source rejected the API key"),
            Self::NotFound => f.write_str("music source: not found"),
            Self::BadRequest => f.write_str("music source: bad request"),
            Self::ConcurrencyCapReached { .. } => {
                f.write_str("music source: concurrency cap reached")
            }
            Self::RateLimited { .. } => f.write_str("music source: rate limited"),
            Self::Timeout => f.write_str("music source: timeout"),
            Self::Transport => f.write_str("music source: transport failure"),
            Self::Server { status } => write!(f, "music source: unexpected status {status}"),
            Self::BadResponse(why) => write!(f, "music source: bad response: {why}"),
        }
    }
}

impl std::error::Error for MusicSourceError {}

/// The operations NNTune needs from a music source. The HTTP client over
/// an [`HttpTransport`] implements this; tests may implement it directly.
#[allow(async_fn_in_trait)] // single-threaded Workers runtime: no Send bound wanted
pub trait MusicSource {
    /// Search the source catalogue. An empty list is a normal "no hit".
    async fn search(&self, query: &SearchQuery) -> Result<Vec<SourceTrack>, MusicSourceError>;
    /// Start a track or album fetch job. The contract has no idempotency
    /// key, so the start is sent once: after a lost reply a job may exist.
    async fn start_fetch(&self, request: &FetchRequest) -> Result<FetchJob, MusicSourceError>;
    /// Authoritative job state. Callers poll it.
    async fn job_status(&self, job: &JobId) -> Result<FetchJob, MusicSourceError>;
    /// A short-lived signed link for one finished file, read from the job's
    /// file listing. `now_unix` is the caller's trusted clock: a link that is
    /// already expired or declares a lifetime over
    /// [`link::MAX_LINK_LIFETIME_S`] is rejected on receipt. Check
    /// [`SignedLink::is_usable`] again before each download.
    async fn signed_link(
        &self,
        job: &JobId,
        file: &FileId,
        now_unix: u64,
    ) -> Result<SignedLink, MusicSourceError>;
}
