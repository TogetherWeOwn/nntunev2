use std::path::PathBuf;

use nntune_stream::grant::{self, GrantError};

const SECRET: &[u8] = b"grant-ttl-acceptance-secret";
const NOW: u64 = 1_700_000_000;
const MAX_GRANT_TTL_SECS: u64 = 900;
const CLOCK_SKEW_SECS: u64 = 60;

fn assert_distinct_ttl_rejection(result: Result<grant::Grant, GrantError>, case: &str) {
    assert!(result.is_err(), "{case}: over-cap grant must be rejected");
    assert_ne!(result, Err(GrantError::Expired), "{case}");
    assert_ne!(result, Err(GrantError::BadSignature), "{case}");
    assert_ne!(result, Err(GrantError::Malformed), "{case}");
}

fn token_exp(exp_unix: u64) -> String {
    grant::issue("user-1", "track-9", exp_unix, SECRET)
}

#[test]
fn at_cap_grant_is_accepted() {
    let token = token_exp(NOW + MAX_GRANT_TTL_SECS);
    let granted = grant::verify(&token, SECRET, NOW).expect("exp - now == cap must verify");
    assert_eq!(granted.user_id, "user-1");
    assert_eq!(granted.track_id, "track-9");
    assert_eq!(granted.exp_unix, NOW + MAX_GRANT_TTL_SECS);
}

#[test]
fn grant_within_clock_skew_over_cap_is_accepted() {
    for over in [1, 30, CLOCK_SKEW_SECS] {
        let token = token_exp(NOW + MAX_GRANT_TTL_SECS + over);
        assert!(
            grant::verify(&token, SECRET, NOW).is_ok(),
            "cap + {over}s skew must verify"
        );
    }
}

#[test]
fn cap_is_measured_from_verify_time_not_absolute_expiry() {
    let token = token_exp(NOW + MAX_GRANT_TTL_SECS);
    assert!(grant::verify(&token, SECRET, NOW).is_ok());
    assert_distinct_ttl_rejection(
        grant::verify(&token, SECRET, NOW - 3_600),
        "verifier clock one hour behind",
    );
}

#[test]
fn near_u64_max_clock_within_cap_is_accepted_without_overflow() {
    let now = u64::MAX - 10;
    let token = token_exp(u64::MAX);
    let granted = grant::verify(&token, SECRET, now).expect("exp - now == 10s must verify");
    assert_eq!(granted.exp_unix, u64::MAX);
}

#[test]
fn expired_stays_expired_at_and_after_exp() {
    let token = token_exp(NOW + MAX_GRANT_TTL_SECS);
    assert_eq!(
        grant::verify(&token, SECRET, NOW + MAX_GRANT_TTL_SECS),
        Err(GrantError::Expired),
        "now == exp is expired"
    );
    assert_eq!(
        grant::verify(&token, SECRET, NOW + MAX_GRANT_TTL_SECS + 1),
        Err(GrantError::Expired),
        "now > exp is expired"
    );
    let token = token_exp(u64::MAX - 5);
    assert_eq!(
        grant::verify(&token, SECRET, u64::MAX),
        Err(GrantError::Expired),
        "expired near u64::MAX stays expired"
    );
}

#[test]
fn tampered_over_cap_token_is_bad_signature_not_a_ttl_rejection() {
    let token = token_exp(NOW + 86_400);
    let dot = token.find('.').unwrap();
    let mut bytes = token.into_bytes();
    bytes[dot + 1] = if bytes[dot + 1] == b'A' { b'B' } else { b'A' };
    let tampered = String::from_utf8(bytes).unwrap();
    assert_eq!(
        grant::verify(&tampered, SECRET, NOW),
        Err(GrantError::BadSignature)
    );
}

fn stream_readme() -> String {
    let path: PathBuf = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("README.md");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn readme_documents_the_cap_skew_and_rejection() {
    let readme = stream_readme();
    assert!(
        readme.contains("MAX_GRANT_TTL"),
        "README must name the MAX_GRANT_TTL cap"
    );
    assert!(
        readme.contains("15 min") || readme.contains("900"),
        "README must state the cap value (15 min / 900s)"
    );
    let lower = readme.to_ascii_lowercase();
    assert!(
        lower.contains("skew") && readme.contains("60"),
        "README must state the tolerated clock skew (60s)"
    );
    assert!(
        lower.contains("reject") || lower.contains("clamp"),
        "README must say what happens beyond the cap (rejected/clamped)"
    );
}
