//! The seams the worker drives: mirror reads and the ingest handoff.

use nntune_music_source::{JobFile, MatchOutcome, MbTracklist, SignedLink, SourceTrack};

use super::{FileProgress, StoreError, Target};

/// What the mirror knows about a requested target, for source searches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetHints {
    pub isrcs: Vec<String>,
    pub barcodes: Vec<String>,
    pub artist: Option<String>,
    pub title: String,
}

/// The release a fetched album matches, and the file positions it covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumMatch {
    pub release_mbid: String,
    /// `(disc, track)` of every file that is a track of `release_mbid`.
    pub positions: Vec<(u32, u32)>,
    /// `release_mbid` is a pressing of the requested release's edition: the
    /// same recordings in the same order, in the same known year.
    pub same_edition: bool,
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
    /// The source track's album as the requested release (or the requested
    /// recording's place on it), confirmed by the album's barcode: a release of
    /// the requested group with that barcode has the recording at the track's
    /// disc and number, with a length within two seconds and no conflicting
    /// ISRC. `None` when anything is missing or disagrees.
    async fn barcode_at(
        &self,
        _: &Target,
        _: &SourceTrack,
    ) -> Result<Option<MatchOutcome>, StoreError> {
        Ok(None)
    }
    /// Whether the track's album barcode belongs to another release of the
    /// requested release's group: the source album is a known other edition,
    /// so a shared ISRC and title must not make it the requested one.
    async fn other_edition(&self, _: &Target, _: &SourceTrack) -> Result<bool, StoreError> {
        Ok(false)
    }
    /// Whether the requested recording itself carries the track's ISRC with a
    /// length within the ISRC tolerance, so a shared ISRC cannot mean another
    /// recording was asked for. Unknown lengths never confirm.
    async fn target_carries(&self, _: &Target, _: &SourceTrack) -> Result<bool, StoreError> {
        Ok(false)
    }
    /// The tracklist of the requested release, or of the release a requested
    /// recording is on, when no track of it carries an ISRC (so only titles,
    /// positions and lengths can confirm a source album). `None` otherwise.
    async fn tracklist_without_isrcs(&self, _: &Target) -> Result<Option<MbTracklist>, StoreError> {
        Ok(None)
    }
    /// The requested release, or another release of its group, whose whole
    /// tracklist the files carry (position and ISRC), preferring the
    /// requested one. Only the requested release may match a fetch with
    /// extra files, and `None` means no release does.
    async fn album_files_match(
        &self,
        release: &str,
        files: &[JobFile],
    ) -> Result<Option<AlbumMatch>, StoreError>;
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
