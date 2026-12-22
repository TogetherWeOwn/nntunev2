use nntune_ingest::api_error::ApiError;
use nntune_ingest::rate_limit::search_rate_limited_body;

fn parsed_body() -> serde_json::Value {
    let body = search_rate_limited_body();
    serde_json::from_str(&body).expect("throttle 429 body must be JSON")
}

#[test]
fn body_matches_the_canonical_api_error_envelope() {
    let canonical = ApiError::rate_limited("too many requests");
    assert_eq!((canonical.status, canonical.retryable), (429, true));
    let canonical_body: serde_json::Value =
        serde_json::from_str(&canonical.body_json()).expect("ApiError body must be JSON");
    assert_eq!(
        parsed_body(),
        canonical_body,
        "search-throttle 429 body must equal ApiError::rate_limited's envelope"
    );
}

#[test]
fn body_carries_zero_identity_material() {
    let body = search_rate_limited_body();
    for canary in [
        "203.0.113.9",
        "113.9",
        "acct-canary-1",
        "test-api-key-1",
        "super-secret-key",
        "apikey",
        "dark side moon",
    ] {
        assert!(
            !body.contains(canary),
            "429 body must not echo per-request data ({canary}): {body}"
        );
    }
}
