//! The tick: advances due jobs through fetch, pull, ingest and playable.

use nntune_music_source::{
    FetchKind, FetchRequest, FileId, JobFile, JobId, JobState, MusicSource, MusicSourceError,
    SourceId,
};

use super::matching::match_target;
use super::transitions::{fail, retry, source_failure, transition, wait, POLL_SECS};
use super::{
    Chosen, FetchScope, FileProgress, FileStatus, FulfilmentDeps, FulfilmentJob,
    FulfilmentSettings, FulfilmentStore, HandoffError, IngestHandoff, IngestStatus, PulledFile,
    State, StoreError, Target, TargetKind,
};

const MAX_STEPS_PER_JOB: usize = 8;
const TICK_BATCH: usize = 16;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    pub advanced: u32,
    pub lost_races: u32,
}

/// Advances every due job as far as it can go this tick.
pub async fn run_tick<D: FulfilmentDeps>(deps: &D, now: i64) -> Result<TickReport, StoreError> {
    let mut report = TickReport::default();
    if !deps.settings().enabled {
        return Ok(report);
    }
    for mut job in deps.store().due(now, TICK_BATCH).await? {
        for _ in 0..MAX_STEPS_PER_JOB {
            if !job.state.is_workable() || job.due_at > now {
                break;
            }
            let expected = job.version;
            let next = step(deps, job.clone(), now).await?;
            if next == job {
                break;
            }
            if !deps.store().save(&next, expected).await? {
                report.lost_races += 1;
                break;
            }
            report.advanced += 1;
            job = FulfilmentJob {
                version: expected + 1,
                ..next
            };
        }
    }
    Ok(report)
}

fn fetch_request(
    scope: FetchScope,
    chosen: &Chosen,
    request_id: &str,
    callback_url: Option<String>,
) -> Option<FetchRequest> {
    let (kind, raw) = match scope {
        FetchScope::Album => (
            FetchKind::Album,
            chosen.candidate.album_source_id.as_deref()?,
        ),
        FetchScope::Track => (FetchKind::Track, chosen.candidate.source_id.as_str()),
    };
    Some(FetchRequest {
        kind,
        source_id: SourceId::parse(raw).ok()?,
        client_ref: SourceId::parse(request_id).ok()?,
        callback_url,
    })
}

/// Errors proving no job started, unless an earlier start was uncertain.
fn refused_start(e: &MusicSourceError) -> bool {
    matches!(
        e,
        MusicSourceError::ConcurrencyCapReached { .. }
            | MusicSourceError::RateLimited { .. }
            | MusicSourceError::Unauthorized
            | MusicSourceError::NotFound
            | MusicSourceError::BadRequest
            | MusicSourceError::InvalidInput(_)
            | MusicSourceError::InvalidConfig(_)
    )
}

