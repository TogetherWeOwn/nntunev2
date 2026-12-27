use base64::Engine as _;
use hmac::{Hmac, KeyInit, Mac};
use nntune_api::session;
use sha2::Sha256;

const NOW: u64 = 1_700_000_000;
const SECRET: &[u8] = b"synthetic-future-skew-pin-secret-32b!!";

fn base64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn signed_session(created_at: u64, issued_at: u64, expires_at: u64) -> String {
    let payload = serde_json::json!({
        "session_id": "future-skew-fixture",
        "user_id": "user-skew-pin",
        "created_at": created_at,
        "issued_at": issued_at,
        "expires_at": expires_at,
        "rotation_counter": 0
    });
    let encoded = base64url(&serde_json::to_vec(&payload).expect("test fixture"));
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET).expect("test fixture");
    mac.update(encoded.as_bytes());
    format!("{encoded}.{}", base64url(&mac.finalize().into_bytes()))
}

#[test]
fn future_issued_beyond_skew_is_rejected() {
    let token = signed_session(NOW, NOW + 61, NOW + 3600);
    assert_eq!(
        session::verify_session(SECRET, &token, NOW),
        Err(session::SessionError::Invalid),
        "issued_at NOW+61 must be rejected past the 60s skew window"
    );
}

#[test]
fn near_max_clock_arithmetic_does_not_panic() {
    let now = u64::MAX - 10;
    let token = signed_session(u64::MAX - 100, now, u64::MAX - 5);
    let claims = session::verify_session(SECRET, &token, now)
        .expect("near-max in-window token must verify without overflow panic");
    assert_eq!(claims.issued_at, now);
}

#[test]
fn skew_boundary_control_verifies() {
    let token = signed_session(NOW, NOW + 60, NOW + 3600);
    let claims = session::verify_session(SECRET, &token, NOW)
        .expect("issued_at NOW+60 is within the skew window");
    assert_eq!(claims.issued_at, NOW + 60);
    assert_eq!(claims.created_at, NOW);
    assert_eq!(claims.user_id, "user-skew-pin");
}
