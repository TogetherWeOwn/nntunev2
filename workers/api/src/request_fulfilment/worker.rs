use futures_util::future::{join_all, select, Either};
use nntune_music_source::{
    FetchJob, FetchKind, FetchRequest, FileId, Heard, JobFile, JobId, JobState, MbTracklist,
    MusicSource, MusicSourceError, SourceId,
};

use super::import::Decoded;
use super::matching::{match_target, still_matched};
use super::placement::{codes, place, Delivered, Placement, Reference, Slot};
use super::transitions::{
    fail, mismatch, nobody_waits, not_on_source, retry, source_failure, transition, wait,
    IMPORTS_PAUSED, PLACEMENT_CLOSED, POLL_SECS,
};
use super::{
    is_follow_up, Checked, Chosen, Entry, FetchScope, FileProgress, FileStatus, FulfilmentDeps,
    FulfilmentJob as Job, FulfilmentSettings, FulfilmentStore, HandoffError, IngestHandoff,
    IngestStatus, Mirror, Origin, PulledFile, Released, Releasing, Staged, State, StoreError,
    Target, TargetKind, DIGEST_RESERVED,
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
    let held = deps.store().source_starts().await?;
    deps.source().settle_starts(&held).await;
    while run_round(deps, at, pull_by, &mut report).await? {
        match clock(deps) {
            Some(clock) if clock - now < PULL_WINDOW_SECS => at = clock.max(now),
            _ => break,
        }
    }
    let (settled, lost) = super::settle::settle_held(deps, at).await?;
    report.advanced += settled;
    report.lost_races += lost;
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
            let mut staged = Vec::new();
            let next = step(deps, job.clone(), claimed, now, pull_by, &mut staged).await?;
            if next == job {
                break;
            }
            if !deps.store().save(&next, expected).await? {
                report.lost_races += 1;
                break;
            }
            // Saved, so no step of this job will release what it staged.
            let dropped = dropped(&job, &next, staged);
            if !dropped.is_empty() {
                let _ = deps.ingest().unstage(&dropped).await;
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
    unconfirmed(s, job, now)
}

fn unconfirmed(s: &FulfilmentSettings, job: Job, now: i64) -> Job {
    let mut endless = s.clone();
    endless.max_attempts = u32::MAX;
    retry(&endless, job, "source_unconfirmed", now)
}

/// What a job that its source no longer has becomes. A restore of the source's ledger ended or
/// forgot it, so the request is still unmet, and it looks for its audio again. That needs a new
/// start, and only the final close of the old one makes room for it. `None` is any other answer.
async fn lost<S: MusicSource>(
    source: &S,
    read: &Result<FetchJob, MusicSourceError>,
    job: &Job,
    now: i64,
) -> Option<Job> {
    let undone = matches!(read, Ok(f) if f.state == JobState::Undone);
    // Without a start, a 404 can also hide a job that runs.
    let forgotten = read == &Err(E::NotFound) && job.source_start.is_some();
    if !undone && !forgotten {
        return None;
    }
    let over = match &job.source_start {
        Some(start) => source.close_start(start).await,
        None => true,
    };
    match over {
        true => Some(transition(job.clone(), State::Matching, now, now)),
        false => undone.then(|| later(job.clone(), now + POLL_SECS)),
    }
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

fn unreserved(scope: FetchScope, chosen: Chosen) -> State {
    State::Fetching {
        scope,
        chosen,
        slot_reserved: false,
        source_job_id: None,
    }
}

type Step = Result<Job, StoreError>;

fn files(state: &State) -> &[FileProgress] {
    match state {
        State::Pulling { files, .. } | State::Ingesting { files, .. } => files,
        _ => &[],
    }
}

/// Include tickets staged alongside a failed pull in this very step. A playable
/// job carries none: an import its release promoted has no staged reference
/// left, so unstaging its ticket removes only copies a lost step staged.
fn dropped(from: &Job, to: &Job, staged: Vec<String>) -> Vec<String> {
    let carried =
        |ticket: &String| (files(&to.state).iter()).any(|f| f.ticket.as_ref() == Some(ticket));
    (files(&from.state).iter())
        .filter(|f| f.staged.is_some())
        .filter_map(|f| f.ticket.clone())
        .chain(staged)
        .filter(|ticket| !carried(ticket))
        .collect()
}

async fn step<D: FulfilmentDeps>(
    deps: &D,
    mut job: Job,
    claimed: bool,
    now: i64,
    pull_by: i64,
    newly_staged: &mut Vec<String>,
) -> Step {
    let settings = deps.settings();
    // The release recorded here may have committed after its publisher was lost.
    if let Some(releasing) = &job.releasing {
        if whole(deps.ingest(), &job.target, releasing).await {
            // Covers its publisher may not have linked before it was lost.
            let entries: Vec<_> = (files(&job.state).iter())
                .filter_map(FileProgress::entry)
                .filter(|e| releasing.tickets.contains(&e.ticket))
                .collect();
            deps.ingest().link_covers(&entries).await;
            return Ok(transition(job, State::Playable, now, now));
        }
    }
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
            // Only a job that the source accepted ends a row of failed tries to open a start.
            let attempts = job.attempts;
            let next = transition(job, held(scope, chosen, None), now, now);
            Job { attempts, ..next }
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
            let source = deps.source();
            if job.last_error.as_deref() == Some(START_SENT) && !claimed {
                if let Some(start) = &job.source_start {
                    source.close_start(start).await;
                }
                return Ok(fail(job, "source_start_unconfirmed", now));
            }
            if !claimed {
                // An earlier start of this job is over, and only someone who waits is worth another.
                if job.source_start.is_some() && !deps.store().still_wanted(&job.request_id).await?
                {
                    return Ok(nobody_waits(job, now));
                }
                let start = match source.open_start(settings.max_simultaneous).await {
                    Ok(start) => start,
                    Err(e) => {
                        job.state = unreserved(scope, chosen);
                        return Ok(match e {
                            E::NoSlot(why) => wait(job, None, why, now),
                            e => source_failure(settings, job, e, now),
                        });
                    }
                };
                job.source_start = start;
                job.last_error = Some(START_SENT.to_owned());
                return Ok(job);
            }
            let start = job.source_start.clone();
            let answer = source.start_as(&request, start.as_ref()).await;
            // Whatever went wrong, a closed start can no longer make a job.
            let over = match (&answer, &start) {
                (Err(_), Some(start)) => source.close_start(start).await,
                _ => start.is_none(),
            };
            match answer {
                Ok(fetch) => {
                    let state = held(scope, chosen, Some(fetch.job_id.to_string()));
                    transition(job, state, now, now)
                }
                Err(E::Timeout | E::Transport | E::Server { .. } | E::BadResponse(_)) => {
                    fail(job, "source_start_unconfirmed", now)
                }
                Err(E::NotFound) if !over => fail(job, "source_start_unconfirmed", now),
                Err(E::NoSlot(why)) => {
                    job.state = unreserved(scope, chosen);
                    wait(job, None, why, now)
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
            let read = deps.source().job_status(&job_id).await;
            if let Some(next) = lost(deps.source(), &read, &job, now).await {
                return Ok(next);
            }
            if let Some(start) = &job.source_start {
                let ended = matches!(&read, Ok(f) if f.job_id == job_id && !matches!(f.state, JobState::Queued | JobState::Running));
                if ended {
                    deps.source().close_start(start).await;
                }
            }
            match read {
                Ok(f) if f.job_id != job_id => unconfirmed(settings, job, now),
                Ok(f) if !same_item(scope, &chosen, &job.request_id, &f) => {
                    // A cancellation for another item cannot release this reservation.
                    if f.state == JobState::Cancelled {
                        unconfirmed(settings, job, now)
                    } else {
                        fail(job, "source_job_mismatch", now)
                    }
                }
                Ok(fetch) => match fetch.state {
                    JobState::Queued | JobState::Running
                        if now - job.updated_at >= DEADLINE_SECS =>
                    {
                        wait(job, Some(3600), "fetch_overdue", now)
                    }
                    JobState::Queued | JobState::Running => later(job, now + POLL_SECS),
                    JobState::Failed { .. } | JobState::Cancelled | JobState::Undone => {
                        fail(job, "source_job_failed", now)
                    }
                    JobState::Completed { files } if files.len() > MAX_JOB_FILES => {
                        fail(job, "too_many_files", now)
                    }
                    JobState::Completed { files } => {
                        if !still_matched(deps.mirror(), &job.target, &chosen).await? {
                            return Ok(not_on_source(job, now));
                        }
                        let mut chosen = chosen;
                        let album = match (scope, chosen.release_mbid.as_deref()) {
                            (FetchScope::Album, Some(release)) => {
                                deps.mirror().album_files_match(release, &files).await?
                            }
                            _ => None,
                        };
                        let mut files =
                            identify_files(&job.target, &chosen, files, album.is_some());
                        // Every expected disc and track must arrive as its own recording
                        // before any new track of the release is published.
                        match album {
                            Some(album)
                                if job.target.kind == TargetKind::Release
                                    && !album.same_edition =>
                            {
                                return Ok(mismatch(job, now));
                            }
                            Some(album) => {
                                chosen.release_mbid = Some(album.release_mbid);
                                files.retain(|f| {
                                    let at = f.disc_number.zip(f.track_number);
                                    at.is_some_and(|at| album.positions.contains(&at))
                                });
                            }
                            // Only an earlier build fetched single tracks. One can't publish
                            // on its own, so its job looks for the release now.
                            None if scope == FetchScope::Track => {
                                return Ok(transition(job, State::Matching, now, now));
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
                // No refusal proves the accepted job ended: a 404 also covers
                // a running job that this key cannot see.
                Err(_) => unconfirmed(settings, job, now),
            }
        }
        // Paused: nothing is pulled, so no import starts. Tracks the job
        // already published stay held until it resumes and releases them.
        State::Pulling { .. } if !settings.start_imports => wait(job, None, IMPORTS_PAUSED, now),
        State::Pulling {
            source_job_id,
            chosen,
            mut files,
        } => {
            // The pull deadline counts no time spent paused.
            if job.last_error.as_deref() == Some(IMPORTS_PAUSED) {
                job.updated_at = now;
            }
            if now - job.updated_at >= PULL_DEADLINE_SECS {
                return Ok(fail(job, "pull_overdue", now));
            }
            if !still_matched(deps.mirror(), &job.target, &chosen).await? {
                return Ok(not_on_source(job, now));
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
            // Tags, codes, titles and verified bytes can all travel with
            // swapped audio, so every file, codes or not, must be the exact
            // audio approved at its position of the edition.
            let slots = match (checking, release) {
                (false, _) => Vec::new(),
                (true, None) => return Ok(not_on_source(job, now)),
                (true, Some(mbid)) => {
                    let target = Target {
                        kind: TargetKind::Release,
                        mbid: mbid.to_owned(),
                    };
                    let Some(listed) = deps.mirror().tracklist(&target).await? else {
                        return Ok(not_on_source(job, now));
                    };
                    match deps.ingest().approved(mbid).await {
                        Ok(approved) => slots(&listed, &approved),
                        Err(e) => return Ok(handoff_failure(settings, keep(files), e, now)),
                    }
                }
            };
            let mbid = release.unwrap_or_default();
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
            let (mut failed, mut heard, mut delivered) = (None, Heard::Confirmed, Vec::new());
            for (i, pull) in todo.iter().copied().zip(join_all(pulls).await) {
                let shown = match pull {
                    Ok(Pulled::Checked(Checked::Heard(verified, shown))) => {
                        files[i].sha256 = Some(verified.sha256);
                        shown
                    }
                    // Bound now, so a position that stops serving before the
                    // files publish can never take this file's bytes unheard.
                    // A file already held there, such as an owner's upload,
                    // counts only as the exact audio it holds.
                    Ok(Pulled::Checked(Checked::Serving(ticket))) => {
                        let audio = match deps.ingest().audio(&ticket).await {
                            Ok(audio) => audio,
                            Err(e) => {
                                failed.get_or_insert(PullError::Handoff(e));
                                continue;
                            }
                        };
                        files[i].ticket = Some(ticket);
                        Delivered {
                            audio,
                            ..Delivered::default()
                        }
                    }
                    Ok(Pulled::Published(ticket, staged)) => {
                        if staged.is_some() {
                            newly_staged.push(ticket.clone());
                        }
                        (files[i].ticket, files[i].staged) = (Some(ticket), staged);
                        continue;
                    }
                    Err(e) => {
                        failed = match failed {
                            Some(PullError::Handoff(r)) if r.code == DIGEST_RESERVED => Some(e),
                            failed => failed.or(Some(e)),
                        };
                        continue;
                    }
                };
                files[i].checked = true;
                let at = files[i].disc_number.zip(files[i].track_number);
                delivered.push((i, at.unwrap_or_default(), shown));
            }
            // Every ISRC and barcode claimed in this pass, asked of the mirror at once.
            let claimed: Vec<_> = (delivered.iter())
                .flat_map(|(_, at, shown)| codes(mbid, &slots, *at, shown))
                .collect();
            let misnamed = match claimed.is_empty() {
                true => Vec::new(),
                false => deps.mirror().misnamed(&claimed).await?,
            };
            for (i, at, shown) in delivered {
                match place(mbid, &slots, &misnamed, at, &shown) {
                    Placement::Place(proof) => files[i].proof = Some(proof),
                    Placement::Review(_doubt) => {
                        #[cfg(target_arch = "wasm32")]
                        ::worker::console_warn!("request fulfilment held {at:?}: {_doubt:?}");
                        heard = heard.max(Heard::Unknown);
                    }
                    Placement::Block(_conflict) => {
                        #[cfg(target_arch = "wasm32")]
                        ::worker::console_warn!("request fulfilment refused {at:?}: {_conflict:?}");
                        heard = Heard::Contradicted;
                    }
                }
            }
            match heard {
                Heard::Contradicted => return Ok(mismatch(job, now)),
                Heard::Unknown => return Ok(not_on_source(job, now)),
                Heard::Confirmed => {}
            }
            if let Some(e) = failed {
                let job = keep(files);
                if matches!(e, PullError::Source(E::NotFound)) {
                    let read = deps.source().job_status(&job_id).await;
                    if let Some(next) = lost(deps.source(), &read, &job, now).await {
                        return Ok(next);
                    }
                }
                return Ok(match e {
                    PullError::FileId => fail(job, "invalid_source_id", now),
                    PullError::TimedOut => retry(settings, job, "pull_timed_out", now),
                    PullError::Source(E::LinkExpired) => retry(settings, job, "link_expired", now),
                    PullError::Source(E::BadResponse(_)) => fail(job, "link_unusable", now),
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
                chosen: Some(chosen),
            };
            transition(job, ingesting, now, now)
        }
        State::Ingesting {
            mut files,
            source_job_id,
            chosen,
        } => {
            let mut error = None;
            for file in files.iter_mut().filter(|f| f.status == FileStatus::Pending) {
                let ticket = file.ticket.clone().unwrap_or_default();
                let polled = match &file.staged {
                    // Stored once staged, and still stored once a release,
                    // perhaps another tick's, promotes it. Only a drop loses it.
                    Some(_) => match stored(deps.ingest(), file).await {
                        Ok(Some(_)) => Ok(IngestStatus::Playable),
                        Ok(None) => Ok(IngestStatus::Failed { reason: "unstaged" }),
                        Err(e) => Err(e),
                    },
                    None => deps.ingest().poll(&ticket).await,
                };
                match polled {
                    Ok(IngestStatus::Pending) => {}
                    Ok(IngestStatus::Playable) => file.status = FileStatus::Playable,
                    Ok(IngestStatus::Failed { .. }) => file.status = FileStatus::Failed,
                    Err(e) if !e.retryable => file.status = FileStatus::Failed,
                    Err(e) => error = Some(e),
                }
            }
            // Members first hear all the new tracks at the release.
            let publication = if target_playable(&job.target, &files) {
                let Some(choice) = &chosen else {
                    return Ok(not_on_source(job, now));
                };
                let Some(release) = choice.release_mbid.as_deref() else {
                    return Ok(not_on_source(job, now));
                };
                if !still_matched(deps.mirror(), &job.target, choice).await? {
                    return Ok(not_on_source(job, now));
                }
                match still_proven(deps.ingest(), release, &files).await {
                    Ok(true) => {}
                    Ok(false) => return Ok(not_on_source(job, now)),
                    Err(e) => return Ok(handoff_failure(settings, job, e, now)),
                }
                let entries: Vec<Entry> = files.iter().filter_map(FileProgress::entry).collect();
                let tickets = entries.iter().map(|e| e.ticket.clone()).collect();
                let releasing = Releasing {
                    release: release.to_owned(),
                    tickets,
                };
                let shown = match job.releasing.as_ref() == Some(&releasing) {
                    true => None,
                    false => Some(deps.ingest().released(release, &entries).await),
                };
                match shown {
                    // Recorded before any held ticket can become visible; the next step releases.
                    Some(Ok(Released::Held)) => {
                        let mut job = job;
                        job.state = State::Ingesting {
                            files,
                            source_job_id,
                            chosen,
                        };
                        job.releasing = Some(releasing);
                        return Ok(job);
                    }
                    Some(Err(e)) => Some(Err(e)),
                    _ => Some(deps.ingest().release(release, &entries).await),
                }
            } else {
                None
            };
            let pending = files.iter().any(|f| f.status == FileStatus::Pending);
            let mut job = job;
            job.state = State::Ingesting {
                files,
                source_job_id,
                chosen,
            };
            match (publication, error) {
                (Some(Ok(())), _) => transition(job, State::Playable, now, now),
                (Some(Err(e)), _) => handoff_failure(settings, job, e, now),
                _ if now - job.updated_at >= DEADLINE_SECS => fail(job, "ingest_overdue", now),
                (None, Some(e)) => retry(settings, job, e.code, now),
                (None, None) if !pending => fail(job, "ingest_failed", now),
                (None, None) => later(job, now + POLL_SECS),
            }
        }
        State::Failed { .. } if job.state.is_workable() => {
            let mut job = job;
            job.created_at = now;
            transition(job, State::Queued, now, now)
        }
        State::NeedsReview { .. } | State::Playable | State::Failed { .. } => job,
    })
}

enum PullError {
    FileId,
    TimedOut,
    Source(MusicSourceError),
    Handoff(HandoffError),
}

enum Pulled {
    Checked(Checked),
    Published(String, Option<Staged>),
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
    let link = sent.await.map_err(PullError::Source)?;
    link.check(clock()).map_err(PullError::Source)?;
    let pulled = PulledFile {
        request_id: request_id.to_owned(),
        source_job_id: job_id.to_string(),
        link,
        file,
        release_mbid: release_mbid.map(str::to_owned),
    };
    let ingest = deps.ingest();
    match checking {
        true => ingest.check_heard(&pulled).await.map(Pulled::Checked),
        false => (ingest.submit(&pulled).await).map(|(t, s)| Pulled::Published(t, s)),
    }
    .map_err(PullError::Handoff)
}

pub(super) fn slots(listed: &MbTracklist, approved: &[Reference]) -> Vec<Slot> {
    (listed.tracks.iter())
        .map(|t| {
            let at = (t.medium_no, t.track_no);
            let approved = Reference::audio_at(approved, at, &t.recording_mbid);
            Slot {
                at,
                recording: t.recording_mbid.clone(),
                title: t.title.clone(),
                printed: t.printed.clone(),
                length_ms: t.length_ms,
                approved,
            }
        })
        .collect()
}

/// Whether the release recorded on this job has since become visible whole,
/// each ticket playing its approved original, and carries the job's target.
async fn whole<I: IngestHandoff>(ingest: &I, target: &Target, releasing: &Releasing) -> bool {
    // Whole reads the tickets alone: a committed release staged nothing.
    let entries: Vec<_> = (releasing.tickets.iter())
        .map(|ticket| Entry {
            ticket: ticket.clone(),
            at: (0, 0),
            staged: None,
        })
        .collect();
    let shown = ingest.released(&releasing.release, &entries).await;
    let Ok(Released::Whole(recordings)) = shown else {
        return false;
    };
    match target.kind {
        TargetKind::Release => target.mbid.eq_ignore_ascii_case(&releasing.release),
        TargetKind::Recording => recordings
            .iter()
            .any(|r| r.eq_ignore_ascii_case(&target.mbid)),
    }
}

/// Whether every file still has a proof that holds against the audio approved
/// now and against the audio its ticket stores. A failed read blocks release
/// but preserves the tickets for a retry.
async fn still_proven<I: IngestHandoff>(
    ingest: &I,
    release: &str,
    files: &[FileProgress],
) -> Result<bool, HandoffError> {
    let approved = ingest.approved(release).await?;
    for f in files {
        let (Some(proof), Some(_)) = (&f.proof, &f.ticket) else {
            return Ok(false);
        };
        let at = f.disc_number.zip(f.track_number).unwrap_or_default();
        let stored = stored(ingest, f).await?;
        if !proof.approved_by(release, at, &approved) || !proof.holds(release, at, stored.as_ref())
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The exact audio a file stores: its staged copy, or once a release has
/// promoted that, the audio its ticket plays.
async fn stored<I: IngestHandoff>(
    ingest: &I,
    file: &FileProgress,
) -> Result<Option<Decoded>, HandoffError> {
    if let Some(staged) = &file.staged {
        if let Some(audio) = ingest.staged(&staged.import).await? {
            return Ok(Some(audio));
        }
    }
    ingest
        .audio(file.ticket.as_deref().unwrap_or_default())
        .await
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

/// `confirmed` says the delivery is an album the mirror matched. In any other album a
/// position is no evidence, so only the ISRC the song was matched by can name its file.
fn identify_files(t: &Target, ch: &Chosen, fs: Vec<JobFile>, confirmed: bool) -> Vec<FileProgress> {
    let c = &ch.candidate;
    let slot = |f: &JobFile| f.disc_number.zip(f.track_number);
    let wanted = c.disc_number.zip(c.track_number);
    let shared = fs.iter().filter(|f| slot(f) == wanted).count() > 1;
    let mut out: Vec<FileProgress> = fs
        .into_iter()
        .map(|f| {
            let isrc = f.isrc.as_ref().map(|v| v.as_str().to_owned());
            let same_isrc = match (&isrc, &c.isrc) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                _ => confirmed,
            };
            let same_slot = wanted.is_some() && slot(&f) == wanted && !shared;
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
                proof: None,
                staged: None,
            }
        })
        .collect();
    if out.iter().filter(|f| f.recording_mbid.is_some()).count() > 1 {
        out.iter_mut().for_each(|f| f.recording_mbid = None);
    }
    out
}

fn handoff_failure(s: &FulfilmentSettings, job: Job, err: HandoffError, now: i64) -> Job {
    if err.code == "fulfilment_proof_changed" {
        not_on_source(job, now)
    } else if err.code == PLACEMENT_CLOSED {
        wait(job, None, PLACEMENT_CLOSED, now)
    } else if err.retryable {
        retry(s, job, err.code, now)
    } else {
        fail(job, err.code, now)
    }
}
