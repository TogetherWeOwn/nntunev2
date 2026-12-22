use std::future::Future;
use std::time::Duration;

use worker::{wasm_bindgen::JsValue, Delay, Env, Headers, Method, Request, RequestInit};

use futures_util::StreamExt;

use nntune_core::par2::scratch::scratch_prefix;

use crate::jobs::MAX_REPAIR_ROUNDS;
use crate::queue::RepairRequest;

pub const REPAIR_SERVICE_BINDING: &str = "REPAIR_CONTAINER";
pub const REPAIR_ENDPOINT: &str = "/repair";
/// Internal URL for the service-binding fetch (host is a placeholder;
/// the binding routes it).
pub const REPAIR_URL: &str = "https://repair-worker/repair";
const MAX_REPAIR_REPLY_BYTES: usize = 64 << 10;
pub const REPAIR_CALL_DEADLINE_MS: u64 = 660_000;

fn push_repair_chunk(buf: &mut Vec<u8>, chunk: &[u8], cap: usize) -> bool {
    if buf.len().saturating_add(chunk.len()) > cap {
        return false;
    }
    buf.extend_from_slice(chunk);
    true
}

async fn drain_repair_stream<S, C, E>(mut stream: S, cap: usize) -> Result<Vec<u8>, RepairCall>
where
    S: futures_util::Stream<Item = Result<C, E>> + Unpin,
    C: AsRef<[u8]>,
{
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(_) => return Err(RepairCall::Retry),
        };
        if !push_repair_chunk(&mut buf, chunk.as_ref(), cap) {
            return Err(RepairCall::Retry);
        }
    }
    Ok(buf)
}

pub fn decide_repair(
    job_id: &str,
    user_id: &str,
    idempotency_key: &str,
    par2_set_id: &str,
    missing_blocks: u32,
    round: u32,
) -> Result<Option<RepairRequest>, &'static str> {
    if missing_blocks == 0 {
        return Ok(None);
    }
    if !bounded_repair_text(par2_set_id, 256) {
        return Err("missing blocks but no par2 set covers them");
    }
    if !bounded_repair_text(user_id, 128) || !bounded_repair_text(idempotency_key, 512) {
        return Err("repair identity outside the service contract");
    }
    if round == 0 || round > MAX_REPAIR_ROUNDS {
        return Err("repair round outside the paid-round budget");
    }
    let Some(scratch_prefix) = scratch_prefix(job_id, round) else {
        return Err("job id cannot form a scratch prefix");
    };
    Ok(Some(RepairRequest {
        job_id: job_id.to_string(),
        user_id: user_id.to_string(),
        idempotency_key: idempotency_key.to_string(),
        par2_set_id: par2_set_id.to_string(),
        missing_blocks,
        round,
        scratch_prefix,
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairCall {
    Repaired,
    Unrepairable,
    Retry,
}

pub fn classify_repair_reply(status: u16, body: &[u8]) -> RepairCall {
    if body.len() > MAX_REPAIR_REPLY_BYTES {
        return RepairCall::Retry;
    }
    match status {
        200 if body.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{') => {
            match serde_json::from_slice::<RepairReply>(body) {
                Ok(RepairReply::Repaired) => RepairCall::Repaired,
                Ok(RepairReply::Unrepairable) => RepairCall::Unrepairable,
                Err(_) => RepairCall::Retry,
            }
        }
        400 | 401 | 403 | 404 | 409 | 413 => RepairCall::Unrepairable,
        _ => RepairCall::Retry,
    }
}

pub async fn call_repair(env: &Env, req: &RepairRequest) -> RepairCall {
    call_repair_with_deadline(env, req, REPAIR_CALL_DEADLINE_MS).await
}

pub async fn settle_repair_call<F, S, D, C, E>(fetch: F, mut deadline: D) -> RepairCall
where
    F: Future<Output = Result<(u16, S), ()>> + Unpin,
    S: futures_util::Stream<Item = Result<C, E>> + Unpin,
    C: AsRef<[u8]>,
    D: Future<Output = ()> + Unpin,
{
    use crate::pool_deadline::race_against_deadline;

    let (status, stream) = match race_against_deadline(fetch, &mut deadline).await {
        Some(Ok(reply)) => reply,
        Some(Err(())) | None => return RepairCall::Retry,
    };
    let drain = Box::pin(drain_repair_stream(stream, MAX_REPAIR_REPLY_BYTES));
    let body = match race_against_deadline(drain, &mut deadline).await {
        Some(Ok(body)) => body,
        Some(Err(_)) | None => return RepairCall::Retry,
    };
    classify_repair_reply(status, &body)
}

pub async fn call_repair_with_deadline(
    env: &Env,
    req: &RepairRequest,
    deadline_ms: u64,
) -> RepairCall {
    let Ok(body) = serde_json::to_string(req) else {
        return RepairCall::Retry;
    };
    let fetcher = match env.service(REPAIR_SERVICE_BINDING) {
        Ok(fetcher) => fetcher,
        Err(_) => {
            worker::console_log!("repair binding unavailable");
            return RepairCall::Retry;
        }
    };
    let headers = Headers::new();
    if headers.set("content-type", "application/json").is_err() {
        return RepairCall::Retry;
    }
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(JsValue::from_str(&body)));
    let request = match Request::new_with_init(REPAIR_URL, &init) {
        Ok(request) => request,
        Err(_) => return RepairCall::Retry,
    };
    // Delay registers on first poll: the settlement polls it before the
    // lazy fetch, then reuses it through the capped HTTP body drain. Dropping
    // the owned Delay cancels its local timer, not necessarily remote work.
    let deadline = Box::pin(Delay::from(Duration::from_millis(deadline_ms)));
    let fetch = Box::pin(async {
        let response = fetcher.fetch_request(request).await.map_err(|_| {
            worker::console_log!("repair call failed job={}", req.job_id);
        })?;
        Ok((response.status().as_u16(), response.into_body()))
    });
    settle_repair_call(fetch, deadline).await
}

fn bounded_repair_text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.bytes().any(|b| b.is_ascii_control())
}

#[derive(serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum RepairReply {
    Repaired,
    Unrepairable,
}

