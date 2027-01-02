use std::time::Duration;

use futures_util::future::{select, Either};
use futures_util::stream::LocalBoxStream;
use futures_util::StreamExt;
use nntune_music_source::transport::HttpRequest;

use super::pull::{refuse, retry};
use super::{Download, HandoffError};
use crate::music_source_runtime::{AbortOnDrop, SourceRoute};

pub struct WorkerDownload {
    pub open_ms: u64,
    pub chunk_ms: u64,
}

pub const LIVE_DOWNLOAD: WorkerDownload = WorkerDownload {
    open_ms: 30_000,
    chunk_ms: 60_000,
};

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
        self.open_on(request, &SourceRoute::Public).await
    }
}

impl WorkerDownload {
    /// Opens a signed file link on the source's route, with the same deadlines and status rules.
    pub async fn open_on(
        &self,
        request: HttpRequest,
        route: &SourceRoute,
    ) -> Result<<Self as Download>::Body, HandoffError> {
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
        let sent = within(self.open_ms, route.send(req, &signal))
            .await
            .ok_or_else(unavailable)?;
        let mut response = sent.map_err(|_| unavailable())?;
        if response.status_code() != 200 {
            return Err(status_error(response.status_code()));
        }
        let body = response.stream().map_err(|_| unavailable())?;
        let (start, chunk_ms) = ((body, Some(guard)), self.chunk_ms);
        let body = futures_util::stream::unfold(start, move |(mut body, guard)| async move {
            let guard = guard?;
            match within(chunk_ms, body.next()).await {
                Some(Some(Ok(chunk))) => Some((Ok(chunk), (body, Some(guard)))),
                Some(None) => None,
                _ => Some((Err(()), (body, None))),
            }
        });
        Ok(body.boxed_local())
    }
}

#[cfg(all(target_arch = "wasm32", feature = "staging-body-wasm-test"))]
mod wasm_test {
    use super::*;
    use nntune_music_source::transport::Method;
    use worker::wasm_bindgen::{self, prelude::*};

    #[wasm_bindgen]
    pub async fn fulfilment_download_test(url: String, ms: u32, take: u32) -> String {
        let (open_ms, chunk_ms) = (u64::from(ms), u64::from(ms));
        let request = HttpRequest {
            method: Method::Get,
            url,
            headers: vec![("authorization".into(), "Bearer synthetic-key".into())],
            body: None,
        };
        let download = WorkerDownload { open_ms, chunk_ms };
        let mut body = match download.open(request).await {
            Ok(body) => body,
            Err(e) => return format!("error:{}:{}", e.code, e.retryable),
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
