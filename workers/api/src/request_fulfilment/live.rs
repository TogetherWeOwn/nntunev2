//! A service account's live request: one track, strictly matched, fetched at
//! once and then ingested by the normal pipeline.

use nntune_music_source::{FetchKind, FetchRequest, MusicSource, SourceId};

use super::deps::MatchDeps;
use super::matching::match_target;
use super::transitions::{fail, transition, POLL_SECS};
use super::{
    Chosen, FetchScope, FulfilmentJob, FulfilmentStore, Origin, State, StoreError, Target,
    TargetKind,
};

/// Priority of a live job; human requests are 100. The play side reads it
/// to recognise a live job.
pub const LIVE_PRIORITY: i16 = 1000;
/// The tick leaves a job we are still starting alone for this long, then
/// starts an ordinary fetch itself.
const START_GUARD_SECS: i64 = 600;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveMatch {
    /// The one candidate confirmed to be this recording.
    Confirmed(Box<Chosen>),
    /// No candidate is confirmed to be this recording; nothing to fetch.
    NotAvailable,
    SourceDown,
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
    }
}

/// Matches the recording with the queue's own matcher. Only a confirmed
/// candidate counts: a review verdict is not a match. Pass settings with
/// `fetch_full_album` off, so the fetch is always the one track.
pub async fn match_live<D: MatchDeps>(
    deps: &D,
    mbid: &str,
    now: i64,
) -> Result<LiveMatch, StoreError> {
    let next = match_target(deps, job("", mbid, State::Matching, now), now).await?;
    Ok(match next.state {
        State::Fetching { chosen, .. } => LiveMatch::Confirmed(Box::new(chosen)),
        State::NeedsReview { .. } => LiveMatch::NotAvailable,
        State::Failed { reason } if reason == "target_not_in_mirror" => LiveMatch::NotAvailable,
        _ => LiveMatch::SourceDown,
    })
}

fn fetching(chosen: Chosen, source_job_id: Option<String>) -> State {
    State::Fetching {
        scope: FetchScope::Track,
        chosen,
        slot_reserved: true,
        source_job_id,
    }
}

fn request(client_ref: &str, chosen: &Chosen, callback: Option<String>) -> Option<FetchRequest> {
    Some(FetchRequest {
        kind: FetchKind::Track,
        source_id: SourceId::parse(&chosen.candidate.source_id).ok()?,
        client_ref: SourceId::parse(client_ref).ok()?,
        callback_url: callback,
        live: true,
    })
}

/// Starts the live fetch for `request_id`'s job: a new job, or the one the
/// target already has (the request joins it). A job already fetching is
/// asked to go live again, which the source answers with the same job.
pub async fn start_live<S: MusicSource, F: FulfilmentStore>(
    source: &S,
    store: &F,
    callback: Option<String>,
    request_id: &str,
    mbid: &str,
    chosen: Chosen,
    now: i64,
) -> Result<LiveStart, StoreError> {
    let mut fresh = job(request_id, mbid, fetching(chosen.clone(), None), now);
    fresh.due_at = now + START_GUARD_SECS;
    store.insert(&fresh).await?;
    let mut job = store.job_for_request(request_id).await?.ok_or(StoreError)?;
    let chosen = match job.state.clone() {
        State::Fetching {
            chosen: running,
            source_job_id: Some(id),
            ..
        } => return promote(source, store, callback, job, &running, &id).await,
        State::Pulling { .. } | State::Ingesting { .. } => return Ok(LiveStart::Started),
        State::Failed { .. } | State::NeedsReview { .. } | State::Playable => {
            return Ok(LiveStart::NotAvailable)
        }
        State::Fetching {
            chosen: held,
            slot_reserved: true,
            ..
        } => held,
        _ => {
            let version = job.version;
            let due = now + START_GUARD_SECS;
            job = transition(job, fetching(chosen.clone(), None), due, now);
            if !store.save(&job, version).await? {
                return Err(StoreError);
            }
            job.version = version + 1;
            chosen
        }
    };
    begin(source, store, callback, job, chosen, now).await
}

/// Sends the one live start for a job we hold, and records the source job.
async fn begin<S: MusicSource, F: FulfilmentStore>(
    source: &S,
    store: &F,
    callback: Option<String>,
    job: FulfilmentJob,
    chosen: Chosen,
    now: i64,
) -> Result<LiveStart, StoreError> {
    let version = job.version;
    let Some(live) = request(&job.request_id, &chosen, callback) else {
        store
            .save(&fail(job, "invalid_source_id", now), version)
            .await?;
        return Ok(LiveStart::SourceDown);
    };
    let (next, outcome) = match source.start_fetch(&live).await {
        Ok(found) => {
            let state = fetching(chosen, Some(found.job_id.to_string()));
            (
                transition(job, state, now + POLL_SECS, now),
                LiveStart::Started,
            )
        }
        Err(_) => (fail(job, "source_start_failed", now), LiveStart::SourceDown),
    };
    match store.save(&next, version).await? {
        true => Ok(outcome),
        false => Err(StoreError),
    }
}

async fn promote<S: MusicSource, F: FulfilmentStore>(
    source: &S,
    store: &F,
    callback: Option<String>,
    mut job: FulfilmentJob,
    chosen: &Chosen,
    running: &str,
) -> Result<LiveStart, StoreError> {
    let Some(live) = request(&job.request_id, chosen, callback) else {
        return Ok(LiveStart::SourceDown);
    };
    let Ok(found) = source.start_fetch(&live).await else {
        return Ok(LiveStart::SourceDown);
    };
    if found.job_id.as_str() == running && job.priority < LIVE_PRIORITY {
        let version = job.version;
        job.priority = LIVE_PRIORITY;
        store.save(&job, version).await?;
    }
    Ok(LiveStart::Started)
}
