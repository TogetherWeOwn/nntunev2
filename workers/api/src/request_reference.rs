use crate::{logging, worker_entry};
use logging::{RequestLog, Worker, REQUEST_ID_HEADER, TRACE_HEADER};
use worker::{Response, ResponseBody, Result};

pub(crate) fn finish(result: Result<Response>, request: RequestLog<'_>) -> Result<Response> {
    let mut response = match result {
        Ok(response) => response,
        Err(_) => worker_entry::internal_render(request.trace_id)?,
    };
    let status = response.status_code();
    if let ResponseBody::Body(bytes) = response.body() {
        let annotated = if status >= 400 {
            logging::add_error_reference(bytes, request.trace_id)
        } else {
            None
        };
        if let Some(bytes) = annotated {
            let (builder, _) = response.into_parts();
            response = builder.body(ResponseBody::Body(bytes));
            response.headers_mut().delete("content-length")?;
        }
    }

    let end_ms = worker_entry::now_millis();
    if let Some(_line) = request.finish(Worker::Api, status, None, end_ms) {
        #[cfg(target_arch = "wasm32")]
        worker::console_log!("{_line}");
    }
    let headers = response.headers_mut();
    headers.set(TRACE_HEADER, request.trace_id)?;
    if let Some(reference) = logging::request_reference(request.trace_id) {
        headers.set(REQUEST_ID_HEADER, reference)?;
    }
    Ok(response)
}
