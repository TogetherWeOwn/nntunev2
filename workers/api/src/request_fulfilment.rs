#[cfg(test)]
mod contract_tests;
#[cfg(test)]
mod dedupe_tests;
mod deps;
#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
pub(crate) mod fair_share;
#[cfg(test)]
mod fair_share_tests;
#[cfg(test)]
pub(crate) mod fixtures;
mod handoff;
#[cfg(test)]
mod handoff_tests;
pub mod import;
#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
mod import_failure;
#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) mod import_store;
#[cfg(test)]
mod import_tests;
mod live;
#[cfg(test)]
mod live_stub_tests;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod live_tick_tests;
#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
pub(crate) mod manual_album;
#[cfg(test)]
mod manual_album_tests;
mod matching;
#[cfg(test)]
mod matching_connection_tests;
#[cfg(test)]
mod matching_tests;
#[cfg(any(test, feature = "request-fulfilment-test-support"))]
pub mod memory;
#[cfg(test)]
mod memory_tests;
mod mirror;
pub(crate) use mirror::{artist_pattern, title_key_sql};
#[cfg(all(test, feature = "postgres-tests"))]
mod mirror_compact_postgres_tests;
#[cfg(all(test, feature = "postgres-tests"))]
mod mirror_postgres_tests;
#[cfg(test)]
mod mirror_tests;
#[cfg(test)]
mod model_tests;
#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
pub(crate) mod music_fixture;
pub mod placement;
#[cfg(any(
    all(target_arch = "wasm32", feature = "encrypted-upload-caller"),
    all(test, feature = "postgres-tests")
))]
pub(crate) mod placement_gate;
#[cfg(test)]
mod placement_tests;
#[cfg(all(test, feature = "postgres-tests"))]
mod position_postgres_tests;
mod postgres;
#[cfg(all(test, feature = "postgres-tests"))]
mod postgres_tests;
#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) mod publication;
#[cfg(any(
    all(target_arch = "wasm32", feature = "encrypted-upload-caller"),
    all(test, feature = "postgres-tests")
))]
mod published;
mod pull;
#[cfg(test)]
mod pull_tests;
mod queue;
#[cfg(test)]
mod queue_tests;
#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
pub(crate) mod ready_check;
#[cfg(test)]
mod ready_check_tests;
#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) mod reference;
mod regrant;
#[cfg(all(test, feature = "postgres-tests"))]
mod release_postgres_tests;
#[cfg(test)]
mod release_tests;
mod review;
#[cfg(test)]
mod review_tests;
#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) mod runtime;
#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) mod runtime_ingest;
mod scheduled;
mod seams;
#[cfg(any(
    all(target_arch = "wasm32", feature = "encrypted-upload-caller"),
    all(test, feature = "postgres-tests")
))]
pub(crate) mod service_admission;
mod settle;
#[cfg(test)]
mod settle_tests;
pub mod source_record;
#[cfg(all(test, feature = "postgres-tests"))]
mod source_record_postgres_tests;
pub(crate) mod stored_import;
#[cfg(test)]
mod stored_import_tests;
#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
pub(crate) mod test_tone_source;
mod transitions;
mod worker;
mod worker_download;
#[cfg(test)]
mod worker_edge_tests;
#[cfg(test)]
mod worker_tests;

pub use seams::{
    AlbumMatch, Checked, Entry, HandoffError, IngestHandoff, IngestStatus, Mirror, PulledFile,
    Released, Staged, TargetHints,
};

pub use deps::FulfilmentDeps;
#[cfg(any(test, feature = "request-fulfilment-test-support"))]
pub use deps::MemoryDeps;

pub use deps::MatchDeps;
pub use handoff::{ticket_for, Download, IngestSink, Regrant, SinkFile, SourceHandoff};
pub use live::{match_live, start_live, Admission, LiveMatch, LiveStart, LIVE_PRIORITY};
pub use matching::match_target;
pub use mirror::PgMirror;
pub use postgres::PgFulfilmentStore;
pub(crate) use postgres::{
    follow_up_jobs, owner_progress, published, retry_owner_request, OwnerProgress,
};
pub use pull::{
    download_request, held_to, verify_stream, VerifiedFile, DIGEST_RESERVED, MAX_FILE_BYTES,
};
pub use queue::{enqueue_request, on_source_callback, EnqueueOutcome, Requester};
pub use regrant::{regrant_error, SourceRegrant};
pub use review::{review, ReviewDecision, ReviewOutcome};
pub use scheduled::{run_tick_scheduled, ScheduledTick};
pub use transitions::POLL_SECS;
pub(crate) use transitions::{IMPORTS_PAUSED, RECHECKED};
pub use worker::{run_tick, TickReport};
pub use worker_download::{status_error, WorkerDownload, LIVE_DOWNLOAD};

#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
const OWNERLESS_CATALOGUE_SQL: &str = "SELECT 1 FROM public.storage_library_namespaces
    WHERE (environment_id, id) = ($1::text::uuid, $2::text::uuid) AND owner_id IS NULL";

