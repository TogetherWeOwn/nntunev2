//! [`Regrant`] over the v2 file listing: a fresh `signed_link` for the job's
//! file, judged again on a fresh clock by the download (`download_request`).
//! Errors carry fixed codes only, never the link or upstream text.

use nntune_music_source::{FileId, JobId, MusicSource, MusicSourceConfig};
use nntune_music_source::{MusicSourceError as E, SignedLink};

use super::pull::{refuse, retry};
use super::{HandoffError, PulledFile, Regrant};

/// Regrants through `source`, the same keyed source the tick polls.
pub struct SourceRegrant<S> {
    source: S,
    /// The client judges a grant's lifetime on the pre-request clock: this covers
    /// its longest listing call (every attempt timing out, plus capped backoff).
    slack_secs: u64,
}

impl<S> SourceRegrant<S> {
    pub fn new(source: S, config: &MusicSourceConfig) -> Self {
        let per_try_ms = u64::from(config.timeout_ms()) + 4_000;
        let slack_secs = (u64::from(config.max_attempts()) * per_try_ms).div_ceil(1000);
        Self { source, slack_secs }
    }
}

/// Fixed codes by source error. A revoked key, a refused shape or a file the
/// listing no longer names never recovers; the rest are worth another tick.
pub fn regrant_error(error: &E) -> HandoffError {
    match error {
        E::Unauthorized => refuse("source_unauthorized"),
        E::NotFound => refuse("source_file_gone"),
        E::BadRequest | E::InvalidInput(_) | E::InvalidConfig(_) => refuse("regrant_refused"),
        // How the client reports a link it rejects (off origin, lifetime, type).
        E::BadResponse(_) => retry("link_unusable"),
        // Throttling, timeouts, transport failures and 5xx.
        _ => retry("source_unavailable"),
    }
}

impl<S: MusicSource> Regrant for SourceRegrant<S> {
    async fn regrant(&self, file: &PulledFile, now_unix: u64) -> Result<SignedLink, HandoffError> {
        let job = JobId::parse(&file.source_job_id).map_err(|_| refuse("invalid_source_id"))?;
        let id = FileId::parse(&file.file.file_id).map_err(|_| refuse("invalid_source_id"))?;
        let received = now_unix.saturating_add(self.slack_secs);
        let link = self.source.signed_link(&job, &id, received).await;
        link.map_err(|e| regrant_error(&e))
    }
}