#[cfg(test)]
mod tests {
    use super::*;

    const JOB: &str = "job_0123456789abcdef";
    const USER: &str = "user_01";
    const KEY: &str = "ingest:user_01:abc:upload";

    #[test]
    fn missing_blocks_with_par2_dispatches() {
        let req = decide_repair(JOB, USER, KEY, "par2-set-01", 7, 2)
            .unwrap()
            .expect("must dispatch");
        assert_eq!(req.job_id, JOB);
        assert_eq!(req.par2_set_id, "par2-set-01");
        assert_eq!(req.missing_blocks, 7);
        assert_eq!(req.idempotency_key, KEY);
        assert_eq!(req.round, 2);
        assert_eq!(
            req.scratch_prefix,
            "ingest-scratch/job_0123456789abcdef/r2/"
        );
    }

    #[test]
    fn missing_blocks_without_par2_is_unrepairable() {
        assert!(decide_repair(JOB, USER, KEY, "", 7, 1).is_err());
    }

    #[test]
    fn rounds_outside_the_budget_do_not_dispatch() {
        assert!(decide_repair(JOB, USER, KEY, "par2-set-01", 7, 0).is_err());
        assert!(decide_repair(JOB, USER, KEY, "par2-set-01", 7, MAX_REPAIR_ROUNDS + 1).is_err());
        assert!(decide_repair("a/b", USER, KEY, "par2-set-01", 7, 1).is_err());
    }

    #[test]
    fn repair_reply_classification_is_terminal_or_retry() {
        assert_eq!(
            classify_repair_reply(200, br#"{"status":"repaired","files":[]}"#),
            RepairCall::Repaired
        );
        assert_eq!(
            classify_repair_reply(
                200,
                br#"{"status":"unrepairable","exit_code":1,"files":[]}"#
            ),
            RepairCall::Unrepairable
        );
        assert_eq!(
            classify_repair_reply(503, br#"{"error":"repair_timeout"}"#),
            RepairCall::Retry
        );
        assert_eq!(
            classify_repair_reply(400, br#"{"error":"invalid_request"}"#),
            RepairCall::Unrepairable
        );
        assert_eq!(classify_repair_reply(200, b"not json"), RepairCall::Retry);
        assert_eq!(classify_repair_reply(200, br#"{}"#), RepairCall::Retry);
        assert_eq!(
            classify_repair_reply(200, &vec![b'x'; MAX_REPAIR_REPLY_BYTES + 1]),
            RepairCall::Retry
        );
        assert_eq!(classify_repair_reply(500, b""), RepairCall::Retry);
    }

    fn repaired_body_of_len(total_len: usize) -> Vec<u8> {
        const PREFIX: &[u8] = br#"{"status":"repaired","pad":""#;
        const SUFFIX: &[u8] = br#""}"#;
        assert!(
            total_len >= PREFIX.len() + SUFFIX.len(),
            "body must fit the repaired envelope"
        );
        let mut body = Vec::with_capacity(total_len);
        body.extend_from_slice(PREFIX);
        body.extend_from_slice(&vec![b'x'; total_len - PREFIX.len() - SUFFIX.len()]);
        body.extend_from_slice(SUFFIX);
        body
    }

    #[tokio::test]
    async fn repair_stream_rejects_ceiling_plus_one_from_length() {
        use futures_util::stream::{self};
        let body = repaired_body_of_len(MAX_REPAIR_REPLY_BYTES + 1);
        assert_eq!(body.len(), 65_537);
        let value: serde_json::Value =
            serde_json::from_slice(&body).expect("body must stay well-formed JSON");
        assert_eq!(
            value.get("status").and_then(|s| s.as_str()),
            Some("repaired"),
            "body must keep status=repaired so only the byte ceiling flips the verdict"
        );
        let mid = body.len() / 2;
        let chunks = vec![
            Ok::<Vec<u8>, ()>(body[..mid].to_vec()),
            Ok(body[mid..].to_vec()),
        ];
        assert_eq!(
            drain_repair_stream(stream::iter(chunks), MAX_REPAIR_REPLY_BYTES).await,
            Err(RepairCall::Retry),
            "the 65,537th byte must fail closed from its length without retaining it"
        );
    }

    #[test]
    fn repair_request_serializes_for_the_container_post() {
        let req = decide_repair(JOB, USER, KEY, "par2-set-01", 1, 1)
            .unwrap()
            .unwrap();
        let body = serde_json::to_value(&req).unwrap();
        assert_eq!(body["par2_set_id"], "par2-set-01");
        assert_eq!(body["round"], 1);
        assert_eq!(
            body["scratch_prefix"],
            "ingest-scratch/job_0123456789abcdef/r1/"
        );
        assert_eq!(REPAIR_ENDPOINT, "/repair");
        assert_eq!(REPAIR_SERVICE_BINDING, "REPAIR_CONTAINER");
    }
}
