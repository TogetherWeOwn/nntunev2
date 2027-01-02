use nntune_music_source::MusicSourceError;

use super::{FulfilmentJob as Job, FulfilmentSettings, State};

pub const POLL_SECS: i64 = 60;
pub const THROTTLE_DEADLINE_SECS: i64 = 7 * 86_400;
/// A job that reached its files while new imports are paused.
pub const IMPORTS_PAUSED: &str = "fulfilment_imports_paused";
/// A release reached while a catalogue change holds the placement gate, or
/// with no gate in service. It waits without spending an attempt.
pub const PLACEMENT_CLOSED: &str = "fulfilment_placement_closed";

pub(super) fn transition(mut job: Job, to: State, due: i64, now: i64) -> Job {
    if to == State::Playable {
        job.releasing = None;
    }
    job.settle = None;
    job.state = to;
    job.attempts = 0;
    job.due_at = due;
    job.updated_at = now;
    job.last_error = None;
    job
}

/// A reason in [`RECHECKED`] is asked again a week later; any other is final.
pub(super) fn fail(job: Job, reason: &str, now: i64) -> Job {
    let due = match RECHECKED.contains(&reason) {
        true => now + RECHECK_SECS,
        false => now,
    };
    let reason = reason.to_owned();
    transition(job, State::Failed { reason }, due, now)
}

/// The job ended without audio, and no open request may be left that waits on it.
const NOBODY_WAITS: &str = "nobody_waits";
pub(super) const NOT_ON_SOURCE: &str = "not_on_source";
pub(super) const ALBUM_TRACKLIST_MISMATCH: &str = "album_tracklist_mismatch";
/// Retry temporary misses and mismatches weekly. Only the cron can retry a member request.
/// Never repeat an uncertain start or a permanent refusal automatically.
pub(crate) const RECHECKED: [&str; 6] = [
    NOBODY_WAITS,
    NOT_ON_SOURCE,
    ALBUM_TRACKLIST_MISMATCH,
    // Its codes name no position of the edition the mirror lists.
    "fulfilment_occurrence_unconfirmed",
    // The source's job is for another item.
    "source_job_mismatch",
    // The requested recording is not among the files.
    "target_file_missing",
];
pub(super) const RECHECK_SECS: i64 = 7 * 86_400;

pub(super) fn not_on_source(job: Job, now: i64) -> Job {
    fail(job, NOT_ON_SOURCE, now)
}

/// A due recheck runs only while someone waits, so a reopened request goes on in the next run.
pub(super) fn nobody_waits(job: Job, now: i64) -> Job {
    let mut held = fail(job, NOBODY_WAITS, now);
    held.due_at = now + POLL_SECS;
    held
}

/// The delivery is not the edition. Its files are judged again only when the
/// source is asked again, a week later.
pub(super) fn mismatch(job: Job, now: i64) -> Job {
    fail(job, ALBUM_TRACKLIST_MISMATCH, now)
}

pub(super) fn wait(mut job: Job, s: Option<u32>, code: &str, now: i64) -> Job {
    job.due_at = now + s.map_or(POLL_SECS, |s| i64::from(s.clamp(1, 3600)));
    job.last_error = Some(code.to_owned());
    job
}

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
    match now - job.created_at >= THROTTLE_DEADLINE_SECS {
        true => fail(job, "source_throttled", now),
        false => wait(job, after, code, now),
    }
}
