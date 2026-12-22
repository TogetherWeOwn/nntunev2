use super::{run_tick, FulfilmentDeps, StoreError, TickReport};
use crate::popular_feed_run::RunLock;

pub(super) const TICK_LEASE_SECS: i64 = 15 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduledTick {
    Off,
    NoClock,
    Busy,
    Ran(TickReport),
}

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
