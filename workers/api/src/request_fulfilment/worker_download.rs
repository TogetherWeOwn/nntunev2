//! [`Download`] over the Workers fetch API. Redirects surface as a 3xx
//! (manual mode) and are refused, so the keyed request never leaves the
//! source origin. Opening and every body chunk run under a deadline, and
//! dropping the body aborts the request. Errors carry fixed codes only.

use std::time::Duration;

use futures_util::future::{select, Either};
use futures_util::stream::LocalBoxStream;
use futures_util::StreamExt;
use nntune_music_source::transport::HttpRequest;

use super::pull::{refuse, retry};
use super::{Download, HandoffError};
use crate::music_source_runtime::AbortOnDrop;

/// Until the response head arrives.
const OPEN_TIMEOUT_MS: u64 = 30_000;
/// Longest wait for the next body chunk before the pull is abandoned.
const CHUNK_TIMEOUT_MS: u64 = 60_000;

pub struct WorkerDownload;

/// Fixed codes by status; only `200` opens. A `403` may be a link that
/// lapsed in flight (the source answers an expired grant with it), so it is
/// retried on a fresh grant; a `401` is a refused key.
pub fn status_error(status: u16) -> HandoffError {
    match status {
        300..=399 => refuse("download_redirect"),
        401 => refuse("download_unauthorized"),
        403 => retry("download_forbidden"),
        404 | 410 => retry("link_gone"),
        408 | 429 | 500..=599 => retry("download_unavailable"),
        _ => refuse("download_refused"),
    }
}

async fn within<F: std::future::Future>(ms: u64, future: F) -> Option<F::Output> {
    let deadline = worker::Delay::from(Duration::from_millis(ms));
    match select(Box::pin(deadline), Box::pin(future)).await {
        Either::Left(_) => None,
        Either::Right((out, _)) => Some(out),
    }
}

impl Download for WorkerDownload {
    type Body = LocalBoxStream<'static, Result<Vec<u8>, ()>>;

    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError> {
        let unavailable = || retry("download_unavailable");
        let headers = worker::Headers::new();
        for (name, value) in &request.headers {
            headers
                .set(name, value)
                .map_err(|_| refuse("download_refused"))?;
        }
        let mut init = worker::RequestInit::new();
        init.with_method(worker::Method::Get)
            .with_headers(headers)
            .with_redirect(worker::RequestRedirect::Manual);
        let req = worker::Request::new_with_init(&request.url, &init).map_err(|_| unavailable())?;
        let controller = worker::AbortController::default();
        let signal = controller.signal();
        let guard = AbortOnDrop(Some(controller));
        let fetch = worker::Fetch::Request(req);
        let sent = fetch.send_with_signal(&signal);
        let mut response = within(OPEN_TIMEOUT_MS, sent)
            .await
            .ok_or_else(unavailable)?
            .map_err(|_| unavailable())?;
        if response.status_code() != 200 {
            return Err(status_error(response.status_code()));
        }
        let body = response.stream().map_err(|_| unavailable())?;
        // The guard rides in the stream state: dropping the body aborts.
        let start = (body, Some(guard));
        Ok(
            futures_util::stream::unfold(start, |(mut body, guard)| async move {
                let guard = guard?;
                match within(CHUNK_TIMEOUT_MS, body.next()).await {
                    Some(Some(Ok(chunk))) => Some((Ok(chunk), (body, Some(guard)))),
                    Some(None) => None,
                    // A stall or a stream error ends the body with an error.
                    _ => Some((Err(()), (body, None))),
                }
            })
            .boxed_local(),
        )
    }
}
