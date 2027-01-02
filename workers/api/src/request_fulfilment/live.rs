use nntune_music_source::{FetchKind, FetchRequest, MusicSource, MusicSourceError, SourceId};

use super::deps::MatchDeps;
use super::matching::match_target;
use super::transitions::{fail, nobody_waits, transition, POLL_SECS};
use super::{
    Chosen, FetchScope, FulfilmentJob, FulfilmentStore, Origin, State, StoreError, Target,
    TargetKind,
};

pub const LIVE_PRIORITY: i16 = 1000;
const START_GUARD_SECS: i64 = 600;
const START_SENT: &str = "source_start_sent";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveMatch {
    Confirmed(Box<Chosen>),
    NotAvailable,
    SourceDown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    Admitted,
    Unadmittable,
    Unpublished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveStart {
    Started,
    NotAvailable,
    SourceDown,
}

fn job(request_id: &str, mbid: &str, state: State, now: i64) -> FulfilmentJob {
    FulfilmentJob {
        request_id: request_id.to_owned(),
        target: Target {
            kind: TargetKind::Recording,
            mbid: mbid.to_owned(),
        },
        origin: Origin::Human,
        priority: LIVE_PRIORITY,
        state,
        attempts: 0,
        due_at: now,
        created_at: now,
        updated_at: now,
        version: 0,
        last_error: None,
        releasing: None,
        settle: None,
        requeues: 0,
        source_start: None,
    }
}

pub async fn match_live<D: MatchDeps>(
    deps: &D,
    mbid: &str,
    now: i64,
) -> Result<LiveMatch, StoreError> {
    let next = match_target(deps, job("", mbid, State::Matching, now), now).await?;
    Ok(match next.state {
        State::Fetching { chosen, .. } => LiveMatch::Confirmed(Box::new(chosen)),
        State::NeedsReview { .. } => LiveMatch::NotAvailable,
        State::Failed { reason }
            if matches!(reason.as_str(), "target_not_in_mirror" | "not_on_source") =>
        {
            LiveMatch::NotAvailable
        }
        _ => LiveMatch::SourceDown,
    })
}

// Play now fetches the whole confirmed release and publishes it through the
// same complete-release gate as any request. The source runs album jobs
// only at normal priority.
fn fetching(chosen: Chosen, source_job_id: Option<String>) -> State {
    State::Fetching {
        scope: FetchScope::Album,
        chosen,
        slot_reserved: true,
        source_job_id,
    }
}

fn waiting(chosen: Chosen) -> State {
    State::Fetching {
        scope: FetchScope::Album,
        chosen,
        slot_reserved: false,
        source_job_id: None,
    }
}

fn request(client_ref: &str, chosen: &Chosen, callback: Option<String>) -> Option<FetchRequest> {
    Some(FetchRequest {
        kind: FetchKind::Album,
        source_id: SourceId::parse(chosen.candidate.album_source_id.as_deref()?).ok()?,
        client_ref: SourceId::parse(client_ref).ok()?,
        callback_url: callback,
        live: false,
    })
}

pub(super) fn fresh(request_id: &str, mbid: &str, chosen: Chosen, now: i64) -> FulfilmentJob {
    let mut fresh = job(request_id, mbid, fetching(chosen, None), now);
    fresh.due_at = now + START_GUARD_SECS;
    fresh.last_error = Some(START_SENT.to_owned());
    fresh
}

#[allow(
    clippy::too_many_arguments,
    reason = "The live adapter forwards separate request and service inputs"
)]
pub async fn start_live<S: MusicSource, F: FulfilmentStore>(
    source: &S,
    store: &F,
    callback: Option<String>,
    request_id: &str,
    mbid: &str,
    chosen: Chosen,
    now: i64,
    limit: u32,
) -> Result<LiveStart, StoreError> {
    let waits = job(request_id, mbid, waiting(chosen.clone()), now);
    let created = store.insert(&waits).await?;
    let held = store.job_for_request(request_id).await?.ok_or(StoreError)?;
    if !held.target.mbid.eq_ignore_ascii_case(mbid) || held.target.kind != TargetKind::Recording {
        return Err(StoreError);
    }
    // A tick can claim the immediately due job before this reload. Only claim version zero.
    if !created || held.request_id != request_id || held.version != waits.version {
        return join(store, held).await;
    }
    begin(source, store, callback, waits, chosen, now, limit).await
}

async fn join<F: FulfilmentStore>(
    store: &F,
    mut job: FulfilmentJob,
) -> Result<LiveStart, StoreError> {
    if matches!(
        job.state,
        State::Failed { .. } | State::NeedsReview { .. } | State::Playable
    ) {
        return Ok(LiveStart::NotAvailable);
    }
    if job.priority < LIVE_PRIORITY {
        let version = job.version;
        job.priority = LIVE_PRIORITY;
        store.save(&job, version).await?;
    }
    Ok(LiveStart::Started)
}

async fn begin<S: MusicSource, F: FulfilmentStore>(
    source: &S,
    store: &F,
    callback: Option<String>,
    job: FulfilmentJob,
    chosen: Chosen,
    now: i64,
    limit: u32,
) -> Result<LiveStart, StoreError> {
    let version = job.version;
    let Some(live) = request(&job.request_id, &chosen, callback) else {
        store
            .save(&fail(job, "invalid_source_id", now), version)
            .await?;
        return Ok(LiveStart::SourceDown);
    };
    let start = match source.open_start(limit).await {
        Ok(start) => start,
        // Every slot is taken. The request waits first in the queue, as one that joins a waiting job.
        Err(
            MusicSourceError::NoSlot("waiting_for_slot")
            | MusicSourceError::ConcurrencyCapReached { .. },
        ) => return Ok(LiveStart::Started),
        // No start can open and no job was asked for. The caller takes back the request it made,
        // and the cron goes on only for whoever still waits for a shared one.
        Err(_) => {
            store.save(&nobody_waits(job, now), version).await?;
            return Ok(LiveStart::SourceDown);
        }
    };
    let job = FulfilmentJob {
        source_start: start.clone(),
        version,
        ..fresh(&job.request_id, &job.target.mbid, chosen.clone(), now)
    };
    if !store.save(&job, version).await? {
        // The tick or the owner took the request meanwhile.
        if let Some(start) = &start {
            source.close_start(start).await;
        }
        return Ok(LiveStart::Started);
    }
    let version = version + 1;
    let answer = source.start_as(&live, start.as_ref()).await;
    if let (Err(_), Some(start)) = (&answer, &start) {
        source.close_start(start).await;
    }
    let (next, outcome) = match answer {
        Ok(found) => {
            let state = fetching(chosen, Some(found.job_id.to_string()));
            (
                transition(job, state, now + POLL_SECS, now),
                LiveStart::Started,
            )
        }
        Err(MusicSourceError::NotFound) => {
            (fail(job, "source_not_found", now), LiveStart::NotAvailable)
        }
        // The source closed the start before its job request came, so the request still waits.
        Err(MusicSourceError::NoSlot("source_start_closed")) => (
            FulfilmentJob {
                version,
                ..self::job(&job.request_id, &job.target.mbid, waiting(chosen), now)
            },
            LiveStart::Started,
        ),
        // The record did not take the job request, so it was never sent.
        Err(MusicSourceError::NoSlot(_)) => (nobody_waits(job, now), LiveStart::SourceDown),
        Err(_) => (fail(job, "source_start_failed", now), LiveStart::SourceDown),
    };
    match store.save(&next, version).await? {
        true => Ok(outcome),
        false => Err(StoreError),
    }
}
