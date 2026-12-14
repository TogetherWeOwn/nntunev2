use nntune_music_source::{JobFile, MatchOutcome, MbTracklist, SignedLink, SourceTrack};

use super::{FileProgress, StoreError, Target, VerifiedFile};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetHints {
    pub isrcs: Vec<String>,
    pub barcodes: Vec<String>,
    pub artist: Option<String>,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumMatch {
    pub release_mbid: String,
    pub positions: Vec<(u32, u32)>,
    pub same_edition: bool,
}

#[allow(async_fn_in_trait)]
pub trait Mirror {
    async fn target_hints(&self, target: &Target) -> Result<Option<TargetHints>, StoreError>;
    async fn match_track(&self, track: &SourceTrack) -> Result<MatchOutcome, StoreError>;
    async fn album_at(
        &self,
        _: &Target,
        _: &SourceTrack,
    ) -> Result<Option<MatchOutcome>, StoreError> {
        Ok(None)
    }
    async fn barcode_at(
        &self,
        _: &Target,
        _: &SourceTrack,
    ) -> Result<Option<MatchOutcome>, StoreError> {
        Ok(None)
    }
    async fn other_edition(&self, _: &Target, _: &SourceTrack) -> Result<bool, StoreError> {
        Ok(false)
    }
    async fn target_carries(&self, _: &Target, _: &SourceTrack) -> Result<bool, StoreError> {
        Ok(false)
    }
    async fn tracklist_without_isrcs(&self, _: &Target) -> Result<Option<MbTracklist>, StoreError> {
        Ok(None)
    }
    async fn album_files_match(
        &self,
        release: &str,
        files: &[JobFile],
    ) -> Result<Option<AlbumMatch>, StoreError>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PulledFile {
    pub request_id: String,
    pub source_job_id: String,
    pub link: SignedLink,
    pub file: FileProgress,
    pub release_mbid: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IngestStatus {
    Pending,
    Playable,
    Failed { reason: &'static str },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffError {
    pub retryable: bool,
    pub code: &'static str,
}

#[allow(async_fn_in_trait)]
pub trait IngestHandoff {
    /// Downloads and fully verifies a file without publishing it. `None`
    /// means it is already published or serving its position.
    async fn check(&self, file: &PulledFile) -> Result<Option<VerifiedFile>, HandoffError>;
    async fn submit(&self, file: &PulledFile) -> Result<String, HandoffError>;
    async fn poll(&self, ticket: &str) -> Result<IngestStatus, HandoffError>;
    /// Makes every held track of these tickets playable together (N16).
    async fn release(&self, tickets: &[String]) -> Result<(), HandoffError>;
}
