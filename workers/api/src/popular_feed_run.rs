//! One popular-feed run (queue row 161p, slice 4): ranks the fetched
//! charts, plans within what the daily cap leaves, resolves each pick
//! against the MusicBrainz mirror and queues the matches.
//!
//! The daily cap holds across runs. A run's budget is what the cap leaves
//! after every auto-popular job the store counts in the last 24 hours, so
//! repeated runs can't pass it. Runs never overlap (the cron holds one run
//! lock). Dormant: nothing calls this yet, and both the feed's master
//! switch and fulfilment are off by default.

use crate::popular_feed_queue::{enqueue_matched, EnqueueError, FeedEnqueue};
use crate::request_fulfilment::{FulfilmentDeps, FulfilmentStore, StoreError};
use nntune_popular_feed::matching::{matched, resolve, Mirror, Resolution, Resolved};
use nntune_popular_feed::plan::{plan, rank, Chart, History};
use nntune_popular_feed::settings::Settings;
use nntune_popular_feed::FeedError;

#[cfg(test)]
#[path = "popular_feed_run_tests.rs"]
mod tests;

/// The daily cap's window, in the queue's clock (seconds).
pub const CAP_WINDOW_SECS: i64 = 24 * 60 * 60;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunError {
    Feed(FeedError),
    Store(StoreError),
    /// No trusted clock reading at admission.
    NoClock,
}

impl From<FeedError> for RunError {
    fn from(e: FeedError) -> Self {
        Self::Feed(e)
    }
}

impl From<EnqueueError> for RunError {
    fn from(e: EnqueueError) -> Self {
        match e {
            EnqueueError::Store(e) => Self::Store(e),
            EnqueueError::NoClock => Self::NoClock,
        }
    }
}

impl From<StoreError> for RunError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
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
