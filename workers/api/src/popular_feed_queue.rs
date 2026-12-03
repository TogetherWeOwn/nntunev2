//! Popular-tracks auto-feed → request queue (queue row 161p, slice 3).
//!
//! Takes the recordings the feed matched (`nntune_popular_feed::matching::
//! matched`, in pick order) and queues each as an `auto-popular` fulfilment
//! job under its deterministic id, so the job always runs below human
//! requests. A recording that already has a job of any origin or state is
//! left alone. The lookup and insert are separate calls, so a human
//! request racing the feed can still leave a low-priority auto job beside
//! it; ruling that out (and a later human request on an auto-queued
//! recording) needs an atomic per-target rule in the 161q-B store, not
//! here. Dormant: nothing calls this yet, and the queue refuses
//! every enqueue while fulfilment is disabled.

use crate::request_fulfilment::{
    auto_popular_request_id, enqueue_request, EnqueueOutcome, FulfilmentDeps, FulfilmentStore,
    Requester, StoreError, Target, TargetKind,
};

#[cfg(test)]
#[path = "popular_feed_queue_tests.rs"]
mod tests;

/// What one run did with its matched recordings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeedEnqueue {
    /// New auto-popular jobs, in order.
    pub queued: Vec<String>,
    /// Recordings that already had a job.
    pub existing: u32,
    /// Not a lowercase recording MBID; never sent to the store.
    pub invalid: u32,
    /// The queue refused: fulfilment is off. Nothing after it was tried.
    pub disabled: bool,
}

/// Lowercase hyphenated UUID, the only MBID form the queue accepts.
fn is_mbid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

/// Queues up to `budget` matched recordings. A store error stops the run;
/// jobs already queued stay (each insert is idempotent on its id).
pub async fn enqueue_matched<D: FulfilmentDeps>(
    deps: &D,
    recording_mbids: &[&str],
    budget: u32,
    now: i64,
) -> Result<FeedEnqueue, StoreError> {
    let mut out = FeedEnqueue::default();
    for &mbid in recording_mbids {
        if out.queued.len() as u32 >= budget {
            break;
        }
        if !is_mbid(mbid) {
            out.invalid += 1;
            continue;
        }
        let target = Target {
            kind: TargetKind::Recording,
            mbid: mbid.to_owned(),
        };
        if !deps.settings().enabled {
            out.disabled = true;
            break;
        }
        if deps.store().has_job_for_target(&target).await? {
            out.existing += 1;
            continue;
        }
        let id = auto_popular_request_id(&target);
        match enqueue_request(deps, &id, target, Requester::AutoFeed, now).await? {
            EnqueueOutcome::Queued => out.queued.push(id),
            EnqueueOutcome::AlreadyQueued => out.existing += 1,
            EnqueueOutcome::Disabled => {
                out.disabled = true;
                break;
            }
        }
    }
    Ok(out)
}
