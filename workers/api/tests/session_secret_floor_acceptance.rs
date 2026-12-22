use nntune_api::session::{self, SessionError, SessionKeys};

const NOW: u64 = 1_700_000_000;
const TTL: u64 = 3600;

fn short_secret() -> Vec<u8> {
    vec![7u8; 31]
}

fn floor_secret() -> Vec<u8> {
    vec![7u8; 32]
}

#[test]
fn thirty_one_byte_secret_fails_issue_closed() {
    let short = short_secret();
    assert_eq!(
        session::issue_session(&short, "user-1", NOW, TTL),
        Err(SessionError::Misconfigured),
        "minting under a 31-byte secret must fail closed, never issue a weak-key token"
    );
}

#[test]
fn thirty_one_byte_secret_fails_verify_closed() {
    let short = short_secret();
    assert_eq!(
        session::verify_session(&short, "x.y", NOW),
        Err(SessionError::Misconfigured),
        "verifying with a 31-byte secret must fail closed before token parsing"
    );
    let floor = floor_secret();
    let token = session::issue_session(&floor, "user-1", NOW, TTL).expect("floor secret issues");
    assert_eq!(
        session::verify_session(&short, &token, NOW + 60),
        Err(SessionError::Misconfigured),
        "a valid token verified under a 31-byte secret must fail closed"
    );
}

#[test]
fn thirty_two_byte_secret_roundtrips() {
    let floor = floor_secret();
    let token = session::issue_session(&floor, "user-1", NOW, TTL).expect("floor secret issues");
    let claims = session::verify_session(&floor, &token, NOW + 60).expect("floor secret verifies");
    assert_eq!(claims.user_id, "user-1");
    let keys = SessionKeys::single(&floor);
    let dual =
        session::verify_session_dual(&keys, &token, NOW + 60).expect("single-key dual verifies");
    assert_eq!(dual, claims);
}
