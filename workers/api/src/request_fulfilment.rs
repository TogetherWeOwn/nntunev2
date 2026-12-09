//! Missing-track request fulfilment (queue row 161q): a durable job per
//! request walks queued → matching → (needs_review) → fetching → pulling →
//! ingesting → playable | failed. Unsure matches wait for super-admin
//! review. Dormant: [`FulfilmentSettings::default`] is disabled, and members
//! enqueue only with `paid_member_requests` on.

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
mod live;
#[cfg(test)]
mod live_stub_tests;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod live_tick_tests;
mod matching;
#[cfg(test)]
mod matching_tests;
#[cfg(any(test, feature = "request-fulfilment-test-support"))]
pub mod memory;
#[cfg(test)]
mod memory_tests;
mod mirror;
#[cfg(all(test, feature = "postgres-tests"))]
mod mirror_postgres_tests;
#[cfg(test)]
mod mirror_tests;
#[cfg(test)]
mod model_tests;
#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
pub(crate) mod music_fixture;
mod postgres;
#[cfg(all(test, feature = "postgres-tests"))]
mod postgres_tests;
#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) mod publication;
mod pull;
#[cfg(test)]
mod pull_tests;
mod queue;
#[cfg(test)]
mod queue_tests;
#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
pub(crate) mod ready_check;
mod regrant;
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
mod service_admission;
mod transitions;
mod worker;
mod worker_download;
#[cfg(test)]
mod worker_edge_tests;
#[cfg(test)]
mod worker_tests;

pub use seams::{
    AlbumMatch, HandoffError, IngestHandoff, IngestStatus, Mirror, PulledFile, TargetHints,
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
pub(crate) use postgres::{owner_progress, retry_owner_request, OwnerProgress};
pub use pull::{
    download_request, held_to, verify_stream, VerifiedFile, DIGEST_RESERVED, MAX_FILE_BYTES,
};
pub use queue::{enqueue_request, on_source_callback, EnqueueOutcome, Requester};
pub use regrant::{regrant_error, SourceRegrant};
pub use review::{review, ReviewDecision, ReviewOutcome};
pub use scheduled::{run_tick_scheduled, ScheduledTick};
pub use transitions::POLL_SECS;
pub use worker::{run_tick, TickReport};
pub use worker_download::{status_error, WorkerDownload, LIVE_DOWNLOAD};

#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
const OWNERLESS_CATALOGUE_SQL: &str = "SELECT 1 FROM public.storage_library_namespaces
    WHERE (environment_id, id) = ($1::text::uuid, $2::text::uuid) AND owner_id IS NULL";

use nntune_music_source::SourceTrack;
use serde::{Deserialize, Serialize};

/// Super-admin settings. Stored by the settings store; defaults are inert.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FulfilmentSettings {
    pub enabled: bool,
    /// Source fetch jobs in flight at once, 1..=8.
    pub max_simultaneous: u32,
    /// Fetch the whole album when a single recording is requested.
    pub fetch_full_album: bool,
    /// Members' requests may enqueue (admitted by the cron, most requesters first).
    pub paid_member_requests: bool,
    pub max_attempts: u32,
}

impl Default for FulfilmentSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            max_simultaneous: 1,
            fetch_full_album: false,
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

/// The stored copy of a source search result.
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

/// The candidate chosen for a request and the MusicBrainz identity it was
/// confirmed against.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    pub candidate: Candidate,
    pub release_mbid: Option<String>,
    pub recording_mbid: Option<String>,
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
    /// Set only on the file confirmed as the requested recording.
    pub recording_mbid: Option<String>,
    pub ticket: Option<String>,
    pub status: FileStatus,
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
    /// `slot_reserved` is set before the fetch starts and stays set until
    /// the source definitely refused it, so an uncertain start (timeout,
    /// lost response) keeps counting against the cap. `source_job_id` is
    /// `None` until the source returns the job id.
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
    /// Keeps the source job id so a live play can still be relayed until
    /// the track is admitted.
    Ingesting {
        files: Vec<FileProgress>,
        #[serde(default)]
        source_job_id: Option<String>,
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

    /// Jobs the worker advances: not terminal and not waiting for review. A
    /// job parked as not on the source is advanced once its recheck is due.
    pub fn is_workable(&self) -> bool {
        match self {
            Self::Failed { reason } => reason == transitions::NOT_ON_SOURCE,
            Self::NeedsReview { .. } | Self::Playable => false,
            _ => true,
        }
    }

    /// Whether this job occupies one of the simultaneous source slots: only
    /// while the source may still be working, not while its files are pulled.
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
    /// Higher runs first among due jobs.
    #[serde(default = "human_priority")]
    pub priority: i16,
    pub state: State,
    pub attempts: u32,
    pub due_at: i64,
    pub created_at: i64,
    /// When the job entered its state; waits and retries keep it.
    pub updated_at: i64,
    /// Compare-and-set token; the store bumps it on every save.
    pub version: u64,
    pub last_error: Option<String>,
}

