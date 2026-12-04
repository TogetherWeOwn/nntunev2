//! [`Regrant`] over the source's v2 file listing: a fresh `signed_link` for
//! the job's file. The client checks the grant on receipt; the download then
//! judges it against a fresh trusted clock read (`download_request`). Errors
//! carry fixed codes only, never the link or upstream text.

use nntune_music_source::{FileId, JobId, MusicSource, MusicSourceError as E, SignedLink};

use super::pull::{refuse, retry};
use super::{HandoffError, PulledFile, Regrant};

/// Slack for the client's lifetime check, which runs on the pre-request
/// clock, as the tick allows pass one's link. A grant with under 30 s left
/// on arrival is refused as unusable for a download either way.
const RECEIPT_SLACK_SECS: u64 = 30;

/// Regrants through `source`, the same keyed source the tick polls.
pub struct SourceRegrant<S> {
    pub source: S,
}

/// Fixed codes by source error. A revoked key, a refused shape or a file the
/// listing no longer names never recovers; the rest are worth another tick.
pub fn regrant_error(error: &E) -> HandoffError {
    match error {
        E::Unauthorized => refuse("source_unauthorized"),
        E::NotFound => refuse("source_file_gone"),
        E::BadRequest | E::InvalidInput(_) | E::InvalidConfig(_) => refuse("regrant_refused"),
        // The client reports a link it rejects (off origin, expired, too
        // long-lived, not audio) as a bad response.
        E::BadResponse(_) => retry("link_unusable"),
        E::ConcurrencyCapReached { .. }
        | E::RateLimited { .. }
        | E::Timeout
        | E::Transport
        | E::Server { .. } => retry("source_unavailable"),
    }
}

impl<S: MusicSource> Regrant for SourceRegrant<S> {
    async fn regrant(&self, file: &PulledFile, now_unix: u64) -> Result<SignedLink, HandoffError> {
        let job = JobId::parse(&file.source_job_id).map_err(|_| refuse("invalid_source_id"))?;
        let id = FileId::parse(&file.file.file_id).map_err(|_| refuse("invalid_source_id"))?;
        let received = now_unix.saturating_add(RECEIPT_SLACK_SECS);
        let link = self.source.signed_link(&job, &id, received).await;
        link.map_err(|e| regrant_error(&e))
    }
}
