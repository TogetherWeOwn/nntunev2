//! The tick: advances due jobs through fetch, pull, ingest and playable.

use nntune_music_source::{
    FetchJob, FetchKind, FetchRequest, FileId, JobFile, JobId, JobState, MusicSource,
    MusicSourceError, SourceId,
};

use super::matching::match_target;
use super::transitions::{fail, retry, source_failure, transition, wait, POLL_SECS};
use super::{
    Chosen, FetchScope, FileProgress, FileStatus, FulfilmentDeps, FulfilmentJob as Job,
    FulfilmentSettings, FulfilmentStore, HandoffError, IngestHandoff, IngestStatus, Mirror,
    PulledFile, State, StoreError, Target, TargetKind,
};
use nntune_music_source::MusicSourceError as E;

const MAX_STEPS_PER_JOB: usize = 16;
/// Saved just before a start is sent; a later tick finding it fails the job
/// rather than resend a start whose outcome is unknown.
const START_SENT: &str = "source_start_sent";
const TICK_BATCH: usize = 16;
/// One file per step, so each is saved before the next starts, and at most
/// this many files per tick: a tick that outlives its database connection
/// (about ten minutes) loses its work and its lease release.
const PULL_BATCH: usize = 1;
const PULLS_PER_TICK: usize = 4;
/// How long a pull may take from its `updated_at`; past it the job fails
/// (retryable) so its source slot is freed.
const PULL_DEADLINE_SECS: i64 = 3600;
const MAX_JOB_FILES: usize = 100;
/// How long a fetch or ingest may run, from its `updated_at` (state entry).
const DEADLINE_SECS: i64 = 2 * 86_400;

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
    let mut pulls = 0;
    for mut job in deps.store().due(now, TICK_BATCH).await? {
        let mut claimed = false;
        for _ in 0..MAX_STEPS_PER_JOB {
            if !job.state.is_workable() || job.due_at > now {
                break;
            }
            if matches!(job.state, State::Pulling { .. }) {
                if pulls == PULLS_PER_TICK {
                    break;
                }
                pulls += 1;
            }
            let expected = job.version;
            let next = step(deps, job.clone(), claimed, now).await?;
            if next == job {
                break;
            }
            if !deps.store().save(&next, expected).await? {
                report.lost_races += 1;
                break;
            }
            report.advanced += 1;
            claimed = next.last_error.as_deref() == Some(START_SENT);
            job = next;
            job.version = expected + 1;
        }
    }
    Ok(report)
}

fn fetch_request(s: FetchScope, c: &Chosen, id: &str, cb: Option<String>) -> Option<FetchRequest> {
    let (kind, raw) = match s {
        FetchScope::Album => (FetchKind::Album, c.candidate.album_source_id.as_deref()?),
        FetchScope::Track => (FetchKind::Track, c.candidate.source_id.as_str()),
    };
    Some(FetchRequest {
        kind,
        source_id: SourceId::parse(raw).ok()?,
        client_ref: SourceId::parse(id).ok()?,
        callback_url: cb,
        live: false,
    })
}

/// Whether a status read still names the item this job asked for.
fn same_item(s: FetchScope, c: &Chosen, id: &str, fetch: &FetchJob) -> bool {
    let want = fetch_request(s, c, id, None);
    want.is_some_and(|w| w.kind == fetch.kind && w.source_id == fetch.source_id)
}

/// Schedules the next poll without restarting the phase's clock.
fn later(mut job: Job, due: i64) -> Job {
    job.due_at = due;
    job.last_error = None;
    job
}

/// A fetch holding its slot frees it only on a rejection. A lost reply may
/// hide a started source job, so other errors back off (capped) without end.
fn held_failure(s: &FulfilmentSettings, job: Job, e: MusicSourceError, now: i64) -> Job {
    let rejected = matches!(e, E::Unauthorized | E::BadRequest | E::NotFound);
    if rejected || matches!(e, E::InvalidInput(_) | E::InvalidConfig(_)) {
        return source_failure(s, job, e, now);
    }
    let mut endless = s.clone();
    endless.max_attempts = u32::MAX;
    retry(&endless, job, "source_unconfirmed", now)
}

