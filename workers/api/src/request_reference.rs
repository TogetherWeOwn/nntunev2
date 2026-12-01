use crate::{logging, worker_entry};
use logging::{RequestLog, Worker, REQUEST_ID_HEADER, TRACE_HEADER};
use worker::{Response, ResponseBody, Result};

pub(crate) fn finish(
    result: Result<Response>,
    request: RequestLog<'_>,
    subsonic: bool,
) -> Result<Response> {
    let mut response = match result {
        Ok(response) => response,
        Err(_) => worker_entry::internal_render(request.trace_id)?,
    };
    let status = response.status_code();
    let mut error_class = None;
    if let ResponseBody::Body(bytes) = response.body() {
        let annotated = if subsonic {
            subsonic_error(bytes, request.trace_id).inspect(|_| {
                error_class = Some("subsonic_error".to_string());
            })
        } else if status >= 400 {
            if let Ok(body) = std::str::from_utf8(bytes) {
                error_class = worker_entry::response_error_code(status, body);
            }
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

    if let Some(line) = request.finish(
        Worker::Api,
        status,
        error_class.as_deref(),
        worker_entry::now_millis(),
    ) {
        #[cfg(target_arch = "wasm32")]
        worker::console_log!("{line}");
        #[cfg(not(target_arch = "wasm32"))]
        let _ = line;
    }
    let headers = response.headers_mut();
    headers.set(TRACE_HEADER, request.trace_id)?;
    if let Some(reference) = logging::request_reference(request.trace_id) {
        headers.set(REQUEST_ID_HEADER, reference)?;
        if headers.has("access-control-allow-origin")? {
            headers.append("access-control-expose-headers", REQUEST_ID_HEADER)?;
        }
    }
    Ok(response)
}

/// Subsonic clients display the protocol error's message even when HTTP
/// status is 200. Insert into the message of our own serialized error
/// envelope, leaving successful documents and audio streams untouched.
fn subsonic_error(bytes: &[u8], trace_id: &str) -> Option<Vec<u8>> {
    let body = std::str::from_utf8(bytes).ok()?;
    let reference = logging::request_reference(trace_id)?;
    let document = body
        .strip_prefix("<?xml version=\"1.0\" encoding=\"UTF-8\"?>")
        .unwrap_or(body);
    let (document, suffix) = if let Some(jsonp) = document.strip_prefix("/**/") {
        (jsonp.split_once('(')?.1, "\"}}});")
    } else if document.starts_with('<') {
        (document, "\"/></subsonic-response>")
    } else {
        (document, "\"}}}")
    };
    if !document.starts_with(r#"{"subsonic-response":{"status":"failed","#)
        && !document.starts_with(r#"<subsonic-response status="failed" "#)
    {
        return None;
    }
    let prefix = body.strip_suffix(suffix)?;
    Some(format!("{prefix} (reference {reference}){suffix}").into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nntune_subsonic::envelope::{
        error_document, ok_document, render_json, render_jsonp, render_xml,
    };

    #[test]
    fn existing_subsonic_clients_receive_reference_in_protocol_message() {
        let trace = "9abe527c11fdcd100000000000000000";
        let failure = error_document(40, "Wrong credentials.");
        for bytes in [
            render_json(&failure),
            render_xml(&failure),
            render_jsonp(&failure, Some("callback")).0,
            render_jsonp(&failure, None).0,
        ] {
            let body = String::from_utf8(subsonic_error(&bytes, trace).unwrap()).unwrap();
            assert!(body.contains(" (reference 9abe527c11fdcd10)\""));
        }
        assert!(subsonic_error(&render_xml(&ok_document(vec![])), trace).is_none());
    }
}
