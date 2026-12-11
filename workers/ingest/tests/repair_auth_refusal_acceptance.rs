use nntune_ingest::repair::{classify_repair_reply, RepairCall};

fn assert_unrepairable(status: u16, body: &[u8]) {
    assert_eq!(
        classify_repair_reply(status, body),
        RepairCall::Unrepairable,
        "status {status} with body {body:?} must classify Unrepairable, never Retry",
        body = String::from_utf8_lossy(body)
    );
}

fn assert_retry(status: u16, body: &[u8]) {
    assert_eq!(
        classify_repair_reply(status, body),
        RepairCall::Retry,
        "status {status} with body {body:?} must classify Retry",
        body = String::from_utf8_lossy(body)
    );
}

#[test]
fn bare_401_and_403_auth_refusals_are_unrepairable() {
    for (status, body) in [
        (401u16, b"".as_slice()),
        (403, b"".as_slice()),
        (401, b"unauthorized".as_slice()),
        (403, b"forbidden".as_slice()),
        (401, b"   ".as_slice()),
        (403, b"Forbidden\n".as_slice()),
    ] {
        assert_unrepairable(status, body);
    }
}

#[test]
fn api_fault_401_and_403_auth_refusals_are_unrepairable_even_when_body_claims_retryable() {
    for (status, body) in [
        (
            401u16,
            br#"{"code":"unauthorized","message":"unauthorized","retryable":false}"#.as_slice(),
        ),
        (
            403,
            br#"{"code":"forbidden","message":"forbidden","retryable":false}"#.as_slice(),
        ),
        (
            401,
            br#"{"code":"unauthorized","message":"unauthorized","retryable":true}"#.as_slice(),
        ),
        (
            403,
            br#"{"code":"forbidden","message":"forbidden","retryable":true}"#.as_slice(),
        ),
    ] {
        assert_unrepairable(status, body);
    }
}

#[test]
fn existing_terminal_statuses_stay_unrepairable() {
    for status in [400u16, 404, 409, 413] {
        assert_unrepairable(status, b"");
        assert_unrepairable(status, br#"{"error":"rejected"}"#);
    }
}

#[test]
fn transient_statuses_stay_retry() {
    for (status, body) in [
        (429u16, br#"{"error":"rate_limited"}"#.as_slice()),
        (
            429,
            br#"{"code":"rate_limited","message":"too many requests","retryable":true,"retry_after":17}"#
                .as_slice(),
        ),
        (500, br#"{"error":"internal_error"}"#.as_slice()),
        (502, br#"{"error":"provider_error"}"#.as_slice()),
        (503, br#"{"error":"provider_unavailable"}"#.as_slice()),
        (503, b"".as_slice()),
    ] {
        assert_retry(status, body);
    }
}
