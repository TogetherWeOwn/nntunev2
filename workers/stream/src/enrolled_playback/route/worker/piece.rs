use std::cell::{Cell, RefCell};
use std::future::poll_fn;
use std::pin::pin;

use ::worker::{Context, Date, Env, Request, Response, Result};
use futures_channel::oneshot;
use futures_util::future::{select, Either};
use nntune_core::original_source::reader::AsyncReadControl;
use nntune_piece::PieceGeometry;

use super::source::WorkerSource;
use super::*;
use crate::{
    original_play::worker::{channel, WorkerOriginalControl},
    piece::{self, PieceReply, PieceRequest, StreamingPieceWriter},
    runtime::{post_pool, POOL_PIECE_URL},
};

pub(crate) async fn serve(
    req: Request,
    env: Env,
    ctx: Context,
    request: PlayRouteRequest,
    secret: String,
    n: u32,
) -> Result<Response> {
    let now = || UNIX_EPOCH + Duration::from_millis(Date::now().as_millis());
    let token = request.token.as_deref().unwrap_or("");
    let Ok(verified) =
        grant::verify_private(token, secret.as_bytes(), Date::now().as_millis() / 1000)
    else {
        return api_error_response(&ApiError::unauthorized(), None);
    };
    let grant = verified.0.clone();
    let (Some(play_id), Some(epoch)) = (grant.play_id.clone(), grant.lease_epoch) else {
        return api_error_response(&ApiError::not_found(), None);
    };
    let mut control = WorkerOriginalControl::until(grant.exp_unix, &req)?;
    let (ready, response) = oneshot::channel();
    ctx.wait_until(async move {
        let token = request.token.as_deref().unwrap_or("");
        let source = WorkerSource::from_env(&env, token, request.trace_id.as_deref(), None)
            .map(WorkerSource::reusing_across_pieces);
        let granted = RefCell::new(None);
        let retry_after = Cell::new(None);
        let mut ready = Some(ready);
        let result = {
            let play = serve_verified(
                &request,
                verified,
                source.as_ref(),
                now,
                async |len, reference| {
                    let (clock, _) = source
                        .as_ref()
                        .and_then(WorkerSource::clock)
                        .ok_or_else(ApiError::not_found)?;
                    let geometry = PieceGeometry::new(len, clock.duration_ms.get())
                        .map_err(|_| ApiError::internal_error())?;
                    let plan = piece::plan_piece(&geometry, n)?;
                    let ask = PieceRequest {
                        slot: clock.slot,
                        play_id: play_id.clone(),
                        epoch,
                        n,
                        cost_ms: plan.cost_ms,
                        delivered: DeliveredInterval {
                            user_id: grant.user_id.clone(),
                            play_id: play_id.clone(),
                            track_id: catalogue_track_id(reference),
                            start: plan.range.start,
                            end: plan.range.end,
                            file_bytes: Some(len),
                        },
                    };
                    let reply = release(&env, &ask, &retry_after).await?;
                    let header = plan.range_header();
                    *granted.borrow_mut() = Some((reply, plan));
                    Ok(Some(header))
                },
                |range| {
                    let Some((reply, plan)) = granted.take() else {
                        return Err(ApiError::internal_error());
                    };
                    let plain_len = plan.range.end - plan.range.start;
                    if range.len != plain_len {
                        return Err(ApiError::upstream_unavailable());
                    }
                    let expires_at = Date::now().as_millis() / 1000 + piece::PIECE_ADVISORY_SECS;
                    let sealer = piece::sealer(&play_id, epoch, n, &reply, expires_at, plain_len)
                        .ok_or_else(ApiError::internal_error)?;
                    let sealed_len = sealer.sealed_len();
                    let headers = vec![
                        ("content-type".into(), "application/octet-stream".into()),
                        ("cache-control".into(), "private, no-store".into()),
                        (
                            nntune_core::playback_custody::RELAY_LENGTH_HEADER.into(),
                            sealed_len.to_string(),
                        ),
                    ];
                    let (response, writer) = channel(200, &headers, sealed_len)
                        .map_err(|_| ApiError::internal_error())?;
                    ready
                        .take()
                        .ok_or_else(ApiError::internal_error)?
                        .send(Ok(response))
                        .map_err(|_| ApiError::upstream_unavailable())?;
                    Ok(Some(StreamingPieceWriter::new(writer, sealer)))
                },
                |_| {},
            );
            match select(pin!(poll_fn(|cx| control.poll_cancel(cx))), pin!(play)).await {
                Either::Left(_) => Err(ApiError::unauthorized()),
                Either::Right((result, _)) => result,
            }
        };
        if let Some(ready) = ready {
            let error = result.err().unwrap_or_else(ApiError::internal_error);
            let wait = retry_after.get().map(|secs: u64| secs.to_string());
            let extra = wait.as_deref().map(|secs| ("retry-after", secs));
            let _ = ready.send(api_error_response(&error, extra));
        }
    });
    response
        .await
        .unwrap_or_else(|_| api_error_response(&ApiError::internal_error(), None))
}

async fn release(
    env: &Env,
    ask: &PieceRequest,
    retry_after: &Cell<Option<u64>>,
) -> core::result::Result<PieceReply, ApiError> {
    let body = serde_json::to_string(ask).map_err(|_| ApiError::internal_error())?;
    let Some(mut response) = post_pool(env, &ask.delivered.user_id, POOL_PIECE_URL, &body).await
    else {
        return Err(ApiError::upstream_unavailable());
    };
    match response.status_code() {
        200 => response
            .json()
            .await
            .map_err(|_| ApiError::upstream_unavailable()),
        404 => Err(ApiError::not_found()),
        429 => {
            let wait = response.headers().get("retry-after").ok().flatten();
            retry_after.set(wait.and_then(|secs| secs.parse().ok()));
            Err(ApiError::piece_budget_exhausted())
        }
        _ => Err(ApiError::upstream_unavailable()),
    }
}
