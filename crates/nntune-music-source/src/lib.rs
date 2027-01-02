#![forbid(unsafe_code)]

pub mod callback;
pub mod client;
mod client_ops;
pub mod config;
pub mod ids;
pub mod link;
pub mod live;
pub mod matching;
pub mod record;
pub mod transport;
pub mod wire;

pub use callback::verify_callback;
pub use client::HttpMusicSource;
pub use config::{ApiKey, MusicSourceConfig};
pub use ids::{FileId, Isrc, JobId, SourceId, StartId, Upc};
pub use link::SignedLink;
pub use matching::{
    exact_title, match_track, same_title, track_of_recording, tracklist_confirms, without_edition,
    Heard, HeardTrack, MatchBasis, MatchOutcome, MbEvidence, MbListedTrack, MbRecording, MbRelease,
    MbReleaseTrack, MbTracklist, ReviewReason,
};
pub use transport::{HttpRequest, HttpResponse, HttpTransport, Method, TransportError};
pub use wire::{FetchJob, FetchKind, FetchRequest, JobFile, JobState, SearchQuery, SourceTrack};

/// Every failure a [`MusicSource`] call can report. Variants carry no
/// URLs, headers or response bodies so they are always safe to log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MusicSourceError {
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
    ConcurrencyCapReached {
        retry_after_s: Option<u32>,
    },
    /// Any other 429.
    RateLimited {
        retry_after_s: Option<u32>,
    },
    Timeout,
    /// The transport failed before a response arrived.
    Transport,
    /// 5xx or another unexpected status.
    Server {
        status: u16,
    },
    /// A 2xx body did not match the wire contract.
    BadResponse(&'static str),
    /// The file listing could not be decoded. A fresh listing may succeed.
    UnreadableListing,
    /// A signed link was past its expiry. Asking again returns a fresh one.
    LinkExpired,
    /// Nothing was sent, because no source slot can be taken for this reason.
    NoSlot(&'static str),
}

impl MusicSourceError {
    /// Transient failures worth retrying with backoff: timeouts, network
    /// errors, expired links and 500/502/503/504. A capped or rate-limited
    /// key is not retried inline: the fulfilment queue waits for
    /// `retry_after_s` instead of holding a request open.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Timeout | Self::Transport | Self::UnreadableListing | Self::LinkExpired => true,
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
            Self::UnreadableListing => f.write_str("music source: unreadable file listing"),
            Self::LinkExpired => f.write_str("music source: signed link expired"),
            Self::NoSlot(why) => write!(f, "music source: nothing was sent: {why}"),
        }
    }
}

impl std::error::Error for MusicSourceError {}

#[allow(
    async_fn_in_trait,
    reason = "single-threaded Workers runtime needs no Send bound"
)]
pub trait MusicSource {
    /// Search the source catalogue. An empty list is a normal "no hit".
    async fn search(&self, query: &SearchQuery) -> Result<Vec<SourceTrack>, MusicSourceError>;
    /// Starts a job of a source that runs none outside NNTune.
    async fn start_fetch(&self, request: &FetchRequest) -> Result<FetchJob, MusicSourceError>;
    /// Takes one of `limit` source slots, which only a final close gives back. `None` is a source
    /// that runs no job outside NNTune.
    async fn open_start(&self, _limit: u32) -> Result<Option<StartId>, MusicSourceError> {
        Ok(None)
    }
    /// Sends the one job request of `start`. After a lost reply its job may run.
    async fn start_as(
        &self,
        request: &FetchRequest,
        _start: Option<&StartId>,
    ) -> Result<FetchJob, MusicSourceError> {
        self.start_fetch(request).await
    }
    /// Refuses every later use of `start`. `true` is final: nothing of it runs or ever will.
    async fn close_start(&self, _start: &StartId) -> bool {
        false
    }
    /// Closes the starts that nobody waits for. `held` are those the app's own rows name.
    async fn settle_starts(&self, _held: &[StartId]) {}
    async fn job_status(&self, job: &JobId) -> Result<FetchJob, MusicSourceError>;
    /// Fetch a file's signed link. Read the trusted clock `now_unix` on receipt
    /// to reject expired or overlong grants. Check
    /// [`SignedLink::check`] again before each download.
    async fn signed_link(
        &self,
        job: &JobId,
        file: &FileId,
        now_unix: &dyn Fn() -> u64,
    ) -> Result<SignedLink, MusicSourceError>;
}
