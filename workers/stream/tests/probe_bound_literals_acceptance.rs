use nntune_stream::probe::{parse_request, ProbeError, MAX_PROBE_BODY_BYTES, MAX_PROBE_SEGMENTS};

fn body(user: &str, ids: &[String]) -> Vec<u8> {
    serde_json::json!({
        "job_id": "job_01",
        "user_id": user,
        "idempotency_key": "idem_01",
        "batch_index": 0,
        "segment_ids": ids,
    })
    .to_string()
    .into_bytes()
}

#[test]
fn probe_body_one_byte_over_cap_is_refused() {
    let at_cap = vec![b' '; MAX_PROBE_BODY_BYTES];
    assert_eq!(at_cap.len(), 1_048_576);
    assert!(matches!(
        parse_request(&at_cap, "user_01"),
        Err(ProbeError::BadRequest(_))
    ));

    let over_cap = vec![b' '; MAX_PROBE_BODY_BYTES + 1];
    assert_eq!(
        parse_request(&over_cap, "user_01"),
        Err(ProbeError::TooLarge)
    );
}

#[test]
fn probe_segment_count_one_over_cap_is_refused() {
    let id = "a@b.invalid".to_string();
    let at_cap = vec![id.clone(); MAX_PROBE_SEGMENTS];
    assert!(parse_request(&body("user_01", &at_cap), "user_01").is_ok());

    let over_cap = vec![id; MAX_PROBE_SEGMENTS + 1];
    assert!(matches!(
        parse_request(&body("user_01", &over_cap), "user_01"),
        Err(ProbeError::BadRequest(_))
    ));
}
