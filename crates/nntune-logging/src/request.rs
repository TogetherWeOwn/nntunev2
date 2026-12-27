use crate::{is_valid_trace_id, resolve_trace_id, Level, LogRecord, Worker};
use serde_json::{json, Value};

pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// Keep the 128-bit trace format used by service bindings and queue messages.
/// At the public edge, the reference is the Ray ID without its colo suffix.
pub fn resolve_request_trace(ray: Option<&str>, upstream: Option<&str>) -> String {
    if let Some((id, colo)) = ray.and_then(|value| value.split_once('-')) {
        if id.len() == 16
            && id.bytes().all(|byte| byte.is_ascii_hexdigit())
            && colo.len() == 3
            && colo.bytes().all(|byte| byte.is_ascii_uppercase())
        {
            return format!("{}0000000000000000", id.to_ascii_lowercase());
        }
    }
    resolve_trace_id(upstream)
}

pub fn request_reference(trace_id: &str) -> Option<&str> {
    is_valid_trace_id(trace_id).then(|| &trace_id[..16])
}

pub fn add_error_reference(body: &[u8], trace_id: &str) -> Option<Vec<u8>> {
    let mut body: Value = serde_json::from_slice(body).ok()?;
    body.as_object_mut()?
        .insert("request_id".into(), json!(request_reference(trace_id)?));
    serde_json::to_vec(&body).ok()
}

/// Request completion fields shared by the Worker entry points. Routes and
/// error classes must come from code-controlled labels, never request text.
pub struct RequestLog<'a> {
    pub trace_id: &'a str,
    pub route: &'a str,
    pub build_sha: &'a str,
    pub start_ms: u64,
}

impl RequestLog<'_> {
    pub fn finish(
        &self,
        worker: Worker,
        status: u16,
        error_class: Option<&str>,
        end_ms: u64,
    ) -> Option<String> {
        let level = match status {
            500.. => Level::Error,
            400.. => Level::Warn,
            _ if error_class.is_some() => Level::Warn,
            _ => Level::Info,
        };
        let fields = crate::fields_from_json(json!({
            "request_id": request_reference(self.trace_id)?,
            "route": self.route,
            "build_sha": self.build_sha,
            "release": self.build_sha,
            "duration_ms": end_ms.saturating_sub(self.start_ms),
            "status_code": status,
            "error_class": error_class.or(match status {
                500.. => Some("server_error"),
                400.. => Some("client_error"),
                _ => None,
            }),
        }))
        .ok()?;
        let event = format!("{}.request.served", worker.as_str());
        let record = LogRecord::new(worker, level, self.trace_id, &event, fields, end_ms).ok()?;
        Some(record.to_json_line())
    }
}

/// Finalize a response using the caller's workers-rs version. Keep stream
/// bodies streaming and clone headers so cached responses are writable.
/// A last argument names the error class when the status alone would mislead.
#[macro_export]
macro_rules! finish_worker_request {
    ($response:expr, $worker:ident, $trace:expr, $route:expr, $build:expr, $start:expr) => {
        $crate::finish_worker_request!($response, $worker, $trace, $route, $build, $start, None)
    };
    ($response:expr, $worker:ident, $trace:expr, $route:expr, $build:expr, $start:expr, $class:expr) => {{
        let response = $response;
        let request = $crate::RequestLog {
            trace_id: $trace,
            route: $route,
            build_sha: $build,
            start_ms: $start,
        };
        let status = response.status_code();
        let headers = response.headers().clone();
        let (builder, mut body) = response.into_parts();
        if status >= 400 {
            if let ::worker::ResponseBody::Body(bytes) = &mut body {
                if let Some(annotated) = $crate::add_error_reference(bytes, request.trace_id) {
                    *bytes = annotated;
                    headers.delete("content-length")?;
                }
            }
        }
        headers.set($crate::TRACE_HEADER, request.trace_id)?;
        if let Some(reference) = $crate::request_reference(request.trace_id) {
            headers.set($crate::REQUEST_ID_HEADER, reference)?;
        }
        let now = ::worker::Date::now().as_millis();
        if let Some(log) = request.finish($crate::Worker::$worker, status, $class, now) {
            if let Ok(fields) = ::worker::js_sys::JSON::parse(&log) {
                ::worker::web_sys::console::log_1(&fields);
            }
        }
        Ok(builder.with_headers(headers).body(body))
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ray_reference_matches_json_log_and_survives_a_binding() {
        let trace_id = resolve_request_trace(Some("9abe527c11fdcd10-FRA"), None);
        assert_eq!(trace_id, "9abe527c11fdcd100000000000000000");
        assert_eq!(resolve_request_trace(None, Some(&trace_id)), trace_id);
        let body = add_error_reference(br#"{"code":"not_found"}"#, &trace_id).unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        let log = RequestLog {
            trace_id: &trace_id,
            route: "GET /v1/ping",
            build_sha: "unknown",
            start_ms: 100,
        }
        .finish(Worker::Api, 200, Some("upstream_error"), 120)
        .unwrap();
        let log: Value = serde_json::from_str(&log).unwrap();
        assert_eq!(body["request_id"], "9abe527c11fdcd10");
        assert_eq!(log["fields"]["request_id"], body["request_id"]);
        assert_eq!(log["fields"]["duration_ms"], 20);
        assert_eq!(log["level"], "warn");
        assert_eq!(log["trace_id"], trace_id);
        assert_ne!(resolve_request_trace(Some("token=secret"), None), trace_id);
    }
}
