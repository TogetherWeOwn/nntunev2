pub use crate::popular_feed_queue::RunError;
use crate::popular_feed_queue::{enqueue_matched, FeedEnqueue};
use crate::request_fulfilment::{FulfilmentDeps, FulfilmentStore, StoreError};
use nntune_popular_feed::matching::{matched, resolve, Mirror, Resolution, Resolved};
use nntune_popular_feed::plan::{plan, rank, Chart, History};
use nntune_popular_feed::settings::Settings;

#[cfg(test)]
#[path = "popular_feed_run_tests.rs"]
mod tests;

pub const CAP_WINDOW_SECS: i64 = 24 * 60 * 60;

pub const RUN_LEASE_SECS: i64 = 30 * 60;

#[allow(
    async_fn_in_trait,
    reason = "single-threaded Workers runtime needs no Send bound"
)]
pub trait RunLock {
    async fn acquire(&self, holder: &str, now: i64, until: i64) -> Result<bool, StoreError>;
    async fn release(&self, holder: &str) -> Result<(), StoreError>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeedRun {
    pub created_before: u32,
    pub budget: u32,
    pub picked: u32,
    pub skipped: u32,
    pub blocked: u32,
    pub review: u32,
    pub enqueue: FeedEnqueue,
}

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

pub fn cron_armed(flag: Option<&str>) -> bool {
    flag == Some("1")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scheduled {
    Off,
    Busy,
    Ran(FeedRun),
}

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
