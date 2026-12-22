use nntune_ingest::pool_probe::{check_outcome, classify_reply, PoolProbeError};
use nntune_ingest::probe::ProbeRequest;

const EXPECTED_CAP_BYTES: usize = 1024 * 1024;

const POOL_PROBE_RS: &str = include_str!("../src/pool_probe.rs");

fn production_source() -> &'static str {
    POOL_PROBE_RS
        .split_once("#[cfg(test)]")
        .expect("test module must exist")
        .0
}

fn strip_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let bytes = source.as_bytes();
    let mut i = 0;
    let mut in_string = false;
    let mut in_block = false;
    while i < bytes.len() {
        if in_block {
            if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                in_block = false;
                i += 2;
            } else {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            continue;
        }
        if in_string {
            out.push(bytes[i] as char);
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                out.push(bytes[i + 1] as char);
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            in_string = true;
            out.push('"');
            i += 1;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            in_block = true;
            i += 2;
            continue;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn code_source() -> String {
    strip_comments(production_source())
}

fn call_probe_body() -> String {
    let code = code_source();
    let after = code
        .split_once("async fn call_pool_probe(")
        .expect("call_pool_probe must exist")
        .1;
    after
        .split_once("#[cfg(test)]")
        .map(|(body, _)| body)
        .unwrap_or(after)
        .to_string()
}

fn request() -> ProbeRequest {
    ProbeRequest {
        job_id: "job-1".to_owned(),
        user_id: "user-1".to_owned(),
        idempotency_key: "key-1".to_owned(),
        batch_index: 3,
        segment_ids: vec![
            "segment-a@synthetic.invalid".to_owned(),
            "segment-b@synthetic.invalid".to_owned(),
        ],
        segment_bytes: vec![None, None],
    }
}

fn valid_body(req: &ProbeRequest) -> String {
    serde_json::json!({
        "batch_index": req.batch_index,
        "present": [req.segment_ids[0]],
        "missing": [req.segment_ids[1]],
    })
    .to_string()
}

fn trailing_spaces_body(req: &ProbeRequest, total_len: usize) -> String {
    let base = valid_body(req);
    assert!(
        base.len() < total_len,
        "small outcome must leave room for the oversize tail"
    );
    let mut body = base;
    body.push_str(&" ".repeat(total_len - body.len()));
    assert_eq!(body.len(), total_len, "pin body must be byte-exact");
    body
}

#[test]
fn oversize_must_not_parse_from_truncated_prefix() {
    let req = request();
    let oversize = trailing_spaces_body(&req, EXPECTED_CAP_BYTES + 1);
    assert_eq!(
        oversize.len(),
        1_048_576 + 1,
        "pin body must be exactly cap + 1"
    );
    let prefix = &oversize[..EXPECTED_CAP_BYTES];
    assert_eq!(prefix.len(), 1_048_576);
    let prefix_outcome =
        classify_reply(&req, 200, None, prefix).expect("cap-length prefix parses as Ok");
    assert_eq!(check_outcome(&req, &prefix_outcome), Ok(()));
    assert_eq!(
        classify_reply(&req, 200, None, &oversize),
        Err(PoolProbeError::Rejected),
        "an oversize body whose truncated prefix would parse must still be \
         Rejected because more bytes existed"
    );
}

#[test]
fn call_pool_probe_bounds_the_read_before_classification() {
    let body = call_probe_body();
    assert!(
        body.contains("MAX_PROBE_REPLY_BYTES"),
        "call_pool_probe must enforce MAX_PROBE_REPLY_BYTES (pool_probe.rs:112 \
         reads unbounded response.text().await today)"
    );
    assert!(
        code_source().contains("> MAX_PROBE_REPLY_BYTES"),
        "the reply path must reject strictly over the cap (`>`, so the exact fit is admitted)"
    );
    assert!(
        body.contains("Rejected"),
        "an over-cap pool reply must fail closed as Rejected"
    );
    assert!(
        !body.contains("response.text().await") && !body.contains(".text().await"),
        "call_pool_probe must not retain the reply through unbounded response.text().await"
    );
    assert!(
        !body.contains(".truncate("),
        "an over-cap reply must be rejected whole, never truncated then parsed"
    );
    assert!(
        !body
            .lines()
            .any(|line| line.contains("[..") && line.contains("MAX_PROBE_REPLY_BYTES")),
        "an over-cap reply must be rejected whole, never sliced to the cap then parsed"
    );
    let cap = body
        .find("MAX_PROBE_REPLY_BYTES")
        .expect("cap use must exist");
    let classify = body
        .find("classify_reply")
        .expect("call_pool_probe must still classify the reply");
    assert!(
        cap < classify,
        "the size cap must apply before classification, not after parsing"
    );
    assert!(
        body.lines().any(|line| line.contains("saturating_add")
            && (line.contains("reply_cap") || line.contains("MAX_PROBE_REPLY_BYTES"))),
        "the streaming loop must compare buf.len().saturating_add(chunk.len()) \
         against the reply cap before retaining the chunk"
    );
    let saturating = body
        .find("saturating_add")
        .expect("streaming loop must accumulate with saturating_add");
    let extend = body
        .find("extend_from_slice")
        .expect("streaming loop must retain chunks with extend_from_slice");
    assert!(
        saturating < extend,
        "the in-loop saturating_add cap check must precede extend_from_slice, \
         so the over-cap chunk is rejected before it is retained"
    );
    let status_branch = body
        .find("status != 200")
        .or_else(|| body.find("status!=200"))
        .expect("non-200 replies must branch on status != 200 before any read");
    let stream = body
        .find(".stream()")
        .expect("the bounded 200 read must stream the body");
    let decode = body
        .find("from_utf8")
        .expect("the streamed bytes must decode with from_utf8 after the stream");
    assert!(
        status_branch < stream,
        "the status != 200 return must precede the streaming read, so non-200 \
         verdicts never read the body"
    );
    assert!(
        stream < decode,
        "from_utf8 must follow the stream, so only the bounded 200 bytes decode"
    );
    assert!(
        body[status_branch..stream].contains("return")
            && body[status_branch..stream].contains("classify_reply")
            && body[status_branch..stream].contains("\"\""),
        "the non-200 branch must return classify_reply with an empty body, \
         never the streamed bytes"
    );
    let body_race = body
        .find("race_against_deadline(body_read")
        .expect("the bounded 200 read must race body_read against the shared deadline");
    let after_race = &body[body_race..];
    let passthrough_rel = after_race
        .find("Some(Err(PoolProbeError::Rejected)) => return Err(PoolProbeError::Rejected)")
        .expect(
            "the body-stage match must pass Rejected through as Rejected \
             (over-cap 200 fails closed, never expired Retry)",
        );
    let expiry_rel = after_race
        .find("Some(Err(_)) | None => return Err(expired)")
        .expect("the body-stage match must share transport failure and expiry as expired Retry");
    assert!(
        passthrough_rel < expiry_rel,
        "the Rejected passthrough must precede the body-stage expiry arm, \
         so an over-cap 200 returns Rejected instead of expired Retry"
    );
}
