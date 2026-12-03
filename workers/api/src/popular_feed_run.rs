//! One popular-feed run (queue row 161p, slice 4): ranks the fetched
//! charts, plans within what the daily cap leaves, resolves each pick
//! against the MusicBrainz mirror and queues the matches.
//!
//! The daily cap holds across runs. A run's budget is what the cap leaves
//! after every auto-popular job the store counts in the last 24 hours, so
//! repeated runs can't pass it. Runs never overlap: [`run_scheduled`]
//! holds the run lease from the cap count through the last insert or
//! error. Dormant: both the feed's master switch and fulfilment are off by
//! default, and the cron entry is behind its own default-off flag.

pub use crate::popular_feed_queue::RunError;
use crate::popular_feed_queue::{enqueue_matched, FeedEnqueue};
use crate::request_fulfilment::{FulfilmentDeps, FulfilmentStore, StoreError};
use nntune_popular_feed::matching::{matched, resolve, Mirror, Resolution, Resolved};
use nntune_popular_feed::plan::{plan, rank, Chart, History};
use nntune_popular_feed::settings::Settings;

#[cfg(test)]
#[path = "popular_feed_run_tests.rs"]
mod tests;

/// The daily cap's window, in the queue's clock (seconds).
pub const CAP_WINDOW_SECS: i64 = 24 * 60 * 60;

/// Outlives any one run: Workers end a scheduled event within 15 minutes,
/// so a lease a crashed run never released lapses before the next hour.
pub const RUN_LEASE_SECS: i64 = 30 * 60;

/// The cron's lease that keeps feed runs from overlapping.
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait RunLock {
    /// Takes the lease for `holder` until `until` if it is free at `now`.
    async fn acquire(&self, holder: &str, now: i64, until: i64) -> Result<bool, StoreError>;
    /// Gives the lease back if `holder` still has it.
    async fn release(&self, holder: &str) -> Result<(), StoreError>;
}

/// What one run did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeedRun {
    /// Auto-popular jobs created in the cap window before this run.
    pub created_before: u32,
    /// `tracks_per_run`, within what the daily cap leaves.
    pub budget: u32,
    pub picked: u32,
    /// Picks the planner dropped (blocked, catalogued, queued, rejected).
    pub skipped: u32,
    /// Matched recordings that credit a blocked artist.
    pub blocked: u32,
    /// Picks waiting for admin review, ID conflicts included.
    pub review: u32,
    pub enqueue: FeedEnqueue,
}

/// Runs the feed once over `charts`. `None` when the feed or fulfilment is
/// off; nothing is read then. A mirror or history error stops the run
/// before anything is queued.
pub async fn run_feed<D: FulfilmentDeps, H: History, M: Mirror>(
    deps: &D,
    settings: &Settings,
    charts: Vec<Chart>,
    history: &H,
    mirror: &M,
    now: i64,
) -> Result<Option<FeedRun>, RunError> {
    if !settings.enabled || !deps.settings().enabled {
        return Ok(None);
    }
    let since = now.saturating_sub(CAP_WINDOW_SECS);
    let created_before = deps.store().auto_popular_since(since).await?;
    let plan = plan(rank(charts, settings), settings, created_before, history).await?;
    let mut run = FeedRun {
        created_before,
        budget: plan.budget,
        picked: plan.picked.len() as u32,
        skipped: plan.skipped.len() as u32,
        ..FeedRun::default()
    };
    let mut resolved = Vec::with_capacity(plan.picked.len());
    for candidate in plan.picked {
        let resolution = resolve(&candidate, settings, mirror).await?;
        match resolution {
            Resolution::Matched { .. } => {}
            Resolution::BlockedArtist => run.blocked += 1,
            Resolution::IdConflict | Resolution::Review(_) => run.review += 1,
        }
        resolved.push(Resolved {
            candidate,
            resolution,
        });
    }
    run.enqueue = enqueue_matched(deps, &matched(&resolved), plan.budget, now).await?;
    Ok(Some(run))
}

/// The cron entry's own switch, `POPULAR_FEED_CRON`: on only at "1".
pub fn cron_armed(flag: Option<&str>) -> bool {
    flag == Some("1")
}

/// What one scheduled attempt did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scheduled {
    /// The feed or fulfilment is off; no lease was taken.
    Off,
    /// Another run holds the lease; nothing was read.
    Busy,
    Ran(FeedRun),
}

/// One cron run under the lease. The run starts at a trusted clock
/// reading, never the event's scheduled time, and the lease is held from
/// the cap count through the last insert or error, then given back.
/// `holder` must be fresh per attempt, so a late release never frees a
/// successor's lease.
pub async fn run_scheduled<D: FulfilmentDeps, H: History, M: Mirror, L: RunLock>(
    deps: &D,
    lock: &L,
    holder: &str,
    settings: &Settings,
    charts: Vec<Chart>,
    history: &H,
    mirror: &M,
) -> Result<Scheduled, RunError> {
    if !settings.enabled || !deps.settings().enabled {
        return Ok(Scheduled::Off);
    }
    let clock = deps.now_unix().and_then(|t| i64::try_from(t).ok());
    let now = clock.ok_or(RunError::NoClock)?;
    if !lock.acquire(holder, now, now + RUN_LEASE_SECS).await? {
        return Ok(Scheduled::Busy);
    }
    let run = run_feed(deps, settings, charts, history, mirror, now).await;
    let released = lock.release(holder).await;
    let run = run?;
    released?;
    Ok(run.map_or(Scheduled::Off, Scheduled::Ran))
}
