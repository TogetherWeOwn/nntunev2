//! Entry points: enqueue and the source callback hint.

use super::{
    auto_popular_request_id, FulfilmentDeps, FulfilmentJob, FulfilmentStore, Origin, State,
    StoreError, Target,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requester {
    SuperAdmin,
    Member,
    /// The popular-tracks feed; enqueues with [`auto_popular_request_id`].
    AutoFeed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Queued,
    AlreadyQueued,
    Disabled,
}

pub async fn enqueue_request<D: FulfilmentDeps>(
    deps: &D,
    request_id: &str,
    target: Target,
    requester: Requester,
    now: i64,
) -> Result<EnqueueOutcome, StoreError> {
    let s = deps.settings();
    if !s.enabled || (requester == Requester::Member && !s.paid_member_requests) {
        return Ok(EnqueueOutcome::Disabled);
    }
    let origin = match requester {
        Requester::AutoFeed => Origin::AutoPopular,
        Requester::SuperAdmin | Requester::Member => Origin::Human,
    };
    if origin == Origin::AutoPopular && request_id != auto_popular_request_id(&target) {
        return Ok(EnqueueOutcome::Disabled);
    }
    let job = FulfilmentJob {
        request_id: request_id.to_owned(),
        target,
        origin,
        priority: origin.priority(),
        state: State::Queued,
        attempts: 0,
        due_at: now,
        created_at: now,
        updated_at: now,
        version: 0,
        last_error: None,
    };
    Ok(if deps.store().insert(&job).await? {
        EnqueueOutcome::Queued
    } else {
        EnqueueOutcome::AlreadyQueued
    })
}

/// An untrusted completion hint: makes the job due now; the tick re-reads it.
pub async fn on_source_callback<D: FulfilmentDeps>(
    deps: &D,
    source_job_id: &str,
    now: i64,
) -> Result<bool, StoreError> {
    if !deps.settings().enabled {
        return Ok(false);
    }
    make_source_job_due(deps.store(), source_job_id, now).await
}

pub(super) async fn make_source_job_due(
    store: &impl FulfilmentStore,
    source_job_id: &str,
    now: i64,
) -> Result<bool, StoreError> {
    let Some(mut job) = store.find_by_source_job(source_job_id).await? else {
        return Ok(false);
    };
    // Only a fetch on its normal poll is woken. A backoff or wait (which sets
    // `last_error`) and a pull keep their schedule, so duplicates cannot
    // repeatedly jump a delayed job ahead of others.
    if !matches!(job.state, State::Fetching { .. }) || job.last_error.is_some() {
        return Ok(false);
    }
    if job.due_at <= now {
        return Ok(true);
    }
    let expected = job.version;
    job.due_at = now;
    store.save(&job, expected).await
}
