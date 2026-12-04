//! The seams the worker drives: mirror reads and the ingest handoff.

use nntune_music_source::{JobFile, MatchOutcome, SignedLink, SourceTrack};

use super::{FileProgress, StoreError, Target};

/// What the mirror knows about a requested target, for source searches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetHints {
    pub isrcs: Vec<String>,
    pub barcodes: Vec<String>,
    pub artist: Option<String>,
    pub title: String,
}

/// MusicBrainz mirror reads plus the pure matcher over them.
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait Mirror {
    /// `None` when the mirror has no such entity.
    async fn target_hints(&self, target: &Target) -> Result<Option<TargetHints>, StoreError>;
    async fn match_track(&self, track: &SourceTrack) -> Result<MatchOutcome, StoreError>;
    async fn album_at(
        &self,
        _: &Target,
        _: &SourceTrack,
    ) -> Result<Option<MatchOutcome>, StoreError> {
        Ok(None)
    }
    async fn album_files_match(&self, _: &str, files: &[JobFile]) -> Result<bool, StoreError> {
        Ok(!files.is_empty())
    }
}

/// One finished source file handed to the existing ingest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PulledFile {
    pub request_id: String,
    /// The source job that listed the file, for a fresh grant.
    pub source_job_id: String,
    pub link: SignedLink,
    pub file: FileProgress,
    pub release_mbid: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IngestStatus {
    Pending,
    Playable,
    /// A fixed code, never upstream text that could carry the link.
    Failed {
        reason: &'static str,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffError {
    pub retryable: bool,
    pub code: &'static str,
}

/// The existing ingest path, idempotent per (request, file). `submit`
/// fetches only from the configured source download origin over HTTPS,
/// refuses redirects, streams under a byte cap, refuses a file without
/// `bytes`, verifies the size and any `sha256` the source declared (it
/// hashes while streaming) before encrypted publication, and never logs
/// or returns the link URL.
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait IngestHandoff {
    async fn submit(&self, file: &PulledFile) -> Result<String, HandoffError>;
    async fn poll(&self, ticket: &str) -> Result<IngestStatus, HandoffError>;
}
