use nntune_api::plan_limits::{
    check_concurrent_with_caps, PlanCaps, CONCURRENT_RETRY_AFTER_SECS, DAILY_INGEST_LIMIT,
    LIMIT_HEADER, PLAN_LIMIT_MESSAGE, RATE_LIMIT_MESSAGE, RESET_HEADER, RETRY_AFTER_HEADER,
};

#[test]
fn refusal_header_names_are_exact() {
    assert_eq!(
        LIMIT_HEADER, "x-plan-limit",
        "limit header must stay the preferred wire name"
    );
    assert_eq!(
        RESET_HEADER, "x-plan-reset",
        "reset header must stay the preferred wire name"
    );
    assert_eq!(
        RETRY_AFTER_HEADER, "retry-after",
        "429 retry header must stay lowercase retry-after"
    );
}

#[test]
fn envelope_messages_are_exact() {
    assert_eq!(
        PLAN_LIMIT_MESSAGE, "plan limit reached",
        "402 envelope message must match docs/api-errors.md"
    );
    assert_eq!(
        RATE_LIMIT_MESSAGE, "too many requests",
        "429 envelope message must match docs/api-errors.md"
    );
}

#[test]
fn concurrent_429_carries_30s_retry_after() {
    assert_eq!(
        CONCURRENT_RETRY_AFTER_SECS, 30,
        "concurrent 429 retry hint must stay exactly 30s"
    );
    for max_concurrent_streams in [1, 2, 16] {
        let caps = PlanCaps {
            stream_seconds_month: 3600,
            max_concurrent_streams,
        };
        let denial = check_concurrent_with_caps(&caps, caps.max_concurrent_streams)
            .denial()
            .expect("at-cap concurrency must deny");
        assert_eq!(denial.status, 429);
        assert_eq!(denial.retry_after_secs, Some(30));
        let headers = denial.headers();
        let get = |name: &str| {
            headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        };
        assert!(
            get(LIMIT_HEADER).is_some(),
            "{max_concurrent_streams}: 429 must name the limit"
        );
        assert!(
            get(RESET_HEADER).is_some(),
            "{max_concurrent_streams}: 429 must name the reset hint"
        );
        assert_eq!(
            get(RETRY_AFTER_HEADER),
            Some("30"),
            "{max_concurrent_streams}: 429 retry-after header must carry exactly 30"
        );
    }
}

#[test]
fn refusal_body_carries_literal_upgrade_pointer() {
    let denial = nntune_api::plan_limits::check_ingest_write(DAILY_INGEST_LIMIT)
        .denial()
        .expect("at-cap ingest must deny");
    let body = denial.body_json();
    assert!(
        body.contains("\"upgrade_url\":\"/pricing\""),
        "402 body must embed the literal upgrade pointer, got: {body}"
    );
}
