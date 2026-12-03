//! Super-admin review of a job whose match was unsure.

use super::matching::fetch_state;
use super::{Chosen, FulfilmentDeps, FulfilmentStore, State, StoreError, TargetKind};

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
    // Decide only on the version the admin saw; the save re-checks it.
    let State::NeedsReview { candidates, .. } = &job.state else {
        return Ok(ReviewOutcome::Conflict);
    };
    if job.version != expected_version {
        return Ok(ReviewOutcome::Conflict);
    }
    job.state = match decision {
        ReviewDecision::Approve { source_id } => {
            // A source id listed twice is ambiguous, so it is refused.
            let mut listed = candidates.iter().filter(|c| c.source_id == source_id);
            let (Some(candidate), None) = (listed.next(), listed.next()) else {
                return Ok(ReviewOutcome::Conflict);
            };
            let (release_mbid, recording_mbid) = match job.target.kind {
                TargetKind::Recording => (None, Some(job.target.mbid.clone())),
                TargetKind::Release => (Some(job.target.mbid.clone()), None),
            };
            let candidate = candidate.clone();
            let chosen = Chosen {
                candidate,
                release_mbid,
                recording_mbid,
            };
            let Some(state) = fetch_state(deps.settings(), &job, chosen) else {
                return Ok(ReviewOutcome::Conflict);
            };
            state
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
