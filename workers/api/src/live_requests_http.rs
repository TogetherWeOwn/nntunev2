//! `POST /v1/live-requests`: a service account asks to play a recording the
//! library lacks. The track is matched strictly, charged like a request, and
//! fetched now while the normal fulfilment pipeline ingests it.

use super::track_requests_http::{coded, eligible_post};
use super::*;
use crate::request_fulfilment::{Admission, LiveMatch, LiveStart};
use crate::slow_steps::{mark, timed, Steps};
use crate::track_requests::{self as tr, Allowance, CreateOutcome, RequestTarget, TargetKind};

pub(super) const PATH: &str = "/v1/live-requests";
const LIVE_REQUESTS_PER_MINUTE: u64 = 30;
/// TWO Music abandons a live request after 15 s, counted from before the bearer check,
/// which this clock misses. Past the first cutoff a request is not charged; past the second,
/// after a slow charge, the request it made is declined before the source start.
const CHARGE_CUTOFF_MS: f64 = 12_000.0;
const START_CUTOFF_MS: f64 = 13_000.0;

#[cfg(target_arch = "wasm32")]
fn clock_ms() -> f64 {
    worker::js_sys::Date::now()
}
#[cfg(not(target_arch = "wasm32"))]
fn clock_ms() -> f64 {
    0.0
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    mbid: String,
}

fn answer(status: &str, track: Option<serde_json::Value>) -> Response {
    let mut said = serde_json::json!({"status": status});
    if let Some(track) = track {
        said["track"] = track;
    }
    json_response(200, said)
}

fn track(
    target: &RequestTarget,
    album: Option<String>,
    duration_ms: Option<u32>,
) -> serde_json::Value {
    serde_json::json!({
        "id": target.mbid, "title": target.title, "artist": target.artist_name,
        "album": album, "duration_ms": duration_ms,
    })
}

