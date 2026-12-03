
/// The Workers fetch API: redirects surface as 3xx (manual mode) and are
/// refused, and dropping the body aborts the request.
pub struct WorkerDownload;

/// Aborts the fetch when the body stream that owns it is dropped.
struct AbortOnDrop(Option<worker::AbortController>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(controller) = self.0.take() {
            controller.abort();
        }
    }
}

/// Fixed codes by status; only `200` opens.
pub fn status_error(status: u16) -> HandoffError {
    match status {
        300..=399 => refuse("download_redirect"),
        401 | 403 => refuse("download_unauthorized"),
        404 | 410 => retry("link_gone"),
        408 | 429 | 500..=599 => retry("download_unavailable"),
        _ => refuse("download_refused"),
    }
}

impl Download for WorkerDownload {
    type Body = futures_util::stream::LocalBoxStream<'static, Result<Vec<u8>, ()>>;

    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError> {
        let unavailable = |_| retry("download_unavailable");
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
        let req = worker::Request::new_with_init(&request.url, &init).map_err(unavailable)?;
        let controller = worker::AbortController::default();
        let signal = controller.signal();
        let guard = AbortOnDrop(Some(controller));
        let mut response = worker::Fetch::Request(req)
            .send_with_signal(&signal)
            .await
            .map_err(unavailable)?;
        if response.status_code() != 200 {
            return Err(status_error(response.status_code()));
        }
        let body = response.stream().map_err(unavailable)?;
        Ok(body
            .map(move |chunk| {
                let _owns_abort = &guard;
                chunk.map_err(|_| ())
            })
            .boxed_local())
    }
}
