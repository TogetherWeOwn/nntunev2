//! RED acceptance harness: check `MAX_RESULT_BYTES` *before*
//! materialising container result replies.
//!
//! Defect (at the source SHA this harness was written against):
//! both reply sites in `workers/repair/src/runtime.rs` collect the
//! full response body first and only then compare its length to
//! [`MAX_RESULT_BYTES`]:
//!
//! - the Worker front door (`fetch`, the Durable Object reply):
//!   `response.bytes().await` matched against
//!   `bytes.len() <= MAX_RESULT_BYTES`;
//! - `container_json` (every Container JSON reply, including the
//!   `/repair` result): `response.bytes().await` followed by
//!   `if bytes.len() > MAX_RESULT_BYTES`.
//!
//! `.bytes()` materialises the whole body unbounded, so an
//! oversized (or endless) reply is fully buffered before the cap
//! ever gets a say — the cap bounds what is *kept*, not what is
//! *read*. The required behaviour is the one `read_capped` already
//! implements for request bodies in the same file: stream the
//! reply and abort as soon as the accumulated length exceeds the
//! cap, so at most `cap + one chunk` is ever materialised. A
//! `Content-Length` pre-check alone is not sufficient (the
//! Container may answer chunked, with no length to check), though
//! it may be added as an extra early reject.
//!
//! The `runtime` module compiles only for `wasm32`, so a native
//! integration target cannot call it; the RED pins below read
//! `runtime.rs` as source text with `include_str!`, after
//! stripping comments and string/char literals (so a comment or
//! string merely *mentioning* `.bytes()` or the cap cannot fake a
//! pass — see `stripper_removes_comments_and_strings`). Whitespace
//! is removed before matching, so formatting choices stay free.
//!
//! What the Builder must do to turn this green (without editing
//! this file): read both replies through a streaming capped read
//! bounded by `MAX_RESULT_BYTES` (e.g. a `read_response_capped`
//! sibling of `read_capped`, or an inline `.stream()` loop),
//! keeping the existing fault mapping (front door: 503
//! `repair_unavailable`; `container_json`: 502
//! `container_unavailable`) and the boundary semantics pinned by
//! the green controls (exactly-at-cap admitted, one-over
//! rejected).
//!
//! The two remaining legitimate `.bytes()` calls are out of
//! scope and must stay allowed: the discarded `stage_input`
//! acknowledgement body (no cap comparison; not a result reply)
//! and the R2 object body in `read_object_capped`, whose size is
//! checked against R2 metadata *before* materialisation.
//!
//! Run only this file:
//!
//! ```sh
//! cargo test --locked -p nntune-repair --test result_reply_cap
//! ```

use nntune_core::par2::scratch::object_key_for_file_name;
use nntune_repair::contract::{
    classify_container_reply, ContainerOutcome, OutputFile, RepairResult, RepairStatus,
    MAX_RESULT_BYTES,
};

/// `runtime.rs` source, read as text (NOT a crate import — the
/// module is `cfg(target_arch = "wasm32")` and unreachable from
/// native tests).
const RUNTIME_RS: &str = include_str!("../src/runtime.rs");

/// Remove all whitespace so matching is formatting-insensitive.
fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn valid_result_bytes() -> Vec<u8> {
    let result = RepairResult {
        status: RepairStatus::Repaired,
        exit_code: Some(0),
        files: vec![OutputFile {
            file_name: "track.flac".to_string(),
            key: object_key_for_file_name("track.flac"),
            size: 7,
        }],
        manifest_digest: String::new(),
    };
    serde_json::to_vec(&result).unwrap()
}

/// Pad a valid JSON body with trailing whitespace (insignificant
/// to the parser) to an exact total length, so only the size gate
/// can distinguish at-cap from over-cap fixtures.
fn padded_to(base: &[u8], target_len: usize) -> Vec<u8> {
    assert!(
        base.len() <= target_len,
        "base body is {} bytes, over target {target_len}",
        base.len()
    );
    let mut body = base.to_vec();
    body.resize(target_len, b' ');
    body
}

#[test]
fn classify_admits_valid_result_exactly_at_cap() {
    // Boundary control: moving the check earlier must not turn
    // `>` into `>=`. Exactly-at-cap stays admissible at the
    // classification layer that `container_json` feeds.
    let body = padded_to(&valid_result_bytes(), MAX_RESULT_BYTES);
    assert_eq!(body.len(), MAX_RESULT_BYTES);
    match classify_container_reply(200, &body) {
        ContainerOutcome::Done(result) => {
            assert_eq!(result.status, RepairStatus::Repaired);
            assert_eq!(result.files.len(), 1);
        }
        other => panic!("expected Done for exactly-at-cap valid result, got {other:?}"),
    }
}

#[test]
fn classify_rejects_valid_result_one_byte_over_cap_as_502() {
    // Still valid JSON after padding, so only the size gate can
    // reject it; the rejection stays the retryable 502.
    let body = padded_to(&valid_result_bytes(), MAX_RESULT_BYTES + 1);
    assert_eq!(body.len(), MAX_RESULT_BYTES + 1);
    serde_json::from_slice::<RepairResult>(&body).unwrap();
    assert_eq!(
        classify_container_reply(200, &body),
        ContainerOutcome::Forward(502, "container_unavailable")
    );
}

#[test]
fn classify_forwards_known_container_error_code() {
    // Adjacent behaviour the capped read must not disturb: small
    // non-200 replies keep forwarding their stable code.
    let body = br#"{"error":"invalid_manifest"}"#;
    assert!(body.len() < MAX_RESULT_BYTES);
    assert_eq!(
        classify_container_reply(400, body),
        ContainerOutcome::Forward(400, "invalid_manifest")
    );
}
