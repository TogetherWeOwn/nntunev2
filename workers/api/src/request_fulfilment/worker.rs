use futures_util::future::{join_all, select, Either};
use nntune_music_source::{
    FetchJob, FetchKind, FetchRequest, FileId, JobFile, JobId, JobState, MusicSource,
    MusicSourceError, SourceId,
};

use super::matching::match_target;
use super::transitions::{
    fail, not_on_source, retry, source_failure, transition, wait, NOT_ON_SOURCE, POLL_SECS,
};
use super::{
    is_follow_up, Chosen, FetchScope, FileProgress, FileStatus, FulfilmentDeps,
    FulfilmentJob as Job, FulfilmentSettings, FulfilmentStore, HandoffError, IngestHandoff,
    IngestStatus, Mirror, Origin, PulledFile, State, StoreError, Target, TargetKind, VerifiedFile,
    DIGEST_RESERVED,
};
use nntune_music_source::MusicSourceError as E;

const MAX_STEPS_PER_JOB: usize = 16;
const START_SENT: &str = "source_start_sent";
const TICK_BATCH: usize = 16;
pub(super) const PULL_LANES: usize = 2;
const PULL_WINDOW_SECS: i64 = 4 * 60;
pub(super) const PULL_BUDGET_SECS: i64 = 8 * 60;
const MAX_PULLING: u32 = 2;
const RESERVED_RECHECK_SECS: u32 = 600;
const PULL_DEADLINE_SECS: i64 = 2 * 3600 + RESERVED_RECHECK_SECS as i64;
const MAX_JOB_FILES: usize = 100;
const DEADLINE_SECS: i64 = 2 * 86_400;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    pub advanced: u32,
    pub lost_races: u32,
}

pub async fn run_tick<D: FulfilmentDeps>(deps: &D, now: i64) -> Result<TickReport, StoreError> {
    let mut report = TickReport::default();
    if !deps.settings().enabled {
        return Ok(report);
    }
    let (mut at, pull_by) = (now, now + PULL_BUDGET_SECS);
    while run_round(deps, at, pull_by, &mut report).await? {
        match clock(deps) {
            Some(clock) if clock - now < PULL_WINDOW_SECS => at = clock.max(now),
            _ => break,
        }
    }
    Ok(report)
}

fn clock<D: FulfilmentDeps>(deps: &D) -> Option<i64> {
    deps.now_unix().and_then(|t| i64::try_from(t).ok())
}

