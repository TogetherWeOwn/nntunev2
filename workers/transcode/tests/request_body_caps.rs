use nntune_transcode::contract::{parse_request, ApiFault, MAX_REQUEST_BYTES};

const JOB: &str = "job_0123456789abcdef";
const HEX64: &str = "9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734";
const PREFIX: &str = "ingest-scratch/job_0123456789abcdef/r1/";

fn body_with_user(user_id: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "job_id": JOB,
        "user_id": user_id,
        "idempotency_key": format!("ingest:{user_id}:{}:upload", "a".repeat(64)),
        "input_key": format!("0007-{HEX64}"),
        "source_sha256": HEX64,
        "scratch_prefix": PREFIX,
        "staging_id": HEX64,
    }))
    .expect("request JSON serializes")
}

#[test]
fn oversize_body_rejects_from_length() {
    let mut body = body_with_user("user_01");
    assert!(body.len() < MAX_REQUEST_BYTES);
    let pad = MAX_REQUEST_BYTES - body.len() + 1;
    let big_user = format!("user_01{}", "x".repeat(pad));
    body = body_with_user(&big_user);
    assert!(body.len() > MAX_REQUEST_BYTES);
    assert_eq!(
        parse_request(&body),
        Err(ApiFault::new(413, "payload_too_large"))
    );
}

#[test]
fn exact_cap_body_parses() {
    let base = body_with_user("u");
    let pad = MAX_REQUEST_BYTES - base.len();
    let mut value: serde_json::Value = serde_json::from_slice(&base).unwrap();
    value["padding"] = "x".repeat(pad - 15).into();
    let mut body = serde_json::to_vec(&value).unwrap();
    while body.len() < MAX_REQUEST_BYTES {
        value["padding"] = format!("{}x", value["padding"].as_str().unwrap()).into();
        body = serde_json::to_vec(&value).unwrap();
    }
    assert_eq!(body.len(), MAX_REQUEST_BYTES);
    assert!(parse_request(&body).is_ok());
}

#[test]
fn field_boundaries_reject() {
    let invalid = Err(ApiFault::new(400, "invalid_request"));
    assert_eq!(parse_request(&body_with_user("")), invalid);
    assert!(parse_request(&body_with_user("u")).is_ok());
    assert_eq!(parse_request(&body_with_user(&"u".repeat(129))), invalid);
    assert_eq!(parse_request(&body_with_user("user:01")), invalid);
    assert_eq!(parse_request(&body_with_user("user\0")), invalid);
    assert!(parse_request(&body_with_user(&"u".repeat(128))).is_ok());
    let job_body = |job_id: &str| {
        serde_json::to_vec(&serde_json::json!({
            "job_id": job_id,
            "user_id": "user_01",
            "idempotency_key": "ingest:user_01:abc:upload",
            "input_key": format!("0007-{HEX64}"),
            "source_sha256": HEX64,
            "scratch_prefix": format!("ingest-scratch/{job_id}/r1/"),
            "staging_id": HEX64,
        }))
        .unwrap()
    };
    assert_eq!(parse_request(&job_body("")), invalid);
    assert_eq!(parse_request(&job_body(&"j".repeat(65))), invalid);
    assert_eq!(parse_request(&job_body("job 01")), invalid);
    assert!(parse_request(&job_body(&"j".repeat(64))).is_ok());
    let key_body = |key: &str| {
        serde_json::to_vec(&serde_json::json!({
            "job_id": JOB,
            "user_id": "user_01",
            "idempotency_key": key,
            "input_key": format!("0007-{HEX64}"),
            "source_sha256": HEX64,
            "scratch_prefix": PREFIX,
            "staging_id": HEX64,
        }))
        .unwrap()
    };
    assert_eq!(parse_request(&key_body("")), invalid);
    assert_eq!(
        parse_request(&key_body(&format!("ingest:{}", "k".repeat(762)))),
        invalid
    );
    assert_eq!(parse_request(&key_body("upload:user_01:abc")), invalid);
    assert_eq!(parse_request(&key_body("ingest:user\0:abc")), invalid);
    assert!(parse_request(&key_body(&format!("ingest:{}", "k".repeat(761)))).is_ok());
}
