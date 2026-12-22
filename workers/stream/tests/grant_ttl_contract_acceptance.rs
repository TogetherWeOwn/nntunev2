use std::path::PathBuf;

use nntune_stream::grant::{self};

const SECRET: &[u8] = b"grant-ttl-contract-secret";
const NOW: u64 = 1_700_000_000;

#[test]
fn issue_at_clamps_a_request_beyond_the_cap() {
    for requested in [grant::MAX_GRANT_TTL + 1, 3_600, 86_400, u64::MAX] {
        let token = grant::issue_at("user-1", "track-9", NOW, requested, SECRET);
        let granted =
            grant::verify(&token, SECRET, NOW).expect("clamped grant must verify at issue time");
        assert_eq!(
            granted.exp_unix,
            NOW + grant::MAX_GRANT_TTL,
            "requested ttl {requested}s must clamp to the cap"
        );
    }
}

#[test]
fn issue_at_saturates_instead_of_overflowing_near_u64_max() {
    let now = u64::MAX - 10;
    let token = grant::issue_at("user-1", "track-9", now, u64::MAX, SECRET);
    let granted = grant::verify(&token, SECRET, now).expect("saturated grant must verify");
    assert_eq!(granted.exp_unix, u64::MAX);
}

#[test]
fn readme_names_the_constants_and_the_rejection_code() {
    let path: PathBuf = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("README.md");
    let readme =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    for needle in ["MAX_GRANT_TTL", "CLOCK_SKEW_SECS", "TtlTooLong"] {
        assert!(readme.contains(needle), "README must document {needle}");
    }
}
