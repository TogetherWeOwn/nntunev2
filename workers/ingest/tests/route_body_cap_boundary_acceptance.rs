use nntune_ingest::api_error::{spec, ApiError};
use nntune_ingest::nzb_intake::MAX_NZB_BYTES;
use nntune_ingest::{MAX_SEARCH_BODY_BYTES, MAX_UPLOAD_BODY_BYTES};

const TOO_LARGE_MESSAGE: &str = "request body too large";

fn gate_declared_len(declared_len: Option<usize>, cap: usize) -> Result<(), &'static str> {
    if declared_len.is_some_and(|len| len > cap) {
        return Err(TOO_LARGE_MESSAGE);
    }
    Ok(())
}

fn gate_push_chunk(buf_len: usize, chunk_len: usize, cap: usize) -> Result<(), &'static str> {
    if buf_len.saturating_add(chunk_len) > cap {
        return Err(TOO_LARGE_MESSAGE);
    }
    Ok(())
}

fn assert_fail_closed_413(message: &str) {
    let err = ApiError::payload_too_large(message);
    assert_eq!(err.status, 413, "size-gate rejection must be HTTP 413");
    assert_eq!(
        err.code, "payload_too_large",
        "size-gate rejection must carry the documented registry code"
    );
    assert!(
        !err.retryable,
        "size-gate rejection must not be retryable (client must shrink the body)"
    );
    assert_eq!(err.message, TOO_LARGE_MESSAGE);
    let body: serde_json::Value =
        serde_json::from_str(&err.body_json()).expect("rejection envelope must be JSON");
    assert_eq!(
        body,
        serde_json::json!({
            "code": "payload_too_large",
            "message": TOO_LARGE_MESSAGE,
            "retryable": false,
        }),
        "rejection envelope must stay exactly {{code, message, retryable}}"
    );
}

#[test]
fn search_exact_cap_passes_both_gates() {
    assert!(gate_declared_len(Some(MAX_SEARCH_BODY_BYTES), MAX_SEARCH_BODY_BYTES).is_ok());
    assert!(gate_declared_len(None, MAX_SEARCH_BODY_BYTES).is_ok());
    assert!(gate_push_chunk(MAX_SEARCH_BODY_BYTES - 1, 1, MAX_SEARCH_BODY_BYTES).is_ok());
    assert!(gate_push_chunk(MAX_SEARCH_BODY_BYTES, 0, MAX_SEARCH_BODY_BYTES).is_ok());
    let mut buf = Vec::new();
    let chunk = vec![b'x'; 1024];
    for _ in 0..16 {
        let next = gate_push_chunk(buf.len(), chunk.len(), MAX_SEARCH_BODY_BYTES);
        assert!(next.is_ok());
        buf.extend_from_slice(&chunk);
    }
    assert_eq!(buf.len(), MAX_SEARCH_BODY_BYTES);
}

#[test]
fn search_cap_plus_one_fails_closed_413() {
    let err =
        gate_declared_len(Some(MAX_SEARCH_BODY_BYTES + 1), MAX_SEARCH_BODY_BYTES).unwrap_err();
    assert_eq!(err, TOO_LARGE_MESSAGE);
    assert_fail_closed_413(err);
    let err = gate_push_chunk(MAX_SEARCH_BODY_BYTES, 1, MAX_SEARCH_BODY_BYTES).unwrap_err();
    assert_eq!(err, TOO_LARGE_MESSAGE);
    assert_fail_closed_413(err);
    let entry = spec("payload_too_large");
    assert_eq!(
        (entry.code, entry.status, entry.retryable),
        ("payload_too_large", 413, false)
    );
}

#[test]
fn upload_exact_cap_passes_both_gates() {
    assert_eq!(MAX_UPLOAD_BODY_BYTES, 13 * 1024 * 1024);
    assert!(gate_declared_len(Some(MAX_UPLOAD_BODY_BYTES), MAX_UPLOAD_BODY_BYTES).is_ok());
    assert!(gate_declared_len(None, MAX_UPLOAD_BODY_BYTES).is_ok());
    assert!(gate_push_chunk(MAX_UPLOAD_BODY_BYTES - 1, 1, MAX_UPLOAD_BODY_BYTES).is_ok());
    assert!(gate_push_chunk(MAX_UPLOAD_BODY_BYTES, 0, MAX_UPLOAD_BODY_BYTES).is_ok());
    assert!(gate_declared_len(Some(MAX_NZB_BYTES), MAX_UPLOAD_BODY_BYTES).is_ok());
    assert!(gate_push_chunk(MAX_NZB_BYTES, 0, MAX_UPLOAD_BODY_BYTES).is_ok());
}

#[test]
fn upload_cap_plus_one_fails_closed_413() {
    let err =
        gate_declared_len(Some(MAX_UPLOAD_BODY_BYTES + 1), MAX_UPLOAD_BODY_BYTES).unwrap_err();
    assert_eq!(err, TOO_LARGE_MESSAGE);
    assert_fail_closed_413(err);
    let err = gate_push_chunk(MAX_UPLOAD_BODY_BYTES, 1, MAX_UPLOAD_BODY_BYTES).unwrap_err();
    assert_eq!(err, TOO_LARGE_MESSAGE);
    assert_fail_closed_413(err);
    let entry = spec("payload_too_large");
    assert_eq!(
        (entry.code, entry.status, entry.retryable),
        ("payload_too_large", 413, false)
    );
}
