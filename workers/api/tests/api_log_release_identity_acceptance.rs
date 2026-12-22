use std::collections::BTreeSet;

const VALID_SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const TRACE_ID: &str = "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c";
const TS_MILLIS: u64 = 1_700_000_000_000;
const ENVELOPE_KEYS: &[&str] = &["ts", "level", "worker", "trace_id", "event", "fields"];

fn rendered(
    level: nntune_logging::Level,
    event: &str,
    fields: serde_json::Value,
) -> serde_json::Value {
    let field_map = nntune_logging::fields_from_json(fields)
        .expect("site-shaped fields with release must pass the shared validator");
    let record = nntune_logging::LogRecord::new(
        nntune_logging::Worker::Api,
        level,
        TRACE_ID,
        event,
        field_map,
        TS_MILLIS,
    )
    .expect("site-shaped record with release must construct");
    serde_json::from_str(&record.to_json_line()).expect("rendered line must be one JSON object")
}

fn assert_envelope_and_release(record: &serde_json::Value, event: &str, identity: &str) {
    let object = record.as_object().expect("record must be an object");
    let actual: BTreeSet<&str> = object.keys().map(String::as_str).collect();
    let expected: BTreeSet<&str> = ENVELOPE_KEYS.iter().copied().collect();
    assert_eq!(
        actual, expected,
        "exactly the six envelope keys, no seventh key for release"
    );
    assert_eq!(object["worker"], "api");
    assert_eq!(object["event"], event);
    assert_eq!(
        object["trace_id"], TRACE_ID,
        "trace behavior is preserved alongside release"
    );
    assert_eq!(object["fields"]["build_sha"], identity);
    assert_eq!(
        object["fields"]["release"], object["fields"]["build_sha"],
        "fields.release must equal fields.build_sha on {event}"
    );
    assert_eq!(object["fields"]["release"], identity);
}

#[test]
fn normalization_pairs_release_and_build_sha_for_every_candidate() {
    let valid = nntune_logging::parse_build_sha(Some(VALID_SHA));
    assert_eq!(valid, VALID_SHA);
    assert!(nntune_logging::is_build_sha_known(&valid));

    let oversize = "a".repeat(100);
    let invalid: &[(Option<&str>, &str)] = &[
        (None, "absent"),
        (Some(""), "empty"),
        (
            Some("0123456789abcdef0123456789abcdef0123456"),
            "39-char truncated",
        ),
        (
            Some("0123456789abcdef0123456789abcdef012345670"),
            "41-char over-long",
        ),
        (Some(oversize.as_str()), "100-char oversize"),
        (
            Some("0123456789ABCDEF0123456789ABCDEF01234567"),
            "uppercase hex",
        ),
        (Some("0123456789abcdef0123456789abcdef0123456g"), "non-hex"),
        (
            Some(" 0123456789abcdef0123456789abcdef01234567"),
            "whitespace-padded",
        ),
        (
            Some(nntune_logging::BUILD_SHA_UNKNOWN),
            "unknown sentinel itself",
        ),
    ];
    for (raw, label) in invalid {
        let normalized = nntune_logging::parse_build_sha(*raw);
        assert_eq!(
            normalized,
            nntune_logging::BUILD_SHA_UNKNOWN,
            "{label} candidate must normalize to unknown, got {normalized:?}"
        );
        assert!(
            !nntune_logging::is_build_sha_known(&normalized),
            "{label} normalization must not be known"
        );
        let record = rendered(
            nntune_logging::Level::Info,
            "api.request.served",
            serde_json::json!({
                "route": "GET /healthz",
                "status_code": 200,
                "duration_ms": 1,
                "build_sha": normalized,
                "release": normalized,
            }),
        );
        assert_envelope_and_release(
            &record,
            "api.request.served",
            nntune_logging::BUILD_SHA_UNKNOWN,
        );
        if let Some(candidate) = raw {
            if *candidate != nntune_logging::BUILD_SHA_UNKNOWN {
                assert_ne!(
                    record["fields"]["release"], *candidate,
                    "{label} candidate must never be echoed as release"
                );
                assert_ne!(
                    record["fields"]["build_sha"], *candidate,
                    "{label} candidate must never be echoed as build_sha"
                );
            }
        }
    }
}
