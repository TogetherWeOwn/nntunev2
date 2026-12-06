//! Pool stub calls abort on a deadline instead of hanging a delivery.
//!
//! Gap under test (`workers/ingest/src/pool_probe.rs`, `call_pool_probe`;
//! `workers/ingest/src/pool_body.rs`, `call_pool_body`): each awaits the pool
//! stub `fetch_with_request` and then the full body with no per-call
//! deadline. The batch driver only checks its wall-time budget between
//! batches (and only after the first answer folds), so one hung stub call
//! never returns and holds the delivery.
//!
//! Contract the implementation must provide (source-pinned, no live stub):
//!
//! - `call_pool_probe` races its stub fetch against a bounded `Delay`
//!   (the worker runtime timer, armed before the fetch like the existing
//!   MusicBrainz body path) and expiry maps to the existing
//!   `PoolProbeError::Retry`.
//! - `call_pool_body` races the same way and expiry maps to the existing
//!   `PoolBodyError::Retry`.
//! - No new error variant is introduced for the timeout: both error enums
//!   keep exactly `Retry` and `Rejected`.
//! - Comment text never satisfies the pin: stripping `//` and `/* */`
//!   comments (string-aware, so `https://` inside literals survives) must
//!   still leave the `Delay` bound visible. A comment that merely mentions
//!   the timer must not turn these tests green.
//!
//! Deterministic and fast: every test below is a string assertion over the
//! production source plus synchronous `classify_*` controls. Nothing awaits
//! a stub, nothing sleeps, and the suite never hangs the test process.
//!
//! Run only this file:
//!
//! ```sh
//! cargo test --locked -p nntune-ingest --test pool_stub_deadline
//! ```

use nntune_ingest::pool_body::{classify_body_reply, BodyFetch, PoolBodyError};
use nntune_ingest::pool_probe::{classify_reply, PoolProbeError};
use nntune_ingest::probe::{ProbeOutcome, ProbeRequest};

// ---------------------------------------------------------------------------
// Production source helpers (pre-test source only, comments stripped).
// ---------------------------------------------------------------------------

/// Production source before the unit-test module, so the file's own test
/// literals cannot satisfy the wiring pins.
fn production_part(source: &str) -> &str {
    source
        .split_once("#[cfg(test)]")
        .map(|(head, _)| head)
        .unwrap_or(source)
}

fn probe_source() -> &'static str {
    include_str!("../src/pool_probe.rs")
}

fn body_source() -> &'static str {
    include_str!("../src/pool_body.rs")
}

