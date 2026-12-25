use std::collections::BTreeMap;

use nntune_music_source::{JobFile, MatchOutcome, MbTracklist, SignedLink, SourceTrack};

use serde::{Deserialize, Serialize};

use super::import::Decoded;
use super::placement::{At, Code, Delivered, Reference};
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
    /// The files fill the requested release itself. A release with the same
    /// recordings split across discs differently is another edition.
    pub same_edition: bool,
}

#[allow(
    async_fn_in_trait,
    reason = "single-threaded Workers runtime needs no Send bound"
)]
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
    /// What the release lists at each position, whether or not its
    /// recordings carry codes.
    async fn tracklist(&self, _: &Target) -> Result<Option<MbTracklist>, StoreError> {
        Ok(None)
    }
    async fn album_files_match(
        &self,
        release: &str,
        files: &[JobFile],
    ) -> Result<Option<AlbumMatch>, StoreError>;
    /// Those of `codes` that name something else: an ISRC the mirror lists
    /// only on other recordings, or a barcode that is not its release's own,
    /// or is another release's when that one lists none.
    async fn misnamed(&self, codes: &[Code]) -> Result<Vec<Code>, StoreError>;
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

/// What the check pass learned about one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checked {
    /// Downloaded, fully verified and read; only these bytes may be published.
    Heard(VerifiedFile, Delivered),
    /// Its position already plays under this ticket, so nothing was downloaded
    /// and nothing of this file will be. It counts only as the audio the
    /// ticket holds.
    Serving(String),
}

/// Where a release's tickets stand, read from the catalogue alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Released {
    /// Some ticket is still held or staged: no release of them has committed.
    Held,
    /// Every ticket is released and plays the original approved at its own
    /// position. The recordings they play, one per position.
    Whole(Vec<String>),
    /// Neither: missing, moved, replaced or no longer approved.
    Unproven,
}

/// A new import stored for a file and staged: it keeps its stored audio but
/// holds no position until the release that publishes it commits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Staged {
    pub import: String,
    /// The picture types it recorded as covers, linked once it plays.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<u8>,
}

/// What a release makes playable at one position: the ticket it goes out
/// under and, for a new import, the import staged for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub ticket: String,
    pub at: At,
    pub staged: Option<Staged>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffError {
    pub retryable: bool,
    pub code: &'static str,
}

#[allow(
    async_fn_in_trait,
    reason = "single-threaded Workers runtime needs no Send bound"
)]
pub trait IngestHandoff {
    /// Downloads and fully verifies a file without publishing it. `None`
    /// means it is already published or serving its position.
    async fn check(&self, file: &PulledFile) -> Result<Option<VerifiedFile>, HandoffError>;
    /// [`Self::check`] that also reads what the file says it is. A handoff
    /// that cannot read it says nothing, so no position settled on positions
    /// alone publishes through it.
    async fn check_heard(&self, file: &PulledFile) -> Result<Checked, HandoffError> {
        match self.check(file).await? {
            Some(verified) => Ok(Checked::Heard(verified, Delivered::default())),
            None => self.submit(file).await.map(|(t, _)| Checked::Serving(t)),
        }
    }
    /// The exact audio approved at each position of a release. Nothing is
    /// until the storage database records it, so no file is proven yet.
    async fn approved(&self, _release_mbid: &str) -> Result<Vec<Reference>, HandoffError> {
        Ok(Vec::new())
    }
    /// The exact audio a ticket's track plays, whoever published it. `None`
    /// when nothing says, which proves nothing.
    async fn audio(&self, _ticket: &str) -> Result<Option<Decoded>, HandoffError> {
        Ok(None)
    }
    /// Stores the file under its ticket, with the import it staged if any.
    async fn submit(&self, file: &PulledFile) -> Result<(String, Option<Staged>), HandoffError>;
    async fn poll(&self, ticket: &str) -> Result<IngestStatus, HandoffError>;
    /// The exact audio a staged import keeps. `None` once it is no longer staged.
    async fn staged(&self, _import: &str) -> Result<Option<Decoded>, HandoffError> {
        Ok(None)
    }
    /// Makes every entry playable together, or nothing.
    async fn release(&self, release: &str, entries: &[Entry]) -> Result<(), HandoffError>;
    /// Where these entries stand on `release` now. Nothing is known until
    /// the catalogue says.
    async fn released(&self, _release: &str, _entries: &[Entry]) -> Result<Released, HandoffError> {
        Ok(Released::Unproven)
    }
    /// For each target, a release or a recording on one, the releases where a
    /// released track of the owner's plays it, in id order after the release
    /// given with it, at most `limit` each. Nothing plays until the catalogue
    /// says.
    async fn playing(
        &self,
        _wanted: &[(Target, Option<String>)],
        _limit: usize,
    ) -> Result<Vec<Vec<String>>, HandoffError> {
        Ok(Vec::new())
    }
    /// The recording each released track of the owner's on `release` plays,
    /// by disc and track, read from the catalogue alone, when every one plays
    /// the original approved at its own position. It proves the release whole
    /// only once the mirror lists exactly these positions.
    async fn positions(
        &self,
        _release: &str,
    ) -> Result<Option<BTreeMap<(u32, u32), String>>, HandoffError> {
        Ok(None)
    }
    /// Drops what these tickets staged, which no release will publish now.
    async fn unstage(&self, _tickets: &[String]) -> Result<(), HandoffError> {
        Ok(())
    }
    /// Links the covers of the staged entries once they play, again on replay.
    async fn link_covers(&self, _entries: &[Entry]) {}
}