/// A fetch holding its slot; `id` once the source job has started.
fn held(scope: FetchScope, chosen: Chosen, id: Option<String>) -> State {
    let (slot_reserved, source_job_id) = (true, id);
    State::Fetching {
        scope,
        chosen,
        slot_reserved,
        source_job_id,
    }
}

type Step = Result<Job, StoreError>;

async fn step<D: FulfilmentDeps>(deps: &D, mut job: Job, claimed: bool, now: i64) -> Step {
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
            transition(job, held(scope, chosen, None), now, now)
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
            if job.last_error.as_deref() == Some(START_SENT) && !claimed {
                return Ok(fail(job, "source_start_unconfirmed", now));
            }
            if !claimed {
                job.last_error = Some(START_SENT.to_owned());
                return Ok(job);
            }
            match deps.source().start_fetch(&request).await {
                Ok(fetch) => {
                    let state = held(scope, chosen, Some(fetch.job_id.to_string()));
                    transition(job, state, now, now)
                }
                // No idempotency key: a start with an unknown outcome is never resent.
                Err(E::Timeout | E::Transport | E::Server { .. } | E::BadResponse(_)) => {
                    fail(job, "source_start_unconfirmed", now)
                }
                Err(e) => held_failure(settings, job, e, now),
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
                Ok(f) if !same_item(scope, &chosen, &job.request_id, &f) => {
                    fail(job, "source_job_mismatch", now)
                }
                Ok(fetch) => match fetch.state {
                    // No cancel exists, so an overdue job keeps its slot and is watched.
                    JobState::Queued | JobState::Running
                        if now - job.updated_at >= DEADLINE_SECS =>
                    {
                        wait(job, Some(3600), "fetch_overdue", now)
                    }
                    JobState::Queued | JobState::Running => later(job, now + POLL_SECS),
                    JobState::Failed { .. } => fail(job, "source_job_failed", now),
                    JobState::Completed { files } if files.len() > MAX_JOB_FILES => {
                        fail(job, "too_many_files", now)
                    }
                    JobState::Completed { files } => {
                        let album = match (scope, chosen.release_mbid.as_deref()) {
                            (FetchScope::Album, Some(release)) => {
                                deps.mirror().album_files_match(release, &files).await?
                            }
                            _ => None,
                        };
                        let mut chosen = chosen;
                        let mut files = identify_files(&job.target, scope, &chosen, files);
                        match album {
                            Some(album) => {
                                // The source's edition may be a sibling of the requested one.
                                chosen.release_mbid = Some(album.release_mbid);
                                files.retain(|f| {
                                    let at = f.disc_number.zip(f.track_number);
                                    at.is_some_and(|at| album.positions.contains(&at))
                                });
                            }
                            None if scope == FetchScope::Track => {}
                            None if job.target.kind == TargetKind::Release => {
                                return Ok(fail(job, "album_tracklist_mismatch", now));
                            }
                            None => files.retain(|file| file.recording_mbid.is_some()),
                        }
                        if job.target.kind == TargetKind::Recording
                            && !files.iter().any(|f| f.recording_mbid.is_some())
                        {
                            return Ok(fail(job, "target_file_missing", now));
                        }
                        let source_job_id = id;
                        let state = State::Pulling {
                            source_job_id,
                            chosen,
                            files,
                        };
                        transition(job, state, now, now)
                    }
                },
                Err(e) => held_failure(settings, job, e, now),
            }
        }
        State::Pulling {
            source_job_id,
            chosen,
            mut files,
        } => {
            if now - job.updated_at >= PULL_DEADLINE_SECS {
                return Ok(fail(job, "pull_overdue", now));
            }
            let Ok(job_id) = JobId::parse(&source_job_id) else {
                return Ok(fail(job, "invalid_source_id", now));
            };
            // An error keeps the tickets already issued, so no file is resent.
            let (id, c) = (source_job_id.clone(), chosen.clone());
            let keep = |files| Job {
                state: State::Pulling {
                    source_job_id: id,
                    chosen: c,
                    files,
                },
                ..job.clone()
            };
            let todo: Vec<_> = (0..files.len())
                .filter(|&i| files[i].ticket.is_none())
                .collect();
            for i in todo.into_iter().take(PULL_BATCH) {
                let Ok(file_id) = FileId::parse(&files[i].file_id) else {
                    return Ok(fail(keep(files), "invalid_source_id", now));
                };
                let clock = || deps.now_unix().unwrap_or(u64::try_from(now).unwrap_or(0));
                let sent = deps.source().signed_link(&job_id, &file_id, &clock);
                let link = match sent.await {
                    Ok(link) if link.is_usable(clock()) => link,
                    // The client reports a link it rejects as a bad response.
                    Ok(_) | Err(MusicSourceError::BadResponse(_)) => {
                        return Ok(retry(settings, keep(files), "link_unusable", now))
                    }
                    Err(e) => return Ok(source_failure(settings, keep(files), e, now)),
                };
                let pulled = PulledFile {
                    request_id: job.request_id.clone(),
                    source_job_id: source_job_id.clone(),
                    link,
                    file: files[i].clone(),
                    release_mbid: chosen.release_mbid.clone(),
                };
                match deps.ingest().submit(&pulled).await {
                    Ok(ticket) => files[i].ticket = Some(ticket),
                    Err(e) => return Ok(handoff_failure(settings, keep(files), e, now)),
                }
            }
            if files.iter().any(|f| f.ticket.is_none()) {
                return Ok(keep(files));
            }
            let ingesting = State::Ingesting {
                files,
                source_job_id: Some(source_job_id),
            };
            transition(job, ingesting, now, now)
        }
        State::Ingesting {
            mut files,
            source_job_id,
        } => {
            let mut error = None;
            for file in files.iter_mut().filter(|f| f.status == FileStatus::Pending) {
                let ticket = file.ticket.clone().unwrap_or_default();
                match deps.ingest().poll(&ticket).await {
                    Ok(IngestStatus::Pending) => {}
                    Ok(IngestStatus::Playable) => file.status = FileStatus::Playable,
                    Ok(IngestStatus::Failed { .. }) => file.status = FileStatus::Failed,
                    Err(e) if !e.retryable => file.status = FileStatus::Failed,
                    Err(e) => error = Some(e),
                }
            }
            // A release needs every file. A recording only needs its confirmed file.
            let done = target_playable(&job.target, &files);
            let pending = files.iter().any(|f| f.status == FileStatus::Pending);
            let mut job = job;
            job.state = State::Ingesting {
                files,
                source_job_id,
            };
            match error {
                _ if done => transition(job, State::Playable, now, now),
                _ if now - job.updated_at >= DEADLINE_SECS => fail(job, "ingest_overdue", now),
                Some(e) => retry(settings, job, e.code, now),
                None if !pending => fail(job, "ingest_failed", now),
                None => later(job, now + POLL_SECS),
            }
        }
        State::NeedsReview { .. } | State::Playable | State::Failed { .. } => job,
    })
}

