use nntune_stream::probe::valid_probe_id;

const INGEST_PROBE_RS: &str = include_str!("../../ingest/src/probe.rs");
const STREAM_PROBE_RS: &str = include_str!("../src/probe.rs");

const STREAM_SIG: &str = "pub fn valid_probe_id(id: &str) -> bool {";
const INGEST_SIG: &str = "pub fn validate_message_id(id: &str) -> bool {";
const SHARED_RULE_PATH: &str = "segment_identity::valid_segment_id";

fn validator_body<'a>(source: &'a str, file: &str, signature: &str) -> &'a str {
    let start = source.find(signature).unwrap_or_else(|| {
        panic!(
            "{file} must still declare `{signature}`: \
             the probe/ingest message-id agreement moved — \
             update both validators together"
        )
    });
    let rest = &source[start..];
    let end = rest
        .find("\n}\n")
        .unwrap_or_else(|| panic!("{file} validator body must still close its `}}` at column 0"));
    &rest[..end + "\n}".len()]
}

fn agreement_vectors() -> Vec<(String, bool)> {
    let under_cap = format!("{}@{}", "a".repeat(124), "b".repeat(124));
    let at_cap = format!("{}@{}", "a".repeat(124), "b".repeat(125));
    let over_cap = format!("{}@{}", "a".repeat(125), "b".repeat(125));
    let wire_refused = format!("{}@{}", "a".repeat(250), "b".repeat(261));
    let far_over = format!("{}@{}", "a".repeat(250), "b".repeat(262));
    assert_eq!(under_cap.len(), 249, "under-cap control must be 249 B");
    assert_eq!(at_cap.len(), 250, "exactly-at-cap control must be 250 B");
    assert_eq!(over_cap.len(), 251, "over-cap vector must be 251 B");
    assert_eq!(wire_refused.len(), 512, "wire-refused vector must be 512 B");
    assert_eq!(far_over.len(), 513, "far-over vector must be 513 B");
    vec![
        ("seg-one@synthetic.invalid".to_string(), true),
        ("!a@synthetic.invalid".to_string(), true),
        ("~a@synthetic.invalid".to_string(), true),
        (under_cap, true),
        (at_cap, true),
        (String::new(), false),
        (over_cap, false),
        (wire_refused, false),
        (far_over, false),
        ("has space@synthetic.invalid".to_string(), false),
        ("<seg@synthetic.invalid>".to_string(), false),
        ("seg@synthetic.invalid>".to_string(), false),
        (
            "x@y>\r\nAUTHINFO USER attacker\r\nQUIT\r\n<z".to_string(),
            false,
        ),
        ("x@y@z".to_string(), false),
        ("a@@synthetic.invalid".to_string(), false),
        ("x\0@synthetic.invalid".to_string(), false),
        ("x@sy\nthetic.invalid".to_string(), false),
        ("x@sy\rthetic.invalid".to_string(), false),
        ("a\x01b@synthetic.invalid".to_string(), false),
        ("a\x7fb@synthetic.invalid".to_string(), false),
        ("caf\u{e9}@synthetic.invalid".to_string(), false),
        ("@synthetic.invalid".to_string(), false),
        ("local@".to_string(), false),
        ("not-an-id".to_string(), false),
    ]
}

#[test]
fn stream_validator_matches_every_shared_vector() {
    for (id, expected) in agreement_vectors() {
        assert_eq!(
            valid_probe_id(&id),
            expected,
            "valid_probe_id({id:?}) must be {expected}"
        );
    }
}

#[test]
fn ingest_validator_body_matches_stream() {
    let stream_raw = validator_body(STREAM_PROBE_RS, "workers/stream/src/probe.rs", STREAM_SIG);
    let ingest_raw = validator_body(INGEST_PROBE_RS, "workers/ingest/src/probe.rs", INGEST_SIG);
    for (label, body) in [
        ("valid_probe_id", stream_raw),
        ("validate_message_id", ingest_raw),
    ] {
        assert!(
            body.contains(SHARED_RULE_PATH),
            "{label} body must delegate to the shared `{SHARED_RULE_PATH}` rule: \
             a forked local predicate would let the two sides drift \
             while the bodies still match"
        );
    }
    let stream = stream_raw.replace("valid_probe_id", "VALIDATOR");
    let ingest = ingest_raw.replace("validate_message_id", "VALIDATOR");
    assert_eq!(
        stream, ingest,
        "probe/ingest message-id validators drifted: change both \
         `valid_probe_id` (workers/stream/src/probe.rs) and \
         `validate_message_id` (workers/ingest/src/probe.rs) together, \
         then re-run the shared vectors"
    );
}