/// `bearer` is the service key's user and credential id.
pub(super) async fn create<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    bearer: Option<(&str, &str)>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let started = clock_ms();
    let steps = Steps::new(ctx.store.trace_id(), "live_request");
    let steps = Some(&steps);
    let Some((_, credential)) = bearer else {
        return not_found();
    };
    let (user_id, allowance, body): (_, _, Body) = match eligible_post(
        ctx,
        req,
        "track_requests.live",
        LIVE_REQUESTS_PER_MINUTE,
        None,
        bearer.map(|(user, _)| user),
    )
    .await
    {
        Ok(parts) => parts,
        Err(resp) => return resp,
    };
    if !matches!(allowance, Allowance::Service { .. }) {
        return not_found();
    }
    if !crate::catalogue::is_catalogue_mbid(&body.mbid) {
        return validation_failed("mbid must be a MusicBrainz id");
    }
    let mbid = body.mbid.to_ascii_lowercase();
    mark(steps, "eligible_ms");
    let target = match timed(
        steps,
        "target_ms",
        ctx.store.track_request_target(TargetKind::Recording, &mbid),
    )
    .await
    {
        Ok(Some(target)) => target,
        Ok(None) => return not_found(),
        Err(_) => return internal(),
    };
    // Outer `Some` = playable; inner `Some(row)` only when the service query answered.
    let playable = || async {
        let bearer = Some((user_id.as_str(), credential));
        let query = crate::private_library::ServiceTrackQuery {
            recordings: Some(&[&mbid]),
            cursor: None,
            limit: None,
        };
        if let Some(page) = catalogue_service_query(ctx.store, ctx.cfg, bearer, query).await? {
            return Ok(page
                .rows
                .into_iter()
                .find(|row| row.recording_mbid == mbid)
                .map(Some));
        }
        available_recordings(ctx.store, ctx.cfg, &user_id, bearer, &[&mbid])
            .await
            .map(|held| held.contains_key(&mbid).then_some(None))
    };
    let held = |row: Option<crate::catalogue::TrackDbRow>| {
        let (album, duration) = row.map_or((None, None), |row| {
            let duration = row.duration_ms.and_then(|ms| u32::try_from(ms).ok());
            let album = Some(row.release_title).filter(|title| !title.is_empty());
            (album, duration)
        });
        answer("available", Some(track(&target, album, duration)))
    };
    // `Err` is the answer when the account can already have the track.
    let checks = async {
        match timed(steps, "playable_ms", playable()).await {
            Ok(Some(row)) => return Err(held(row)),
            Ok(None) => {}
            Err(_) => return Err(unavailable()),
        }
        let admission = ctx.store.admit_service_recording(&user_id, &mbid);
        match timed(steps, "admission_ms", admission).await {
            // An admitted file can still be quarantined or out of scope; only the
            // play read's own answer makes it `available`.
            Ok(Admission::Admitted) => Err(match timed(steps, "rechecked_ms", playable()).await {
                Ok(Some(row)) => held(row),
                Ok(None) => answer("not_available", None),
                Err(_) => unavailable(),
            }),
            Ok(Admission::Unadmittable) => Err(answer("not_available", None)),
            Ok(Admission::Unpublished) => Ok(()),
            Err(_) => Err(unavailable()),
        }
    };
    let now = i64::try_from(ctx.now).unwrap_or(i64::MAX);
    // The source match only reads, so it runs alongside the checks and is dropped if they answer.
    let matching = async { Ok(timed(steps, "match_ms", ctx.store.live_match(&mbid, now)).await) };
    let matched = match futures_util::future::try_join(checks, matching).await {
        Ok(((), matched)) => matched,
        Err(answered) => return answered,
    };
    let chosen = match matched {
        Ok(LiveMatch::Confirmed(chosen)) => chosen,
        Ok(LiveMatch::NotAvailable) => return answer("not_available", None),
        Ok(LiveMatch::SourceDown) | Err(_) => return unavailable(),
    };
    if clock_ms() - started > CHARGE_CUTOFF_MS {
        return unavailable();
    }
    let Ok(new_id) = random_id::<16>() else {
        return internal();
    };
    let month = tr::month_window(ctx.now);
    let charged = ctx
        .store
        .create_track_request(&user_id, &target, allowance, month, ctx.now, &new_id);
    let charged = timed(steps, "charged_ms", charged).await;
    let (request_id, created) = match charged {
        Ok(CreateOutcome::Created(id)) => (id, true),
        Ok(CreateOutcome::Joined(id) | CreateOutcome::AlreadySupporting(id)) => (id, false),
        Ok(CreateOutcome::NotFindable) => return answer("not_available", None),
        Ok(CreateOutcome::AlreadyAvailable) => return answer("not_available", None),
        Ok(CreateOutcome::QuotaExhausted { limit, .. }) => {
            return plan_limit_refusal(crate::plan_limits::deny_track_requests_month(limit));
        }
        Ok(CreateOutcome::AccountDeleting) => return account_deleting_response(),
        Ok(CreateOutcome::NotEligible | CreateOutcome::SharedRequest) => {
            return coded("forbidden", "live requests need a service account");
        }
        Err(_) => return internal(),
    };
    if clock_ms() - started > START_CUTOFF_MS {
        if created {
            let _ = ctx.store.decline_live_request(&request_id, ctx.now).await;
        }
        return unavailable();
    }
    let start = ctx.store.live_start(&request_id, &mbid, &chosen, now);
    match timed(steps, "started_ms", start).await {
        Ok(LiveStart::Started) => {
            let (album, duration) = (chosen.candidate.album, chosen.candidate.duration_ms);
            json_response(
                200,
                serde_json::json!({
                    "status": "live", "request_id": request_id,
                    "track": track(&target, album, duration),
                }),
            )
        }
        refused => {
            if created {
                let _ = ctx.store.decline_live_request(&request_id, ctx.now).await;
            }
            if matches!(refused, Ok(LiveStart::NotAvailable)) {
                answer("not_available", None)
            } else {
                unavailable()
            }
        }
    }
}
