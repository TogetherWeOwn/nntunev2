use nntune_logging::{
    is_build_sha_known as logging_is_known, parse_build_sha as logging_normalize,
    BUILD_SHA_UNKNOWN as LOGGING_UNKNOWN,
};
use nntune_stream::trace::{
    is_build_sha_known as stream_is_known, normalize_build_sha as stream_normalize,
    BUILD_SHA_UNKNOWN as STREAM_UNKNOWN,
};

const VALID_SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const VALID_SHA_ALL_F: &str = "ffffffffffffffffffffffffffffffffffffffff";
const SHA_41: &str = "0123456789abcdef0123456789abcdef012345670";
const SHA_64: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SHA_UPPER: &str = "0123456789ABCDEF0123456789ABCDEF01234567";
const SHA_NON_HEX: &str = "0123456789abcdef0123456789abcdef0123456g";

#[test]
fn stream_sentinel_is_the_unknown_literal() {
    assert_eq!(
        STREAM_UNKNOWN, "unknown",
        "stream BUILD_SHA_UNKNOWN must stay exactly \"unknown\""
    );
    assert_eq!(
        STREAM_UNKNOWN.as_bytes(),
        b"unknown",
        "stream sentinel must agree byte-for-byte, not just on chars"
    );
}

#[test]
fn sentinels_agree_byte_for_byte() {
    assert_eq!(
        STREAM_UNKNOWN, LOGGING_UNKNOWN,
        "stream and logging sentinels must agree (stream: {STREAM_UNKNOWN:?}, logging: {LOGGING_UNKNOWN:?})"
    );
    assert_eq!(
        STREAM_UNKNOWN.as_bytes(),
        LOGGING_UNKNOWN.as_bytes(),
        "sentinel agreement must hold at the byte level"
    );
}

#[test]
fn valid_sha_passes_through_both_sides() {
    for sha in [VALID_SHA, VALID_SHA_ALL_F] {
        assert_eq!(sha.len(), 40, "fixture must be 40 chars: {sha:?}");
        assert_eq!(
            stream_normalize(Some(sha)),
            sha,
            "stream must pass a valid SHA through unchanged"
        );
        assert_eq!(
            logging_normalize(Some(sha)),
            sha,
            "logging must pass a valid SHA through unchanged"
        );
        assert!(
            stream_is_known(sha),
            "stream must report a valid SHA as known: {sha:?}"
        );
        assert!(
            logging_is_known(sha),
            "logging must report a valid SHA as known: {sha:?}"
        );
    }
}

#[test]
fn garbage_uppercase_and_overlong_map_to_agreed_sentinel() {
    let cases: &[(Option<&str>, &str)] = &[
        (None, "absent"),
        (Some(""), "empty"),
        (Some("unknown"), "sentinel input"),
        (Some("0123456789abcdef"), "16-char truncated"),
        (
            Some("0123456789abcdef0123456789abcdef0123456"),
            "39-char truncated",
        ),
        (Some(SHA_41), "41-char over-long"),
        (Some(SHA_64), "64-hex digest"),
        (Some(SHA_UPPER), "uppercase hex"),
        (Some(SHA_NON_HEX), "non-hex"),
        (Some("Bearer abc123"), "credential-like"),
    ];
    for (raw, label) in cases {
        let stream = stream_normalize(*raw);
        let logging = logging_normalize(*raw);
        assert_eq!(
            stream, STREAM_UNKNOWN,
            "{label} candidate must normalize to the stream sentinel, got {stream:?}"
        );
        assert_eq!(
            logging, LOGGING_UNKNOWN,
            "{label} candidate must normalize to the logging sentinel, got {logging:?}"
        );
        assert_eq!(
            stream, logging,
            "{label} candidate must normalize identically on both sides"
        );
        assert!(
            !stream_is_known(&stream),
            "{label} stream normalization must not be known"
        );
        assert!(
            !logging_is_known(&logging),
            "{label} logging normalization must not be known"
        );
    }
}

#[test]
fn sentinel_itself_is_not_known_on_both_sides() {
    assert!(!stream_is_known(STREAM_UNKNOWN));
    assert!(!logging_is_known(LOGGING_UNKNOWN));
    assert!(!stream_is_known("unknown"));
    assert!(!logging_is_known("unknown"));
    assert_eq!(stream_normalize(Some("unknown")), STREAM_UNKNOWN);
    assert_eq!(logging_normalize(Some("unknown")), LOGGING_UNKNOWN);
}

#[test]
fn invalid_input_is_never_echoed_back() {
    let invalid: &[&str] = &[
        "",
        "0123456789abcdef",
        "0123456789abcdef0123456789abcdef0123456",
        SHA_41,
        SHA_64,
        SHA_UPPER,
        SHA_NON_HEX,
        "Bearer abc123",
        " 0123456789abcdef0123456789abcdef01234567",
        "0123456789abcdef0123456789abcdef01234567 ",
    ];
    for raw in invalid {
        let stream = stream_normalize(Some(*raw));
        let logging = logging_normalize(Some(*raw));
        assert_eq!(stream, STREAM_UNKNOWN);
        assert_eq!(logging, LOGGING_UNKNOWN);
        assert_ne!(
            stream, *raw,
            "stream must never echo invalid input back: {raw:?}"
        );
        assert_ne!(
            logging, *raw,
            "logging must never echo invalid input back: {raw:?}"
        );
        assert!(
            !stream_is_known(raw),
            "stream must not report invalid input as known: {raw:?}"
        );
        assert!(
            !logging_is_known(raw),
            "logging must not report invalid input as known: {raw:?}"
        );
    }
}
