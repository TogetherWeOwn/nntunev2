use base64::Engine as _;
use hmac::{Hmac, KeyInit, Mac};
use nntune_api::session::{self, SessionError, SessionKeys};
use sha2::Sha256;

const NOW: u64 = 1_700_000_000;

const SECRET: &[u8] = b"synthetic-lifetime-cap-pin-secret!";

fn base64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn signed_session(created_at: u64, issued_at: u64, expires_at: u64) -> String {
    let payload = serde_json::json!({
        "session_id": "lifetime-cap-fixture",
        "user_id": "user-lifetime-pin",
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
fn token_past_cap_fails_closed_through_session_entry() {
    let keys = SessionKeys::single(SECRET);
    let at_cap = signed_session(NOW, NOW, NOW + 86_400);
    let at_cap_record = session::SessionRecord {
        id: "lifetime-cap-fixture".to_string(),
        user_id: "user-lifetime-pin".to_string(),
        created_at: NOW,
        expires_at: NOW + 86_400,
        rotation_counter: 0,
        revoked: false,
    };
    assert!(
        session::verify_session(SECRET, &at_cap, NOW).is_ok(),
        "independently signed at-cap token must verify"
    );
    assert!(
        session::verify_stored_session(&keys, &at_cap, NOW, &at_cap_record).is_ok(),
        "at-cap token must pass the stored-row check"
    );

    let past_cap = signed_session(NOW, NOW, NOW + 86_401);
    assert_eq!(
        session::verify_session(SECRET, &past_cap, NOW),
        Err(SessionError::Invalid),
        "a token living 86_401s past authentication must fail closed"
    );
    let past_cap_record = session::SessionRecord {
        id: "lifetime-cap-fixture".to_string(),
        user_id: "user-lifetime-pin".to_string(),
        created_at: NOW,
        expires_at: NOW + 86_401,
        rotation_counter: 0,
        revoked: false,
    };
    assert_eq!(
        session::verify_stored_session(&keys, &past_cap, NOW, &past_cap_record),
        Err(SessionError::Invalid),
        "a cap+1 token must fail the stored-row check too"
    );
}

#[test]
fn mint_clamps_over_cap_ttl_to_the_lifetime() {
    let token = session::issue_session(SECRET, "user-1", NOW, 86_400 * 3)
        .expect("over-cap ttl still issues");
    let claims = session::verify_session(SECRET, &token, NOW).expect("clamped token verifies");
    assert_eq!(
        claims.expires_at,
        NOW + 86_400,
        "over-cap mint must clamp expiry to NOW + 86_400"
    );
}
