use std::{future::poll_fn, pin::pin, rc::Rc};

use ::worker::{Context, Date, Env, Request, Response, Result};
use futures_channel::oneshot;
use futures_util::future::{join, select, Either};
use nntune_core::original_source::reader::AsyncReadControl;

use super::*;
use crate::{
    clock::{range_cost_ms, AdmitRequest},
    enrolled_playback::read_observation::{production_smoke_enabled, ReadObservation},
    original_play::worker::{channel, WorkerOriginalControl},
    play_route::PLAY_CONTENT_TYPE,
    runtime::{admit_log_only, api_error_response, log_clock, report_delivered_ack},
};

mod source;

/// Debit the listening clock for one served range, log-only: spawned beside
/// the response so it adds no latency and its failure cannot touch playback.
fn admit_range(
    ctx: &Context,
    env: &Env,
    user_id: &str,
    play_id: Option<&str>,
    trace_id: Option<&str>,
    source: Option<&source::WorkerSource<'_>>,
    bytes: u64,
) {
    let (Some(play_id), Some((clock, plaintext_len))) =
        (play_id, source.and_then(|source| source.clock()))
    else {
        log_clock(trace_id, "clock_skipped", &crate::trace::LogFields::new());
        return;
    };
    let request = AdmitRequest {
        slot: clock.slot,
        play_id: play_id.to_owned(),
        cost_ms: range_cost_ms(bytes, clock.duration_ms.get(), plaintext_len),
        enforce: false,
        delivered: None,
    };
    ctx.wait_until(admit_log_only(
        env.clone(),
        user_id.to_owned(),
        trace_id.map(str::to_owned),
        request,
    ));
}

pub(crate) async fn serve(
    req: Request,
    env: Env,
    ctx: Context,
    request: PlayRouteRequest,
    secret: String,
) -> Result<Response> {
    let now = || UNIX_EPOCH + Duration::from_millis(Date::now().as_millis());
    let Ok(verified) = grant::verify_private(
        request.token.as_deref().unwrap_or(""),
        secret.as_bytes(),
        Date::now().as_millis() / 1000,
    ) else {
        return api_error_response(&ApiError::unauthorized(), None);
    };
    let (grant, _) = &verified;
    let (user_id, play_id) = (grant.user_id.clone(), grant.play_id.clone());
    let mut control = WorkerOriginalControl::until(grant.exp_unix, &req)?;
    let observation = ReadObservation::from_env(&env, &req, &grant.track_id).map(Rc::new);
    let (ready, response) = oneshot::channel();
    let ctx = Rc::new(ctx);
    let background = ctx.clone();
    ctx.wait_until(async move {
        let admit_env = env.clone();
        let source = source::WorkerSource::from_env(
            &env,
            request.token.as_deref().unwrap_or(""),
            request.trace_id.as_deref(),
            observation.clone(),
        );
        let mut ready = Some(ready);
        let mut delivered = None;
        let result = {
            let play = super::serve_verified(
                &request,
                verified,
                source.as_ref(),
                now,
                |range| {
                    let (response, writer) = if range.status == 416 {
                        let value = range.content_range.as_deref();
                        let extra = value.map(|value| ("content-range", value));
                        api_error_response(&ApiError::range_not_satisfiable(), extra)
                            .map(|response| (response, None))
                    } else {
                        let mut headers = vec![
                            ("content-type".into(), PLAY_CONTENT_TYPE.into()),
                            ("cache-control".into(), "private, no-store".into()),
                            ("accept-ranges".into(), "bytes".into()),
                        ];
                        headers.push((
                            nntune_core::playback_custody::RELAY_LENGTH_HEADER.into(),
                            range.len.to_string(),
                        ));
                        if let Some(value) = range.content_range {
                            headers.push(("content-range".into(), value));
                        }
                        channel(range.status, &headers, range.len)
                            .map(|(response, writer)| (response, Some(writer)))
                    }
                    .map_err(|_| ApiError::internal_error())?;
                    if range.status != 416 {
                        admit_range(
                            &background,
                            &admit_env,
                            &user_id,
                            play_id.as_deref(),
                            request.trace_id.as_deref(),
                            source.as_ref(),
                            range.len,
                        );
                    }
                    ready
                        .take()
                        .expect("response starts once")
                        .send(Ok(response))
                        .map_err(|_| ApiError::upstream_unavailable())?;
                    Ok(writer)
                },
                |interval| delivered = Some(interval),
            );
            match select(pin!(poll_fn(|cx| control.poll_cancel(cx))), pin!(play)).await {
                Either::Left(_) => Err(ApiError::unauthorized()),
                Either::Right((result, _)) => result,
            }
        };
        if let Some(ready) = ready {
            let error = result.err().unwrap_or_else(ApiError::internal_error);
            let _ = ready.send(api_error_response(&error, None));
        }
        join(
            async {
                if let Some(interval) = delivered {
                    let (start, end) = (interval.start, interval.end);
                    let production = production_smoke_enabled(&env) == Some(true);
                    if report_delivered_ack(env, interval).await && production {
                        if let Some(observer) = &observation {
                            observer.delivered(start, end);
                        }
                    }
                }
            },
            async {
                if let Some(observation) = &observation {
                    observation.confirm_abort().await;
                }
            },
        )
        .await;
    });
    response
        .await
        .unwrap_or_else(|_| api_error_response(&ApiError::internal_error(), None))
}