async fn step<D: FulfilmentDeps>(
    deps: &D,
    job: FulfilmentJob,
    now: i64,
) -> Result<FulfilmentJob, StoreError> {
    let settings = deps.settings();
    Ok(match job.state.clone() {
        State::Queued => transition(job, State::Matching, now, now),
        State::Matching => match_target(deps, job, now).await?,
        State::Fetching {
            scope,
            chosen,
            slot_reserved: false,
            source_job_id: None,
        } => {
            if deps.store().source_slots_held().await? >= settings.max_simultaneous {
                return Ok(wait(job, None, "waiting_for_slot", now));
            }
            let state = State::Fetching {
                scope,
                chosen,
                slot_reserved: true,
                source_job_id: None,
            };
            FulfilmentJob {
                state,
                updated_at: now,
                ..job
            }
        }
        State::Fetching {
            scope,
            chosen,
            slot_reserved: true,
            source_job_id: None,
        } => {
            let Some(request) = fetch_request(scope, &chosen, &job.request_id, deps.callback_url())
            else {
                return Ok(fail(job, "invalid_source_id", now));
            };
            match deps.source().start_fetch(&request).await {
                Ok(fetch) => {
                    let state = State::Fetching {
                        scope,
                        chosen,
                        slot_reserved: true,
                        source_job_id: Some(fetch.job_id.to_string()),
                    };
                    transition(job, state, now, now)
                }
                Err(e) if job.attempts == 0 && refused_start(&e) => {
                    let state = State::Fetching {
                        scope,
                        chosen,
                        slot_reserved: false,
                        source_job_id: None,
                    };
                    source_failure(settings, FulfilmentJob { state, ..job }, e, now)
                }
                Err(e) if refused_start(&e) => source_failure(settings, job, e, now),
                Err(_) => retry(settings, job, "source_start_uncertain", now),
            }
        }
        State::Fetching {
            scope,
            chosen,
            source_job_id: Some(id),
            ..
        } => {
            let Ok(job_id) = JobId::parse(&id) else {
                return Ok(fail(job, "invalid_source_id", now));
            };
            match deps.source().job_status(&job_id).await {
                Ok(fetch) => match fetch.state {
                    JobState::Queued | JobState::Running => {
                        let state = State::Fetching {
                            scope,
                            chosen,
                            slot_reserved: true,
                            source_job_id: Some(id),
                        };
                        transition(job, state, now + POLL_SECS, now)
                    }
                    JobState::Failed { .. } => fail(job, "source_job_failed", now),
                    JobState::Completed { files } => {
                        let files = identify_files(&job.target, &chosen, files);
                        if job.target.kind == TargetKind::Recording
                            && !files.iter().any(|f| f.recording_mbid.is_some())
                        {
                            return Ok(fail(job, "target_file_missing", now));
                        }
                        transition(
                            job,
                            State::Pulling {
                                source_job_id: id,
                                chosen,
                                files,
                            },
                            now,
                            now,
                        )
                    }
                },
                Err(e) => source_failure(settings, job, e, now),
            }
        }
        State::Pulling {
            source_job_id,
            chosen,
            mut files,
        } => {
            let Ok(job_id) = JobId::parse(&source_job_id) else {
                return Ok(fail(job, "invalid_source_id", now));
            };
            let now_unix = u64::try_from(now).unwrap_or(0);
            for file in files.iter_mut().filter(|f| f.ticket.is_none()) {
                let Ok(file_id) = FileId::parse(&file.file_id) else {
                    return Ok(fail(job, "invalid_source_id", now));
                };
                let link = match deps.source().signed_link(&job_id, &file_id, now_unix).await {
                    Ok(link) => link,
                    Err(e) => return Ok(source_failure(settings, job, e, now)),
                };
                if !link.is_usable(now_unix) {
                    return Ok(retry(settings, job, "link_unusable", now));
                }
                let pulled = PulledFile {
                    request_id: job.request_id.clone(),
                    link,
                    file: file.clone(),
                    release_mbid: chosen.release_mbid.clone(),
                };
                match deps.ingest().submit(&pulled).await {
                    Ok(ticket) => file.ticket = Some(ticket),
                    Err(e) => return Ok(handoff_failure(settings, job, e, now)),
                }
            }
            transition(job, State::Ingesting { files }, now, now)
        }
        State::Ingesting { mut files } => {
            for file in files.iter_mut().filter(|f| f.status == FileStatus::Pending) {
                let ticket = file.ticket.clone().unwrap_or_default();
                match deps.ingest().poll(&ticket).await {
                    Ok(IngestStatus::Pending) => {}
                    Ok(IngestStatus::Playable) => file.status = FileStatus::Playable,
                    Ok(IngestStatus::Failed { .. }) => file.status = FileStatus::Failed,
                    Err(e) => return Ok(handoff_failure(settings, job, e, now)),
                }
            }
            if files.iter().any(|f| f.status == FileStatus::Pending) {
                transition(job, State::Ingesting { files }, now + POLL_SECS, now)
            } else if target_playable(&job.target, &files) {
                transition(job, State::Playable, now, now)
            } else {
                fail(job, "ingest_failed", now)
            }
        }
        State::NeedsReview { .. } | State::Playable | State::Failed { .. } => job,
    })
}

fn target_playable(target: &Target, files: &[FileProgress]) -> bool {
    files.iter().any(|f| {
        f.status == FileStatus::Playable
            && (target.kind == TargetKind::Release
                || f.recording_mbid.as_deref() == Some(target.mbid.as_str()))
    })
}

/// Claims the track fetch's only file, or the album file at the matched
/// position whose ISRC (when both carry one) agrees; no others.
fn identify_files(target: &Target, chosen: &Chosen, files: Vec<JobFile>) -> Vec<FileProgress> {
    let single = files.len() == 1;
    let c = &chosen.candidate;
    files
        .into_iter()
        .map(|f| {
            let isrc = f.isrc.as_ref().map(|v| v.as_str().to_owned());
            let same_isrc = match (&isrc, &c.isrc) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                _ => true,
            };
            let same_slot = single
                || (f.disc_number.is_some()
                    && f.disc_number == c.disc_number
                    && f.track_number.is_some()
                    && f.track_number == c.track_number);
            let is_target = target.kind == TargetKind::Recording && same_isrc && same_slot;
            FileProgress {
                recording_mbid: if is_target {
                    chosen.recording_mbid.clone()
                } else {
                    None
                },
                file_id: f.file_id.to_string(),
                isrc,
                disc_number: f.disc_number,
                track_number: f.track_number,
                bytes: f.bytes,
                sha256: f.sha256,
                ticket: None,
                status: FileStatus::Pending,
            }
        })
        .collect()
}

fn handoff_failure(
    settings: &FulfilmentSettings,
    job: FulfilmentJob,
    err: HandoffError,
    now: i64,
) -> FulfilmentJob {
    if err.retryable {
        retry(settings, job, err.code, now)
    } else {
        fail(job, err.code, now)
    }
}
