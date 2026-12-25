use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ::worker::{Date, Env, Headers, Response, Result};
use nntune_piece::PieceGeometry;

use super::source::WorkerSource;
use super::*;
use crate::{
    enrolled_playback::route::reuse::{Reusing, Tails},
    piece::{self, CollectingWriter, PieceReply, PieceRequest},
    runtime::{post_pool, POOL_PIECE_URL},
};

thread_local! {
    static TAILS: RefCell<Tails> = RefCell::default();
}

pub(crate) async fn serve(
    env: &Env,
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
    let source = WorkerSource::from_env(env, token, request.trace_id.as_deref(), None)
        .map(WorkerSource::reusing_across_pieces);
    let held = TAILS.with_borrow(|tails| tails.get(&play_id));
    let reusing = source.as_ref().map(|source| Reusing::new(source, held));
    let out = Rc::new(RefCell::new(Vec::new()));
    let granted = RefCell::new(None);
    let retry_after = Cell::new(None);
    let result = serve_verified(
        &request,
        verified,
        reusing.as_ref(),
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
            let reply = release(env, &ask, &retry_after).await?;
            let header = plan.range_header();
            *granted.borrow_mut() = Some((reply, plan));
            Ok(Some(header))
        },
        |range| Ok(Some(CollectingWriter::new(out.clone(), range.len))),
        |_| {},
    )
    .await;
    let Some((reply, plan)) = granted.take().filter(|_| result.is_ok()) else {
        let error = result.err().unwrap_or_else(ApiError::internal_error);
        let wait = retry_after.get().map(|secs: u64| secs.to_string());
        let extra = wait.as_deref().map(|secs| ("retry-after", secs));
        return api_error_response(&error, extra);
    };
    if let Some(reusing) = reusing {
        TAILS.with_borrow_mut(|tails| tails.put(play_id.clone(), reusing.into_tail()));
    }
    let plaintext = out.take();
    if plaintext.len() as u64 != plan.range.end - plan.range.start {
        return api_error_response(&ApiError::upstream_unavailable(), None);
    }
    let expires_at = Date::now().as_millis() / 1000 + piece::PIECE_ADVISORY_SECS;
    let Some(sealed) = piece::seal(&play_id, epoch, n, &reply, expires_at, &plaintext) else {
        return api_error_response(&ApiError::internal_error(), None);
    };
    let headers = Headers::new();
    headers.set("content-type", "application/octet-stream")?;
    headers.set("cache-control", "private, no-store")?;
    Ok(Response::from_bytes(sealed)?.with_headers(headers))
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
