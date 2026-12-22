use futures_util::StreamExt;
use worker::{wasm_bindgen::JsValue, Env, Headers, Method, Request, RequestInit};

use crate::probe::{ProbeOutcome, ProbeRequest};

pub const POOL_BINDING: &str = "NNTP_POOL";

/// The host is a placeholder: a stub fetch is delivered to the object and
/// never leaves the runtime.
pub const POOL_PROBE_URL: &str = "https://nntp-pool/probe";

pub const DEFAULT_RETRY_SECS: u32 = 5;

pub const MAX_RETRY_SECS: u32 = 300;

pub const MAX_PROBE_REPLY_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolProbeError {
    Retry { after_secs: u32 },
    Rejected,
}

pub fn check_outcome(req: &ProbeRequest, outcome: &ProbeOutcome) -> Result<(), PoolProbeError> {
    check_request(req)?;
    let answered = outcome.present.iter().chain(&outcome.missing);
    if outcome.batch_index != req.batch_index || answered.clone().count() != req.segment_ids.len() {
        return Err(PoolProbeError::Rejected);
    }

    let mut answered: Vec<_> = answered.collect();
    let mut asked: Vec<_> = req.segment_ids.iter().collect();
    answered.sort_unstable();
    asked.sort_unstable();
    if answered != asked {
        return Err(PoolProbeError::Rejected);
    }
    Ok(())
}

pub fn classify_reply(
    req: &ProbeRequest,
    status: u16,
    retry_after: Option<&str>,
    body: &str,
) -> Result<ProbeOutcome, PoolProbeError> {
    use crate::retry::pool_retry_after;

    match status {
        200 => {
            if body.len() > MAX_PROBE_REPLY_BYTES {
                return Err(PoolProbeError::Rejected);
            }
            let outcome: ProbeOutcome =
                serde_json::from_str(body).map_err(|_| PoolProbeError::Rejected)?;
            check_outcome(req, &outcome)?;
            Ok(outcome)
        }
        400 | 413 => Err(PoolProbeError::Rejected),
        401 | 403 => Err(PoolProbeError::Rejected),
        _ => Err(PoolProbeError::Retry {
            after_secs: pool_retry_after(retry_after, DEFAULT_RETRY_SECS, MAX_RETRY_SECS),
        }),
    }
}

fn check_request(req: &ProbeRequest) -> Result<(), PoolProbeError> {
    use crate::probe::{validate_message_id, MAX_PROBE_SEGMENTS, MAX_SEGMENT_BYTES};

    let mut known_sizes = req.segment_bytes.iter().flatten();
    if !(1..=MAX_PROBE_SEGMENTS).contains(&req.segment_ids.len())
        || req.segment_bytes.len() != req.segment_ids.len()
        || req.segment_ids.iter().any(|id| !validate_message_id(id))
        || known_sizes.any(|bytes| !(1..=MAX_SEGMENT_BYTES).contains(bytes))
    {
        return Err(PoolProbeError::Rejected);
    }
    Ok(())
}

pub const POOL_PROBE_DEADLINE_MS: u64 = 30_000;

const PROBE_PER_STAT_ALLOWANCE_MS: u64 = 50;

const PROBE_DIAL_ALLOWANCE_MS: u64 = 5_000;

const _: () = assert!(
    POOL_PROBE_DEADLINE_MS
        == crate::probe::MAX_PROBE_SEGMENTS as u64 * PROBE_PER_STAT_ALLOWANCE_MS
            + PROBE_DIAL_ALLOWANCE_MS
);
const _: () = assert!(POOL_PROBE_DEADLINE_MS >= 500 * 25 + 5_000);

pub async fn call_pool_probe(
    env: &Env,
    req: &ProbeRequest,
) -> Result<ProbeOutcome, PoolProbeError> {
    call_pool_probe_with_deadline(env, req, POOL_PROBE_DEADLINE_MS).await
}

