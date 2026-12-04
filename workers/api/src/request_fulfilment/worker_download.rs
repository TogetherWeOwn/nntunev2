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

pub struct WorkerDownload {
    /// Until the response head arrives.
    pub open_ms: u64,
    /// Longest wait for the next body chunk before the pull is abandoned.
    pub chunk_ms: u64,
}

impl Default for WorkerDownload {
    fn default() -> Self {
        Self {
            open_ms: 30_000,
            chunk_ms: 60_000,
        }
    }
}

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
        let mut response = within(self.open_ms, sent)
            .await
            .ok_or_else(unavailable)?
            .map_err(|_| unavailable())?;
        if response.status_code() != 200 {
            return Err(status_error(response.status_code()));
        }
        let body = response.stream().map_err(|_| unavailable())?;
        // The guard rides in the stream state: dropping the body aborts.
        let (start, chunk_ms) = ((body, Some(guard)), self.chunk_ms);
        let body = futures_util::stream::unfold(start, move |(mut body, guard)| async move {
            let guard = guard?;
            match within(chunk_ms, body.next()).await {
                Some(Some(Ok(chunk))) => Some((Ok(chunk), (body, Some(guard)))),
                Some(None) => None,
                // A stall or a stream error ends the body with an error.
                _ => Some((Err(()), (body, None))),
            }
        });
        Ok(body.boxed_local())
    }
}

/// Driven by `tests/fulfilment_download_wasm.cjs` over a mocked `fetch`.
#[cfg(all(target_arch = "wasm32", feature = "staging-body-wasm-test"))]
mod wasm_test {
    use super::*;
    use nntune_music_source::transport::Method;
    use worker::wasm_bindgen::{self, prelude::*};

    /// Opens `url` and reads at most `take` chunks: `error:<code>`, or
    /// `body:<bytes>:<end|error|open>` (`open` when `take` stopped first and
    /// the body was dropped).
    #[wasm_bindgen]
    pub async fn fulfilment_download_test(url: String, ms: u32, take: u32) -> String {
        let (open_ms, chunk_ms) = (u64::from(ms), u64::from(ms));
        let headers = vec![("authorization".into(), "Bearer synthetic-key".into())];
        let request = HttpRequest {
            method: Method::Get,
            url,
            headers,
            body: None,
        };
        let download = WorkerDownload { open_ms, chunk_ms };
        let mut body = match download.open(request).await {
            Ok(body) => body,
            Err(e) => return format!("error:{}", e.code),
        };
        let mut bytes = 0;
        for _ in 0..take {
            match body.next().await {
                Some(Ok(chunk)) => bytes += chunk.len(),
                Some(Err(())) => return format!("body:{bytes}:error"),
                None => return format!("body:{bytes}:end"),
            }
        }
        format!("body:{bytes}:open")
    }
}
