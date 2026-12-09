//! Job state transitions shared by matching and the worker.

use nntune_music_source::MusicSourceError;

use super::{FulfilmentJob as Job, FulfilmentSettings, State};

/// Seconds between polls of a running source job or ingest ticket.
pub const POLL_SECS: i64 = 60;
/// Source throttling past this age (from creation) fails the job.
pub const THROTTLE_DEADLINE_SECS: i64 = 7 * 86_400;

pub(super) fn transition(mut job: Job, to: State, due: i64, now: i64) -> Job {
    job.state = to;
    job.attempts = 0;
    job.due_at = due;
    job.updated_at = now;
    job.last_error = None;
    job
}

pub(super) fn fail(job: Job, reason: &str, now: i64) -> Job {
    let reason = reason.to_owned();
    transition(job, State::Failed { reason }, now, now)
}

/// The failure reason of a job whose target the source does not carry (yet).
pub(super) const NOT_ON_SOURCE: &str = "not_on_source";
/// How long a job parked as not on the source waits before it is matched again.
pub(super) const NOT_ON_SOURCE_RECHECK_SECS: i64 = 7 * 86_400;

/// Parks a job whose target the source does not carry. It is matched again
/// after a week, when the source may have it.
pub(super) fn not_on_source(job: Job, now: i64) -> Job {
    let reason = NOT_ON_SOURCE.to_owned();
    let due = now + NOT_ON_SOURCE_RECHECK_SECS;
    transition(job, State::Failed { reason }, due, now)
}

/// Waits without spending an attempt (a capped or rate-limited key).
pub(super) fn wait(mut job: Job, s: Option<u32>, code: &str, now: i64) -> Job {
    job.due_at = now + s.map_or(POLL_SECS, |s| i64::from(s.clamp(1, 3600)));
    job.last_error = Some(code.to_owned());
    job
}

/// Schedules a backed-off retry, or fails the job once attempts are spent.
pub(super) fn retry(settings: &FulfilmentSettings, mut job: Job, code: &str, now: i64) -> Job {
    job.attempts += 1;
    if job.attempts >= settings.max_attempts {
        return fail(job, code, now);
    }
    job.due_at = now + (POLL_SECS << job.attempts.min(6)).min(3600);
    job.last_error = Some(code.to_owned());
    job
}

pub(super) fn source_failure(
    s: &FulfilmentSettings,
    job: Job,
    e: MusicSourceError,
    now: i64,
) -> Job {
    use MusicSourceError as E;
    let (code, after) = match e {
        E::ConcurrencyCapReached { retry_after_s } => ("source_capped", retry_after_s),
        E::RateLimited { retry_after_s } => ("source_rate_limited", retry_after_s),
        e if e.is_retryable() => return retry(s, job, "source_unavailable", now),
        E::NotFound => return fail(job, "source_not_found", now),
        _ => return fail(job, "source_rejected", now),
    };
    // Throttling spends no attempts, so its age is what bounds it.
    match now - job.created_at >= THROTTLE_DEADLINE_SECS {
        true => fail(job, "source_throttled", now),
        false => wait(job, after, code, now),
    }
}
