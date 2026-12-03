//! Entry points: enqueue, the source callback hint and super-admin review.

use super::{
    auto_popular_request_id, Chosen, FetchScope, FulfilmentDeps, FulfilmentJob, FulfilmentSettings,
    FulfilmentStore, Origin, State, StoreError, Target, TargetKind,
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
    let Some(mut job) = deps.store().find_by_source_job(source_job_id).await? else {
        return Ok(false);
    };
    if job.due_at <= now {
        return Ok(true);
    }
    let expected = job.version;
    job.due_at = now;
    deps.store().save(&job, expected).await
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewDecision {
    /// Accept one listed candidate as the requested target.
    Approve {
        source_id: String,
    },
    /// Search and match again from scratch.
    Requeue,
    Reject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewOutcome {
    Applied,
    Conflict,
    NotFound,
}

/// A super admin's decision on a job waiting in review.
pub async fn review<D: FulfilmentDeps>(
    deps: &D,
    request_id: &str,
    decision: ReviewDecision,
    expected_version: u64,
    now: i64,
) -> Result<ReviewOutcome, StoreError> {
    let Some(mut job) = deps.store().get(request_id).await? else {
        return Ok(ReviewOutcome::NotFound);
    };
    let State::NeedsReview { candidates, .. } = &job.state else {
        return Ok(ReviewOutcome::Conflict);
    };
    if job.version != expected_version {
        return Ok(ReviewOutcome::Conflict);
    }
    job.state = match decision {
        ReviewDecision::Approve { source_id } => {
            let Some(candidate) = candidates.iter().find(|c| c.source_id == source_id) else {
                return Ok(ReviewOutcome::Conflict);
            };
            let (release_mbid, recording_mbid) = match job.target.kind {
                TargetKind::Recording => (None, Some(job.target.mbid.clone())),
                TargetKind::Release => (Some(job.target.mbid.clone()), None),
            };
            fetch_state(
                deps.settings(),
                &job,
                Chosen {
                    candidate: candidate.clone(),
                    release_mbid,
                    recording_mbid,
                },
            )
        }
        ReviewDecision::Requeue => State::Queued,
        ReviewDecision::Reject => State::Failed {
            reason: "rejected_in_review".into(),
        },
    };
    job.attempts = 0;
    job.due_at = now;
    job.updated_at = now;
    job.last_error = None;
    Ok(if deps.store().save(&job, expected_version).await? {
        ReviewOutcome::Applied
    } else {
        ReviewOutcome::Conflict
    })
}

/// A release target fetches its album. The full-album option widens only
/// human recording requests; auto-popular scope follows the target kind.
pub(super) fn fetch_state(
    settings: &FulfilmentSettings,
    job: &FulfilmentJob,
    chosen: Chosen,
) -> State {
    let widen = settings.fetch_full_album && job.origin == Origin::Human;
    let album = chosen.candidate.album_source_id.is_some()
        && (job.target.kind == TargetKind::Release || widen);
    let scope = if album {
        FetchScope::Album
    } else {
        FetchScope::Track
    };
    State::Fetching {
        scope,
        chosen,
        slot_reserved: false,
        source_job_id: None,
    }
}