/// Who asked for a job. Auto-popular jobs, and [`follow_up`]s, which share the
/// origin, have no `track_requests` row.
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

/// The deterministic job id for an auto-popular target. Dots, not
/// colons: the id is the source `client_ref` and must parse as a
/// `SourceId`.
pub fn auto_popular_request_id(target: &Target) -> String {
    let kind = match target.kind {
        TargetKind::Recording => "recording",
        TargetKind::Release => "release",
    };
    format!("auto-popular.{kind}.{}", target.mbid.to_ascii_lowercase())
}

const FOLLOW_UP: &str = "follow-up.";

/// The job that fetches one recording a ready request is still missing. It
/// has the auto origin (no `track_requests` row, so no charge) and priority.
#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
fn follow_up(recording_mbid: &str, now: i64) -> FulfilmentJob {
    let mbid = recording_mbid.to_ascii_lowercase();
    FulfilmentJob {
        request_id: format!("{FOLLOW_UP}recording.{mbid}"),
        target: Target {
            kind: TargetKind::Recording,
            mbid,
        },
        origin: Origin::AutoPopular,
        priority: Origin::AutoPopular.priority(),
        state: State::Queued,
        attempts: 0,
        due_at: now,
        created_at: now,
        updated_at: now,
        version: 0,
        last_error: None,
    }
}

/// A member who asks for the recording joins the job and makes it theirs, so it
/// stops being a follow-up.
fn is_follow_up(job: &FulfilmentJob) -> bool {
    job.origin == Origin::AutoPopular && job.request_id.starts_with(FOLLOW_UP)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreError;

/// Durable job storage. `save` is a compare-and-set on `version`, and a
/// save that moves a job into [`State::Playable`] must, in the same
/// transaction, mark every joined human request's `track_requests` row
/// that is still open (never one an admin declined) fulfilled and queue
/// one notice per supporter of each row it marked.
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait FulfilmentStore {
    /// Inserts a queued job, atomically per target: a target is its kind
    /// plus its MBID compared without case, and admission serializes per
    /// target even when no job row exists yet. `false` when the request id
    /// is known, or for an auto-popular job whose target has any job. A
    /// human request whose target has an unfinished job (not `Playable` or
    /// `Failed`) joins it instead, raising it to human origin and priority,
    /// so one fetch serves every request on a target. A join keeps the
    /// job's version, so an in-flight save (which may hold handoff tickets)
    /// still lands; `save` never lowers origin or priority, and refuses a
    /// save from `Matching` whose origin predates a join, so the fetch
    /// scope is chosen for the joined origin; a join likewise returns a
    /// fetch not yet holding a slot to `Matching`. A join and a
    /// `save` of that job serialize: either the join lands first and a
    /// playable save fulfils it too, or the join sees the finished job and
    /// inserts a fresh human job.
    async fn insert(&self, job: &FulfilmentJob) -> Result<bool, StoreError>;
    async fn get(&self, request_id: &str) -> Result<Option<FulfilmentJob>, StoreError>;
    /// The job serving this request, which may be another request's job it joined.
    async fn job_for_request(&self, request_id: &str) -> Result<Option<FulfilmentJob>, StoreError>;
    /// Workable jobs with `due_at <= now`: slot holders, pulls and ingests first
    /// (so jobs waiting for a slot cannot starve them), then by `priority`
    /// descending, then `due_at`, then `created_at`.
    async fn due(&self, now: i64, limit: usize) -> Result<Vec<FulfilmentJob>, StoreError>;
    /// Any job on this target, in any state and of any origin.
    async fn has_job_for_target(&self, target: &Target) -> Result<bool, StoreError>;
    /// Jobs the popular feed created (request id under the
    /// `auto-popular.` prefix) with `created_at > since`, in any state,
    /// including ones a human request has since joined. Feed runs never
    /// overlap: the cron holds one run lock from this count through the
    /// run's last insert or error, so committed inserts count next run.
    async fn auto_popular_since(&self, since: i64) -> Result<u32, StoreError>;
    /// Jobs whose state [holds a source slot](State::holds_source_slot).
    /// Ticks never overlap (the cron holds one tick lock), which makes the
    /// count and the reserving save in the same tick atomic.
    async fn source_slots_held(&self) -> Result<u32, StoreError>;
    /// Jobs whose finished source files are still being pulled, less those
    /// only waiting out another upload's digest lease.
    async fn jobs_pulling(&self) -> Result<u32, StoreError>;
    /// Jobs above `priority` that the tick runs and that still need a source slot.
    async fn jobs_waiting_above(&self, priority: i16) -> Result<u32, StoreError>;
    async fn find_by_source_job(
        &self,
        source_job_id: &str,
    ) -> Result<Option<FulfilmentJob>, StoreError>;
    /// `false` when `expected_version` is stale; nothing is written then.
    async fn save(&self, job: &FulfilmentJob, expected_version: u64) -> Result<bool, StoreError>;
}