fn target_playable(target: &Target, files: &[FileProgress]) -> bool {
    if target.kind == TargetKind::Release {
        return !files.is_empty() && files.iter().all(|f| f.status == FileStatus::Playable);
    }
    files.iter().any(|f| {
        f.status == FileStatus::Playable
            && f.recording_mbid
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case(&target.mbid))
    })
}

/// Claims the track fetch's only file, or the one album file at the matched
/// position whose ISRC (when both carry one) agrees; no others.
fn identify_files(t: &Target, s: FetchScope, ch: &Chosen, fs: Vec<JobFile>) -> Vec<FileProgress> {
    let single = s == FetchScope::Track && fs.len() == 1;
    let c = &ch.candidate;
    let mut out: Vec<FileProgress> = fs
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
            let is_target = t.kind == TargetKind::Recording && same_isrc && same_slot;
            let recording_mbid = ch.recording_mbid.clone().filter(|_| is_target);
            FileProgress {
                recording_mbid,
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
        .collect();
    if out.iter().filter(|f| f.recording_mbid.is_some()).count() > 1 {
        out.iter_mut().for_each(|f| f.recording_mbid = None);
    }
    out
}

fn handoff_failure(s: &FulfilmentSettings, job: Job, err: HandoffError, now: i64) -> Job {
    if err.retryable {
        retry(s, job, err.code, now)
    } else {
        fail(job, err.code, now)
    }
}
