use nntune_logging::{is_build_sha_known, parse_build_sha, BUILD_SHA_UNKNOWN};

const VALID_SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const VALID_SHA_ALL_F: &str = "ffffffffffffffffffffffffffffffffffffffff";

const SHA_39: &str = "0123456789abcdef0123456789abcdef0123456";
const SHA_41: &str = "0123456789abcdef0123456789abcdef012345670";
const SHA_UPPER: &str = "0123456789ABCDEF0123456789ABCDEF01234567";
const SHA_NON_HEX: &str = "0123456789abcdef0123456789abcdef0123456g";

#[test]
fn valid_40_char_lowercase_hex_round_trips() {
    for sha in [VALID_SHA, VALID_SHA_ALL_F] {
        assert_eq!(sha.len(), 40, "fixture must be 40 chars: {sha:?}");
        assert!(is_build_sha_known(sha), "valid SHA must be known: {sha:?}");
        assert_eq!(parse_build_sha(Some(sha)), sha);
        assert!(is_build_sha_known(&parse_build_sha(Some(sha))));
    }
}

#[test]
fn absent_empty_and_malformed_normalize_to_unknown() {
    let cases: &[(Option<&str>, &str)] = &[
        (None, "absent"),
        (Some(""), "empty"),
        (Some(SHA_39), "39-char truncated"),
        (Some(SHA_41), "41-char over-long"),
        (Some(SHA_UPPER), "uppercase hex"),
        (Some(SHA_NON_HEX), "non-hex"),
    ];
    for (raw, label) in cases {
        let normalized = parse_build_sha(*raw);
        assert_eq!(
            normalized, BUILD_SHA_UNKNOWN,
            "{label} candidate must normalize to unknown, got {normalized:?}"
        );
        assert!(
            !is_build_sha_known(&normalized),
            "{label} normalization must not be known"
        );
    }
}

#[test]
fn unknown_sentinel_itself_is_not_known() {
    assert_eq!(BUILD_SHA_UNKNOWN, "unknown");
    assert!(!is_build_sha_known(BUILD_SHA_UNKNOWN));
    assert_eq!(parse_build_sha(Some(BUILD_SHA_UNKNOWN)), BUILD_SHA_UNKNOWN);
}
