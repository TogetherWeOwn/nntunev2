//! The fulfilment tick as a cron run, under the popular feed's run lease
//! (161p). Both take the same lease row, so a tick never overlaps a feed run
//! or another tick. Dormant: nothing schedules it yet, and fulfilment is off
//! by default.

use super::{run_tick, FulfilmentDeps, StoreError, TickReport};
use crate::popular_feed_run::RunLock;

/// Longer than a tick can run, so a tick that dies without releasing frees
/// the queue in minutes, not at the popular feed's half-hour lease.
pub(super) const TICK_LEASE_SECS: i64 = 15 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduledTick {
    /// Fulfilment is off; no lease was taken.
    Off,
    /// No trusted clock reading; no lease was taken.
    NoClock,
    /// Another run holds the lease; nothing was read.
    Busy,
    Ran(TickReport),
}

/// One tick under the lease. The tick starts at a trusted clock reading,
/// never the event's scheduled time, and the lease is given back after the
/// tick, whether or not it failed. `holder` must be fresh per attempt, so a
/// late release never frees a successor's lease.
pub async fn run_tick_scheduled<D: FulfilmentDeps, L: RunLock>(
    deps: &D,
    lock: &L,
    holder: &str,
) -> Result<ScheduledTick, StoreError> {
    if !deps.settings().enabled {
        return Ok(ScheduledTick::Off);
    }
    let Some(now) = deps.now_unix().and_then(|t| i64::try_from(t).ok()) else {
        return Ok(ScheduledTick::NoClock);
    };
    if !lock.acquire(holder, now, now + TICK_LEASE_SECS).await? {
        return Ok(ScheduledTick::Busy);
    }
    let report = run_tick(deps, now).await;
    let released = lock.release(holder).await;
    let report = report?;
    released?;
    Ok(ScheduledTick::Ran(report))
}
