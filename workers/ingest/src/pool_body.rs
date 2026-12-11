use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use worker::{wasm_bindgen::JsValue, Env, Headers, Method, Request, RequestInit};

use crate::pool_probe::POOL_BINDING;
use crate::probe::validate_message_id;
use crate::queue::QueueMsg;

/// The host is a placeholder: a stub fetch is delivered to the object and
/// never leaves the runtime.
pub const POOL_BODY_URL: &str = "https://nntp-pool/body";

pub const MAX_BODY_REPLY_BYTES: usize = 16 << 20;

pub const DEFAULT_RETRY_SECS: u32 = 5;

pub const MAX_RETRY_SECS: u32 = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BodyRequest {
    pub job_id: String,
    pub user_id: String,
    pub idempotency_key: String,
    pub segment_id: String,
}

pub fn build_body_request(msg: &QueueMsg, segment_id: &str) -> Result<BodyRequest, &'static str> {
    if !validate_message_id(segment_id) {
        return Err("segment ids must be valid message-ids");
    }
    Ok(BodyRequest {
        job_id: msg.job_id.clone(),
        user_id: msg.user_id.clone(),
        idempotency_key: msg.idempotency_key.clone(),
        segment_id: segment_id.to_string(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyFetch {
    Bytes(Vec<u8>),
    Missing,
    TooLarge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolBodyError {
    Retry { after_secs: u32 },
    Rejected,
}

pub fn classify_body_reply(
    status: u16,
    retry_after: Option<&str>,
    body: &[u8],
) -> Result<BodyFetch, PoolBodyError> {
    let retry = || PoolBodyError::Retry {
        after_secs: crate::retry::pool_retry_after(retry_after, DEFAULT_RETRY_SECS, MAX_RETRY_SECS),
    };
    if status == 413 && body != br#"{"error":"too_large"}"# {
        return Err(retry());
    }

    match status {
        200 => {
            if body.len() > MAX_BODY_REPLY_BYTES {
                return Err(PoolBodyError::Rejected);
            }
            Ok(BodyFetch::Bytes(body.to_vec()))
        }
        404 if body == br#"{"error":"missing"}"# => Ok(BodyFetch::Missing),
        404 => Err(PoolBodyError::Retry {
            after_secs: DEFAULT_RETRY_SECS,
        }),
        413 => Ok(BodyFetch::TooLarge),
        400 => Err(PoolBodyError::Rejected),
        401 | 403 => Err(PoolBodyError::Rejected),
        _ => Err(retry()),
    }
}

const MAX_BODY_REQUEST_BYTES: usize = 64 * 1024;

pub const POOL_BODY_DEADLINE_MS: u64 = 25_000;

const BODY_DIAL_ALLOWANCE_MS: u64 = 5_000;

const BODY_READ_BUDGET_MS: u64 = 10_000;

const _: () = assert!(
    POOL_BODY_DEADLINE_MS
        == BODY_DIAL_ALLOWANCE_MS + BODY_READ_BUDGET_MS + BODY_DIAL_ALLOWANCE_MS + 5_000
);
const _: () = assert!(POOL_BODY_DEADLINE_MS >= 5_000 + 10_000);

fn push_reply_chunk(buf: &mut Vec<u8>, chunk: &[u8]) -> Result<(), PoolBodyError> {
    if buf.len().saturating_add(chunk.len()) > MAX_BODY_REPLY_BYTES {
        return Err(PoolBodyError::Rejected);
    }
    buf.extend_from_slice(chunk);
    Ok(())
}

pub(crate) fn declared_reply_length(header: Option<&str>, cap: usize) -> Result<Option<usize>, ()> {
    let Some(digits) = header.map(|value| value.trim_matches([' ', '\t'])) else {
        return Ok(None);
    };
    if !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return Err(());
    }
    let length = digits.parse::<usize>().map_err(|_| ())?;
    if length > cap {
        return Err(());
    }
    Ok(Some(length))
}

pub(crate) fn check_reply_length(declared: Option<usize>, received: usize) -> Result<(), ()> {
    if declared.is_some_and(|length| length != received) {
        return Err(());
    }
    Ok(())
}

pub async fn call_pool_body(env: &Env, req: &BodyRequest) -> Result<BodyFetch, PoolBodyError> {
    call_pool_body_with_deadline(env, req, POOL_BODY_DEADLINE_MS).await
}

pub async fn call_pool_body_with_deadline(
    env: &Env,
    req: &BodyRequest,
    deadline_ms: u64,
) -> Result<BodyFetch, PoolBodyError> {
    use crate::pool_deadline::bounded_deadline_ms;

    let unavailable = PoolBodyError::Retry {
        after_secs: DEFAULT_RETRY_SECS,
    };
    let expired = PoolBodyError::Retry {
        after_secs: DEFAULT_RETRY_SECS,
    };
    let deadline_ms = bounded_deadline_ms(deadline_ms, POOL_BODY_DEADLINE_MS).ok_or(expired)?;
    if !validate_message_id(&req.segment_id) {
        return Err(PoolBodyError::Rejected);
    }
    let body = serde_json::to_string(req).map_err(|_| PoolBodyError::Rejected)?;
    if body.len() > MAX_BODY_REQUEST_BYTES {
        return Err(PoolBodyError::Rejected);
    }
    let stub = env
        .durable_object(POOL_BINDING)
        .and_then(|ns| ns.id_from_name(&req.user_id)?.get_stub())
        .map_err(|_| unavailable)?;
    let headers = Headers::new();
    headers
        .set("content-type", "application/json")
        .map_err(|_| unavailable)?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(JsValue::from_str(&body)));
    let request = Request::new_with_init(POOL_BODY_URL, &init).map_err(|_| unavailable)?;
    // `worker::Delay` only registers its timer on first poll, so racing
    // both futures here polls (arms) the deadline from the start.
    let mut deadline = Box::pin(worker::Delay::from(std::time::Duration::from_millis(
        deadline_ms,
    )));
    let fetch = Box::pin(stub.fetch_with_request(request));
    let response = crate::pool_deadline::race_against_deadline(fetch, &mut deadline).await;
    let mut response = match response {
        Some(Ok(response)) => response,
        Some(Err(_)) | None => return Err(expired),
    };
    let status = response.status_code();
    let retry_after = response.headers().get("retry-after").ok().flatten();
    if !matches!(status, 200 | 404 | 413) {
        return classify_body_reply(status, retry_after.as_deref(), &[]);
    }
    let declared = response
        .headers()
        .get("content-length")
        .map_err(|_| PoolBodyError::Rejected)?;
    let declared = declared_reply_length(declared.as_deref(), MAX_BODY_REPLY_BYTES)
        .map_err(|_| PoolBodyError::Rejected)?;
    let is_empty = matches!(response.body(), worker::ResponseBody::Empty);
    let bytes = if is_empty {
        Vec::new()
    } else {
        let buffered_len = match response.body() {
            worker::ResponseBody::Body(buffered) => Some(buffered.len()),
            _ => None,
        };
        if let Some(len) = buffered_len {
            if len > MAX_BODY_REPLY_BYTES {
                return Err(PoolBodyError::Rejected);
            }
            match response.body() {
                worker::ResponseBody::Body(buffered) => buffered.clone(),
                _ => Vec::new(),
            }
        } else {
            let mut buf = Vec::new();
            let mut stream = response.stream().map_err(|_| unavailable)?;
            loop {
                let body_read = Box::pin(stream.next());
                let next =
                    crate::pool_deadline::race_against_deadline(body_read, &mut deadline).await;
                match next {
                    Some(Some(Ok(chunk))) => push_reply_chunk(&mut buf, &chunk)?,
                    Some(None) => break,
                    Some(Some(Err(_))) => return Err(unavailable),
                    None => return Err(expired),
                }
            }
            buf
        }
    };
    drop(deadline);
    check_reply_length(declared, bytes.len()).map_err(|_| PoolBodyError::Rejected)?;
    classify_body_reply(status, retry_after.as_deref(), &bytes)
}

#[cfg(test)]
mod reply_chunk_tests {
    use super::*;

    #[test]
    fn request_cap_matches_the_stream_envelope_cap() {
        let stream = include_str!("../../stream/src/body.rs");
        assert!(stream.contains("pub const MAX_BODY_REQUEST_BYTES: usize = 64 * 1024;"));
        assert_eq!(MAX_BODY_REQUEST_BYTES, 64 * 1024);
    }

    #[test]
    fn declared_length_is_optional_but_must_be_a_single_bounded_decimal() {
        assert_eq!(declared_reply_length(None, 16), Ok(None));
        assert_eq!(declared_reply_length(Some(" 16\t"), 16), Ok(Some(16)));
        for invalid in ["", "+1", "1, 1", "17", "18446744073709551616"] {
            assert_eq!(declared_reply_length(Some(invalid), 16), Err(()));
        }
        let declared = declared_reply_length(Some("3"), 16).unwrap();
        assert_eq!(check_reply_length(declared, b"abc".len()), Ok(()));
        assert_eq!(check_reply_length(declared, b"ab".len()), Err(()));
        assert_eq!(check_reply_length(declared, b"abcd".len()), Err(()));
    }

    fn chunk(n: usize) -> Vec<u8> {
        vec![0x41u8; n]
    }

    #[test]
    fn streamed_chunks_at_exact_cap_classify_as_bytes() {
        let mut buf = Vec::new();
        let half = MAX_BODY_REPLY_BYTES / 2;
        assert!(push_reply_chunk(&mut buf, &chunk(half)).is_ok());
        assert!(push_reply_chunk(&mut buf, &chunk(MAX_BODY_REPLY_BYTES - half)).is_ok());
        assert_eq!(buf.len(), MAX_BODY_REPLY_BYTES);
        match classify_body_reply(200, None, &buf) {
            Ok(BodyFetch::Bytes(bytes)) => assert_eq!(bytes, buf),
            other => panic!("exactly-at-cap streamed body must pass as Bytes, got {other:?}"),
        }
    }

    #[test]
    fn streamed_chunk_one_past_cap_is_rejected() {
        let mut buf = Vec::new();
        let half = MAX_BODY_REPLY_BYTES / 2;
        assert!(push_reply_chunk(&mut buf, &chunk(half)).is_ok());
        assert!(push_reply_chunk(&mut buf, &chunk(MAX_BODY_REPLY_BYTES - half)).is_ok());
        assert_eq!(
            push_reply_chunk(&mut buf, &[0x41u8]),
            Err(PoolBodyError::Rejected)
        );
        assert_eq!(
            buf.len(),
            MAX_BODY_REPLY_BYTES,
            "the crossing chunk must be dropped, not retained"
        );
    }
}