async fn run_round<D: FulfilmentDeps>(
    deps: &D,
    now: i64,
    pull_by: i64,
    report: &mut TickReport,
) -> Result<bool, StoreError> {
    let mut pulled = false;
    for mut job in deps.store().due(now, TICK_BATCH).await? {
        let mut claimed = false;
        for _ in 0..MAX_STEPS_PER_JOB {
            if !job.state.is_workable() || job.due_at > now {
                break;
            }
            if matches!(job.state, State::Pulling { .. }) {
                if pulled {
                    break;
                }
                pulled = true;
            }
            let expected = job.version;
            let next = step(deps, job.clone(), claimed, now, pull_by).await?;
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
    Ok(pulled)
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

fn same_item(s: FetchScope, c: &Chosen, id: &str, fetch: &FetchJob) -> bool {
    let want = fetch_request(s, c, id, None);
    want.is_some_and(|w| w.kind == fetch.kind && w.source_id == fetch.source_id)
}

fn later(mut job: Job, due: i64) -> Job {
    job.due_at = due;
    job.last_error = None;
    job
}

fn held_failure(s: &FulfilmentSettings, job: Job, e: MusicSourceError, now: i64) -> Job {
    let rejected = matches!(e, E::Unauthorized | E::BadRequest | E::NotFound);
    if rejected || matches!(e, E::InvalidInput(_) | E::InvalidConfig(_)) {
        return source_failure(s, job, e, now);
    }
    let mut endless = s.clone();
    endless.max_attempts = u32::MAX;
    retry(&endless, job, "source_unconfirmed", now)
}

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

async fn step<D: FulfilmentDeps>(
    deps: &D,
    mut job: Job,
    claimed: bool,
    now: i64,
    pull_by: i64,
) -> Step {
    let settings = deps.settings();
    Ok(match job.state.clone() {
        State::Queued => transition(job, State::Matching, now, now),
        State::Matching => {
            let next = match_target(deps, job, now).await?;
            match &next.state {
                State::NeedsReview { reasons, .. } if is_follow_up(&next) => {
                    let reasons = reasons.join(",");
                    fail(next, &reasons, now)
                }
                _ => next,
            }
        }
        State::Fetching {
            scope,
            chosen,
            slot_reserved: false,
            source_job_id: None,
        } => {
            if deps.store().source_slots_held().await? >= settings.max_simultaneous
                || deps.store().jobs_pulling().await? >= MAX_PULLING
                || (job.origin == Origin::AutoPopular
                    && deps.store().jobs_waiting_above(job.priority).await? > 0)
            {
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
                        let mut chosen = chosen;
                        let album = match (scope, chosen.release_mbid.as_deref()) {
                            (FetchScope::Album, Some(release)) => {
                                deps.mirror().album_files_match(release, &files).await?
                            }
                            _ => None,
                        };
                        let mut files = identify_files(&job.target, &chosen, files);
                        // Every expected disc and track must arrive as its own recording
                        // before any new track of the release is published (N8, N16).
                        match album {
                            Some(album)
                                if job.target.kind == TargetKind::Release
                                    && !album.same_edition =>
                            {
                                return Ok(fail(job, "album_tracklist_mismatch", now));
                            }
                            Some(album) => {
                                chosen.release_mbid = Some(album.release_mbid);
                                files.retain(|f| {
                                    let at = f.disc_number.zip(f.track_number);
                                    at.is_some_and(|at| album.positions.contains(&at))
                                });
                            }
                            None => return Ok(not_on_source(job, now)),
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
            let (id, c) = (source_job_id.clone(), chosen.clone());
            let keep = |files| Job {
                state: State::Pulling {
                    source_job_id: id,
                    chosen: c,
                    files,
                },
                last_error: None,
                ..job.clone()
            };
            let unpublished = |i: &usize| files[*i].ticket.is_none();
            let unchecked: Vec<_> = (0..files.len())
                .filter(unpublished)
                .filter(|&i| !files[i].checked)
                .collect();
            let checking = !unchecked.is_empty();
            let todo: Vec<_> = match checking {
                true => unchecked,
                false => (0..files.len()).filter(unpublished).collect(),
            };
            let todo = &todo[..todo.len().min(PULL_LANES)];
            let release = chosen.release_mbid.as_deref();
            let started = clock(deps).map_or(now, |t| t.max(now));
            let limit = u64::try_from(pull_by - started).unwrap_or(0);
            let pulls = todo.iter().map(|&i| {
                let file = files[i].clone();
                let _bytes = file.bytes;
                let pull = pull_file(deps, &job.request_id, &job_id, file, release, checking, now);
                async move {
                    let over = std::pin::pin!(deps.delay(limit));
                    match select(std::pin::pin!(pull), over).await {
                        Either::Left((pulled, _)) => pulled,
                        Either::Right(_) => {
                            #[cfg(target_arch = "wasm32")]
                            ::worker::console_warn!(
                                "request fulfilment pull_timed_out: bytes {:?}, limit {}s",
                                _bytes,
                                limit
                            );
                            Err(PullError::TimedOut)
                        }
                    }
                }
            });
            let mut failed = None;
            for (i, pull) in todo.iter().copied().zip(join_all(pulls).await) {
                match pull {
                    Ok(Pulled::Checked(verified)) => {
                        files[i].checked = true;
                        if let Some(verified) = verified {
                            files[i].sha256 = Some(verified.sha256);
                        }
                    }
                    Ok(Pulled::Published(ticket)) => files[i].ticket = Some(ticket),
                    Err(e) => {
                        failed = match failed {
                            Some(PullError::Handoff(r)) if r.code == DIGEST_RESERVED => Some(e),
                            failed => failed.or(Some(e)),
                        }
                    }
                }
            }
            if let Some(e) = failed {
                let job = keep(files);
                return Ok(match e {
                    PullError::FileId => fail(job, "invalid_source_id", now),
                    PullError::Link => retry(settings, job, "link_unusable", now),
                    PullError::TimedOut => retry(settings, job, "pull_timed_out", now),
                    PullError::Source(e) => source_failure(settings, job, e, now),
                    PullError::Handoff(e) if e.code == DIGEST_RESERVED => {
                        wait(job, Some(RESERVED_RECHECK_SECS), e.code, now)
                    }
                    PullError::Handoff(e) => handoff_failure(settings, job, e, now),
                });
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
            let done = target_playable(&job.target, &files);
            let pending = files.iter().any(|f| f.status == FileStatus::Pending);
            let tickets: Vec<String> = files.iter().filter_map(|f| f.ticket.clone()).collect();
            let mut job = job;
            job.state = State::Ingesting {
                files,
                source_job_id,
            };
            match error {
                // Every new track of the release becomes playable in one step (N16).
                _ if done => match deps.ingest().release(&tickets).await {
                    Ok(()) => transition(job, State::Playable, now, now),
                    Err(e) => handoff_failure(settings, job, e, now),
                },
                _ if now - job.updated_at >= DEADLINE_SECS => fail(job, "ingest_overdue", now),
                Some(e) => retry(settings, job, e.code, now),
                None if !pending => fail(job, "ingest_failed", now),
                None => later(job, now + POLL_SECS),
            }
        }
        State::Failed { reason } if reason == NOT_ON_SOURCE => {
            let mut job = job;
            job.created_at = now;
            transition(job, State::Queued, now, now)
        }
        State::NeedsReview { .. } | State::Playable | State::Failed { .. } => job,
    })
}

enum PullError {
    FileId,
    Link,
    TimedOut,
    Source(MusicSourceError),
    Handoff(HandoffError),
}

enum Pulled {
    Checked(Option<VerifiedFile>),
    Published(String),
}

async fn pull_file<D: FulfilmentDeps>(
    deps: &D,
    request_id: &str,
    job_id: &JobId,
    file: FileProgress,
    release_mbid: Option<&str>,
    checking: bool,
    now: i64,
) -> Result<Pulled, PullError> {
    let file_id = FileId::parse(&file.file_id).map_err(|_| PullError::FileId)?;
    let clock = || deps.now_unix().unwrap_or(u64::try_from(now).unwrap_or(0));
    let sent = deps.source().signed_link(job_id, &file_id, &clock);
    let link = match sent.await {
        Ok(link) if link.is_usable(clock()) => link,
        Ok(_) | Err(MusicSourceError::BadResponse(_)) => return Err(PullError::Link),
        Err(e) => return Err(PullError::Source(e)),
    };
    let pulled = PulledFile {
        request_id: request_id.to_owned(),
        source_job_id: job_id.to_string(),
        link,
        file,
        release_mbid: release_mbid.map(str::to_owned),
    };
    let ingest = deps.ingest();
    match checking {
        true => ingest.check(&pulled).await.map(Pulled::Checked),
        false => ingest.submit(&pulled).await.map(Pulled::Published),
    }
    .map_err(PullError::Handoff)
}

fn target_playable(target: &Target, files: &[FileProgress]) -> bool {
    let every = !files.is_empty() && files.iter().all(|f| f.status == FileStatus::Playable);
    every
        && (target.kind == TargetKind::Release
            || files.iter().any(|f| {
                f.recording_mbid
                    .as_deref()
                    .is_some_and(|m| m.eq_ignore_ascii_case(&target.mbid))
            }))
}

fn identify_files(t: &Target, ch: &Chosen, fs: Vec<JobFile>) -> Vec<FileProgress> {
    let c = &ch.candidate;
    let mut out: Vec<FileProgress> = fs
        .into_iter()
        .map(|f| {
            let isrc = f.isrc.as_ref().map(|v| v.as_str().to_owned());
            let same_isrc = match (&isrc, &c.isrc) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                _ => true,
            };
            let same_slot = f.disc_number.is_some()
                && f.disc_number == c.disc_number
                && f.track_number.is_some()
                && f.track_number == c.track_number;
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
                checked: false,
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
