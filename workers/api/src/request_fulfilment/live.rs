//! A service account's live request: one track, strictly matched, fetched at
//! once and then ingested by the normal pipeline.

use nntune_music_source::{FetchKind, FetchRequest, MusicSource, MusicSourceError, SourceId};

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
/// A job we are starting is left alone by the tick for this long.
const START_GUARD_SECS: i64 = 600;
/// The worker's marker for a start about to be sent: a tick finding it
/// unclaimed fails the job instead of resending a start of unknown outcome.
const START_SENT: &str = "source_start_sent";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveMatch {
    /// The one candidate confirmed to be this recording.
    Confirmed(Box<Chosen>),
    /// No candidate is confirmed to be this recording; nothing to fetch.
    NotAvailable,
    SourceDown,
}

/// Whether a recording already published to the shared library is, or now is,
/// in a service account's library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    /// Published and in the account's library.
    Admitted,
    /// Published, but this account cannot be given it; fetching it again
    /// would only download a track the library already has.
    Unadmittable,
    /// Nothing published for this recording.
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
        State::Failed { reason }
            if matches!(reason.as_str(), "target_not_in_mirror" | "not_on_source") =>
        {
            LiveMatch::NotAvailable
        }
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

pub(super) fn fresh(request_id: &str, mbid: &str, chosen: Chosen, now: i64) -> FulfilmentJob {
    let mut fresh = job(request_id, mbid, fetching(chosen, None), now);
    fresh.due_at = now + START_GUARD_SECS;
    fresh.last_error = Some(START_SENT.to_owned());
    fresh
}

/// Starts the live fetch for `request_id`: a fresh job is stored already
/// marked as being started, so no other path can send a second start. A request that
/// joins a job already there never sends; it only raises that job's priority.
pub async fn start_live<S: MusicSource, F: FulfilmentStore>(
    source: &S,
    store: &F,
    callback: Option<String>,
    request_id: &str,
    mbid: &str,
    chosen: Chosen,
    now: i64,
) -> Result<LiveStart, StoreError> {
    let created = store
        .insert(&fresh(request_id, mbid, chosen.clone(), now))
        .await?;
    let held = store.job_for_request(request_id).await?.ok_or(StoreError)?;
    if !held.target.mbid.eq_ignore_ascii_case(mbid) || held.target.kind != TargetKind::Recording {
        return Err(StoreError);
    }
    if !created || held.request_id != request_id {
        return join(store, held).await;
    }
    begin(source, store, callback, held, chosen, now).await
}

/// A job someone else holds: still running is as good as started, and a
/// finished or failed one has nothing to wait for.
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

/// Sends the one live start for the job this call created and records the
/// source job. A start whose outcome is lost is failed by the tick, never resent.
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
        // The source no longer has the track the search listed; retrying cannot help.
        Err(MusicSourceError::NotFound) => {
            (fail(job, "source_not_found", now), LiveStart::NotAvailable)
        }
        Err(_) => (fail(job, "source_start_failed", now), LiveStart::SourceDown),
    };
    match store.save(&next, version).await? {
        true => Ok(outcome),
        false => Err(StoreError),
    }
}