use nntune_music_source::{SourceTrack, StartId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FulfilmentSettings {
    pub enabled: bool,
    /// Whether the cron starts new imports. Off, jobs that reach their files
    /// wait there and every other step runs, so imports already started can
    /// finish before the writer's import grants are withdrawn.
    pub start_imports: bool,
    pub max_simultaneous: u32,
    pub paid_member_requests: bool,
    pub max_attempts: u32,
}

impl Default for FulfilmentSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            start_imports: false,
            max_simultaneous: 1,
            paid_member_requests: false,
            max_attempts: 5,
        }
    }
}

impl FulfilmentSettings {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(1..=8).contains(&self.max_simultaneous) {
            return Err("max_simultaneous");
        }
        if !(1..=20).contains(&self.max_attempts) {
            return Err("max_attempts");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Recording,
    Release,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub kind: TargetKind,
    pub mbid: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub source_id: String,
    pub album_source_id: Option<String>,
    pub isrc: Option<String>,
    pub upc: Option<String>,
    pub artist: String,
    pub title: String,
    pub album: Option<String>,
    pub disc_number: Option<u32>,
    pub track_number: Option<u32>,
    pub duration_ms: Option<u32>,
}

impl From<&SourceTrack> for Candidate {
    fn from(t: &SourceTrack) -> Self {
        Self {
            source_id: t.source_id.to_string(),
            album_source_id: t.album_source_id.as_ref().map(ToString::to_string),
            isrc: t.isrc.as_ref().map(|v| v.as_str().to_owned()),
            upc: t.upc.as_ref().map(|v| v.as_str().to_owned()),
            artist: t.artist.clone(),
            title: t.title.clone(),
            album: t.album.clone(),
            disc_number: t.disc_number,
            track_number: t.track_number,
            duration_ms: t.duration_ms,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    pub candidate: Candidate,
    pub release_mbid: Option<String>,
    pub recording_mbid: Option<String>,
    /// The mirror's barcode decided this match. Barcodes move, vanish, get
    /// shared and lose the mirror's word without a new release, so the match
    /// is asked again before each step toward members (`matching::still_matched`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_barcode: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FetchScope {
    Track,
    Album,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Pending,
    Playable,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileProgress {
    pub file_id: String,
    pub isrc: Option<String>,
    pub disc_number: Option<u32>,
    pub track_number: Option<u32>,
    pub bytes: Option<u64>,
    pub sha256: Option<String>,
    pub recording_mbid: Option<String>,
    pub ticket: Option<String>,
    pub status: FileStatus,
    /// Downloaded and verified; nothing is published until every file is.
    #[serde(default)]
    pub checked: bool,
    /// Its exact audio is what is approved at its position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<placement::Proof>,
    /// The new import stored for it, held out of its position until the release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<Staged>,
}

impl FileProgress {
    /// What its release publishes for it, once it is stored.
    pub fn entry(&self) -> Option<Entry> {
        Some(Entry {
            ticket: self.ticket.clone()?,
            at: self.disc_number.zip(self.track_number).unwrap_or_default(),
            staged: self.staged.clone(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    Queued,
    Matching,
    NeedsReview {
        reasons: Vec<String>,
        candidates: Vec<Candidate>,
    },
    Fetching {
        scope: FetchScope,
        chosen: Chosen,
        #[serde(default)]
        slot_reserved: bool,
        source_job_id: Option<String>,
    },
    Pulling {
        source_job_id: String,
        chosen: Chosen,
        files: Vec<FileProgress>,
    },
    Ingesting {
        files: Vec<FileProgress>,
        #[serde(default)]
        source_job_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chosen: Option<Chosen>,
    },
    Playable,
    Failed {
        reason: String,
    },
}

impl State {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Matching => "matching",
            Self::NeedsReview { .. } => "needs_review",
            Self::Fetching { .. } => "fetching",
            Self::Pulling { .. } => "pulling",
            Self::Ingesting { .. } => "ingesting",
            Self::Playable => "playable",
            Self::Failed { .. } => "failed",
        }
    }

    pub fn is_workable(&self) -> bool {
        match self {
            Self::Failed { reason } => transitions::RECHECKED.contains(&reason.as_str()),
            Self::NeedsReview { .. } | Self::Playable => false,
            _ => true,
        }
    }

    pub fn holds_source_slot(&self) -> bool {
        matches!(
            self,
            Self::Fetching {
                slot_reserved: true,
                ..
            } | Self::Fetching {
                source_job_id: Some(_),
                ..
            }
        )
    }

    pub fn source_job_id(&self) -> Option<&str> {
        match self {
            Self::Fetching {
                source_job_id: Some(id),
                ..
            }
            | Self::Pulling {
                source_job_id: id, ..
            }
            | Self::Ingesting {
                source_job_id: Some(id),
                ..
            } => Some(id),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FulfilmentJob {
    pub request_id: String,
    pub target: Target,
    #[serde(default)]
    pub origin: Origin,
    #[serde(default = "human_priority")]
    pub priority: i16,
    pub state: State,
    pub attempts: u32,
    pub due_at: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub version: u64,
    pub last_error: Option<String>,
    /// The release this job's requests wait on, recorded before its tickets
    /// can become visible. Cleared once the job is playable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub releasing: Option<Releasing>,
    /// Where the automatic check of this held job stands. Cleared on every
    /// transition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settle: Option<Settle>,
    #[serde(default)]
    pub requeues: u32,
    /// The start this job sent last. The record of starts says whether its slot is free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_start: Option<StartId>,
}

/// How far the automatic check has walked a held job's releases, so that no
/// number of jobs or releases ahead of it holds it back for good. Writing it
/// leaves the job's version alone, and a job without one reads as checked
/// when it was created.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settle {
    /// When the job last finished a pass over the releases that play its
    /// target. Held jobs are checked in this order.
    pub at: i64,
    /// The last release of this pass, in id order, that did not play whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// A release about to become visible, recorded while some of its tickets are
/// still held. Only a release that verified the mirror flips them, so once
/// every ticket plays its approved original that release has committed, and
/// a settlement lost with its publisher can finish from this record alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Releasing {
    pub release: String,
    pub tickets: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Origin {
    #[default]
    Human,
    AutoPopular,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::AutoPopular => "auto-popular",
        }
    }

    pub fn priority(self) -> i16 {
        match self {
            Self::Human => 100,
            Self::AutoPopular => 10,
        }
    }
}

fn human_priority() -> i16 {
    Origin::Human.priority()
}

impl TargetKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Release => "release",
        }
    }
}

pub fn auto_popular_request_id(target: &Target) -> String {
    let kind = target.kind.as_str();
    format!("auto-popular.{kind}.{}", target.mbid.to_ascii_lowercase())
}

const FOLLOW_UP: &str = "follow-up.";

const TRANSIENT: [&str; 2] = ["source_unavailable", "source_throttled"];

#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
fn follow_up(kind: TargetKind, mbid: &str, now: i64) -> FulfilmentJob {
    let mbid = mbid.to_ascii_lowercase();
    FulfilmentJob {
        request_id: format!("{FOLLOW_UP}{}.{mbid}", kind.as_str()),
        target: Target { kind, mbid },
        origin: Origin::AutoPopular,
        priority: Origin::AutoPopular.priority(),
        state: State::Queued,
        attempts: 0,
        due_at: now,
        created_at: now,
        updated_at: now,
        version: 0,
        last_error: None,
        releasing: None,
        settle: None,
        requeues: 0,
        source_start: None,
    }
}

fn is_edition_repair(job: &FulfilmentJob) -> bool {
    job.target.kind == TargetKind::Release && is_follow_up(job)
}

fn is_follow_up(job: &FulfilmentJob) -> bool {
    job.origin == Origin::AutoPopular && job.request_id.starts_with(FOLLOW_UP)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreError;

#[allow(
    async_fn_in_trait,
    reason = "Worker adapters can return futures that are local to the isolate"
)]
pub trait FulfilmentStore {
    async fn insert(&self, job: &FulfilmentJob) -> Result<bool, StoreError>;
    async fn get(&self, request_id: &str) -> Result<Option<FulfilmentJob>, StoreError>;
    async fn job_for_request(&self, request_id: &str) -> Result<Option<FulfilmentJob>, StoreError>;
    async fn due(&self, now: i64, limit: usize) -> Result<Vec<FulfilmentJob>, StoreError>;
    /// Whether an open request still waits on this job, or it never had a request of its own.
    async fn still_wanted(&self, request_id: &str) -> Result<bool, StoreError>;
    async fn has_job_for_target(&self, target: &Target) -> Result<bool, StoreError>;
    /// Jobs for any of these targets that are not playable yet.
    async fn unfinished_for(&self, targets: &[Target]) -> Result<Vec<FulfilmentJob>, StoreError>;
    async fn auto_popular_since(&self, since: i64) -> Result<u32, StoreError>;
    async fn source_slots_held(&self) -> Result<u32, StoreError>;
    /// The start of every job that sent one, in any state.
    async fn source_starts(&self) -> Result<Vec<StartId>, StoreError>;
    async fn jobs_pulling(&self) -> Result<u32, StoreError>;
    async fn jobs_waiting_above(&self, priority: i16) -> Result<u32, StoreError>;
    async fn find_by_source_job(
        &self,
        source_job_id: &str,
    ) -> Result<Option<FulfilmentJob>, StoreError>;
    async fn save(&self, job: &FulfilmentJob, expected_version: u64) -> Result<bool, StoreError>;
    /// Jobs held in review or failed that an open request, unresolved and
    /// supported, still waits on, in the tick's scope, least recently checked
    /// first ([`Settle::at`]).
    async fn held(&self, limit: usize) -> Result<Vec<FulfilmentJob>, StoreError>;
    /// Records each job's [`Settle`] where the job is still at the version it
    /// was read, changing nothing else.
    async fn walked(&self, jobs: &[FulfilmentJob]) -> Result<(), StoreError>;
}