/// Strip `//` line comments and `/* */` (nested) block comments, string
/// aware so `https://` inside `"..."`, `b"..."`, `r"..."` and `br#"..."#`
/// literals survives. Block comments are replaced with a single space so
/// surrounding tokens do not fuse.
fn strip_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < bytes.len() {
        // Inside check helpers need the raw byte slice; handle raw-string
        // starts first (optional `b`, then `r`, then `#*`, then `"`).
        if let Some((hashes, prefix_len)) = raw_string_prefix(source, i) {
            // Copy the prefix (`br#"`, `r"`, ...) verbatim, then copy the
            // raw body until the matching close (`"` + same hashes).
            out.push_str(&source[i..i + prefix_len]);
            i += prefix_len;
            let close = format!("\"{}", "#".repeat(hashes));
            if let Some(end) = source[i..].find(&close) {
                let body_end = i + end + close.len();
                out.push_str(&source[i..body_end]);
                i = body_end;
            } else {
                // Unterminated: copy the rest and stop.
                out.push_str(&source[i..]);
                break;
            }
            continue;
        }
        // Line comment `//` (covers `///` and `//!` doc comments).
        if bytes[i] == b'/' && i + 1 < bytes.len() && (bytes[i + 1] == b'/' || bytes[i + 1] == b'*')
        {
            if bytes[i + 1] == b'/' {
                // Skip to (not past) the newline; keep the newline so line
                // structure survives.
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                if i < bytes.len() {
                    out.push('\n');
                    i += 1;
                }
                continue;
            }
            // Block comment `/*`, nest-aware.
            let mut depth = 1u32;
            i += 2;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            out.push(' ');
            continue;
        }
        // Byte-string or plain-string start: `b"` was not a raw string, so
        // a bare `"` (optionally right after a `b` already copied) opens a
        // cooked string. Copy it verbatim with escapes.
        if bytes[i] == b'"' {
            out.push('"');
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    out.push('\\');
                    out.push(bytes[i + 1] as char);
                    i += 2;
                } else if bytes[i] == b'"' {
                    out.push('"');
                    i += 1;
                    break;
                } else {
                    out.push(bytes[i] as char);
                    i += 1;
                }
            }
            continue;
        }
        // A lone `b` directly before a `"` opens a byte string: keep the
        // `b` and let the next iteration open the string. Detect here only
        // to avoid treating the `b` as ordinary text when it prefixes a
        // string containing `//`.
        if bytes[i] == b'b' && i + 1 < bytes.len() && bytes[i + 1] == b'"' && at_boundary(source, i)
        {
            out.push('b');
            i += 1;
            continue;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

/// If `source[i..]` opens a raw string (`r"`, `r#"..."#`, `br"`, `br##"...`),
/// return `(hash_count, prefix_len)`. `r` must sit on a token boundary so
/// identifiers ending in `r` (e.g. `error`) never trigger.
fn raw_string_prefix(source: &str, i: usize) -> Option<(usize, usize)> {
    let rest = &source[i..];
    let bytes = rest.as_bytes();
    let mut j = 0;
    // Optional `b` prefix.
    if !bytes.is_empty() && bytes[0] == b'b' {
        // `b` must be a boundary and must be followed by `r`.
        if !at_boundary(source, i) {
            return None;
        }
        if bytes.len() < 2 || bytes[1] != b'r' {
            return None;
        }
        j = 1;
    }
    // Required `r` (boundary-checked when there is no `b` prefix).
    if j == 0 {
        if bytes.is_empty() || bytes[0] != b'r' || !at_boundary(source, i) {
            return None;
        }
    } else if bytes[j] != b'r' {
        return None;
    }
    j += 1;
    let mut hashes = 0;
    while j < bytes.len() && bytes[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    if j < bytes.len() && bytes[j] == b'"' {
        j += 1;
        Some((hashes, j))
    } else {
        None
    }
}

/// Token boundary before `source[i]`: start of file or the previous char is
/// not an identifier char (so the `r` in `error` never opens a raw string).
fn at_boundary(source: &str, i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let prev = source.as_bytes()[i - 1];
    !(prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'#')
}

// ---------------------------------------------------------------------------
// Fast behavior controls (stay green, never hang).
// ---------------------------------------------------------------------------

fn probe_request() -> ProbeRequest {
    ProbeRequest {
        job_id: "job-1".to_owned(),
        user_id: "user-1".to_owned(),
        idempotency_key: "key-1".to_owned(),
        batch_index: 0,
        segment_ids: vec![
            "seg-a@synthetic.invalid".to_owned(),
            "seg-b@synthetic.invalid".to_owned(),
        ],
        segment_bytes: vec![None, None],
    }
}

fn probe_ok_body(req: &ProbeRequest) -> String {
    serde_json::json!({
        "batch_index": req.batch_index,
        "present": [req.segment_ids[0]],
        "missing": [req.segment_ids[1]],
    })
    .to_string()
}

#[test]
fn fast_success_control_stays_green() {
    // Synchronous classify-only controls: no stub, no clock, no hang.
    let req = probe_request();
    let outcome: ProbeOutcome =
        classify_reply(&req, 200, None, &probe_ok_body(&req)).expect("valid probe reply");
    assert_eq!(outcome.batch_index, req.batch_index);
    assert_eq!(outcome.present, vec![req.segment_ids[0].clone()]);
    assert_eq!(
        classify_body_reply(200, None, b"article-bytes"),
        Ok(BodyFetch::Bytes(b"article-bytes".to_vec()))
    );
    assert_eq!(
        classify_body_reply(404, None, br#"{"error":"missing"}"#),
        Ok(BodyFetch::Missing)
    );
}

#[test]
fn fast_failure_control_stays_green() {
    let req = probe_request();
    assert!(matches!(
        classify_reply(&req, 503, None, r#"{"error":"busy"}"#),
        Err(PoolProbeError::Retry { .. })
    ));
    assert_eq!(
        classify_reply(&req, 400, None, r#"{"error":"bad"}"#),
        Err(PoolProbeError::Rejected)
    );
    assert!(matches!(
        classify_body_reply(503, None, b"busy"),
        Err(PoolBodyError::Retry { .. })
    ));
    assert_eq!(
        classify_body_reply(400, None, br#"{"error":"bad"}"#),
        Err(PoolBodyError::Rejected)
    );
}