pub async fn call_pool_probe_with_deadline(
    env: &Env,
    req: &ProbeRequest,
    deadline_ms: u64,
) -> Result<ProbeOutcome, PoolProbeError> {
    use crate::pool_body::{check_reply_length, declared_reply_length};
    use crate::pool_deadline::bounded_deadline_ms;

    let unavailable = PoolProbeError::Retry {
        after_secs: DEFAULT_RETRY_SECS,
    };
    let expired = PoolProbeError::Retry {
        after_secs: DEFAULT_RETRY_SECS,
    };
    let deadline_ms = bounded_deadline_ms(deadline_ms, POOL_PROBE_DEADLINE_MS).ok_or(expired)?;
    check_request(req)?;
    let body = serde_json::to_string(req).map_err(|_| PoolProbeError::Rejected)?;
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
    let request = Request::new_with_init(POOL_PROBE_URL, &init).map_err(|_| unavailable)?;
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
    let reply_cap = MAX_PROBE_REPLY_BYTES;
    if status != 200 {
        return classify_reply(req, status, retry_after.as_deref(), "");
    }
    let declared = response
        .headers()
        .get("content-length")
        .map_err(|_| PoolProbeError::Rejected)?;
    let declared = declared_reply_length(declared.as_deref(), reply_cap)
        .map_err(|_| PoolProbeError::Rejected)?;
    let body_read = async {
        match response.body() {
            worker::ResponseBody::Stream(_) => {
                let stream = response.stream().map_err(|_| unavailable)?;
                let mut stream = Box::pin(stream);
                let mut buf = Vec::new();
                while let Some(chunk) = stream.next().await {
                    let chunk = chunk.map_err(|_| unavailable)?;
                    if buf.len().saturating_add(chunk.len()) > reply_cap {
                        return Err(PoolProbeError::Rejected);
                    }
                    buf.extend_from_slice(&chunk);
                }
                Ok(buf)
            }
            worker::ResponseBody::Body(buf) if buf.len() <= reply_cap => Ok(buf.clone()),
            worker::ResponseBody::Body(_) => Err(PoolProbeError::Rejected),
            worker::ResponseBody::Empty => Ok(Vec::new()),
        }
    };
    let body_read = Box::pin(body_read);
    let bytes = crate::pool_deadline::race_against_deadline(body_read, &mut deadline).await;
    let bytes = match bytes {
        Some(Ok(bytes)) => bytes,
        Some(Err(PoolProbeError::Rejected)) => return Err(PoolProbeError::Rejected),
        Some(Err(_)) | None => return Err(expired),
    };
    drop(deadline);
    check_reply_length(declared, bytes.len()).map_err(|_| PoolProbeError::Rejected)?;
    let text = String::from_utf8(bytes).map_err(|_| PoolProbeError::Rejected)?;
    classify_reply(req, status, retry_after.as_deref(), &text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::build_upload_dispatch;
    use crate::fixtures::{SMALL_NZB, SMALL_NZB_SEGMENTS};
    use crate::probe::build_probe_request;

    fn request() -> ProbeRequest {
        let msg = build_upload_dispatch("user_01", SMALL_NZB).unwrap();
        build_probe_request(&msg, 1, &SMALL_NZB_SEGMENTS).unwrap()
    }

    #[test]
    fn request_serializes_to_the_envelope_the_pool_parses() {
        let req = request();
        let json: serde_json::Value = serde_json::to_value(&req).unwrap();
        for field in [
            "job_id",
            "user_id",
            "idempotency_key",
            "batch_index",
            "segment_ids",
        ] {
            assert!(json.get(field).is_some(), "missing {field}");
        }
        assert_eq!(json["batch_index"], 1);
    }

    #[test]
    fn answers_that_do_not_partition_the_request_are_rejected() {
        let req = request();
        let (a, b) = (req.segment_ids[0].clone(), req.segment_ids[1].clone());
        let answer = |batch_index, present: Vec<String>, missing: Vec<String>| ProbeOutcome {
            batch_index,
            present,
            missing,
        };
        assert!(check_outcome(&req, &answer(1, vec![a.clone()], vec![b.clone()])).is_ok());
        assert!(check_outcome(&req, &answer(1, vec![b.clone(), a.clone()], vec![])).is_ok());
        let rejected = [
            answer(0, vec![a.clone()], vec![b.clone()]),
            answer(1, vec![a.clone()], vec![]),
            answer(1, vec![a.clone(), b.clone()], vec![b.clone()]),
            answer(1, vec![a.clone(), a.clone()], vec![]),
            answer(1, vec![a.clone()], vec!["other@synthetic.invalid".into()]),
        ];
        for outcome in rejected {
            assert_eq!(
                check_outcome(&req, &outcome),
                Err(PoolProbeError::Rejected),
                "{outcome:?}"
            );
        }
    }

    #[test]
    fn statuses_map_to_retry_or_reject() {
        let req = request();
        assert_eq!(
            classify_reply(&req, 200, None, "not json"),
            Err(PoolProbeError::Rejected)
        );
        assert_eq!(
            classify_reply(&req, 400, None, r#"{"error":"bad_request"}"#),
            Err(PoolProbeError::Rejected)
        );
        assert_eq!(
            classify_reply(&req, 413, None, ""),
            Err(PoolProbeError::Rejected)
        );
        assert_eq!(
            classify_reply(&req, 503, Some("2"), r#"{"error":"busy"}"#),
            Err(PoolProbeError::Retry { after_secs: 2 })
        );
        assert_eq!(
            classify_reply(&req, 503, None, r#"{"error":"provider_unavailable"}"#),
            Err(PoolProbeError::Retry {
                after_secs: DEFAULT_RETRY_SECS
            })
        );
        assert_eq!(
            classify_reply(&req, 502, Some("soon"), ""),
            Err(PoolProbeError::Retry {
                after_secs: DEFAULT_RETRY_SECS
            })
        );
        assert_eq!(
            classify_reply(&req, 503, Some("86400"), ""),
            Err(PoolProbeError::Retry {
                after_secs: MAX_RETRY_SECS
            })
        );
        assert_eq!(
            classify_reply(&req, 503, Some("0"), ""),
            Err(PoolProbeError::Retry { after_secs: 1 })
        );
    }
}
