use super::matching::fetch_state;
use super::transitions::{NOT_ON_SOURCE, NOT_ON_SOURCE_RECHECK_SECS};
use super::{Chosen, FulfilmentDeps, FulfilmentStore, State, StoreError, TargetKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewDecision {
    Approve { source_id: String },
    Requeue,
    Reject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewOutcome {
    Applied,
    Conflict,
    NotFound,
}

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
            // A match the source cannot deliver as a confirmed album waits for
            // one, from a later source check or the owner's upload (N7, N17).
            fetch_state(chosen).unwrap_or(State::Failed {
                reason: NOT_ON_SOURCE.to_owned(),
            })
        }
        ReviewDecision::Requeue => State::Queued,
        ReviewDecision::Reject => State::Failed {
            reason: "rejected_in_review".into(),
        },
    };
    job.attempts = 0;
    job.due_at = match &job.state {
        State::Failed { reason } if reason == NOT_ON_SOURCE => now + NOT_ON_SOURCE_RECHECK_SECS,
        _ => now,
    };
    job.updated_at = now;
    job.last_error = None;
    Ok(if deps.store().save(&job, expected_version).await? {
        ReviewOutcome::Applied
    } else {
        ReviewOutcome::Conflict
    })
}
