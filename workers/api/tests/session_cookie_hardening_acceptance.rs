use nntune_api::session;

fn test_secret() -> Vec<u8> {
    b"test-session-secret-that-is-32-bytes!!".to_vec()
}

const NOW: u64 = 1_700_000_000;

fn record_for(secret: &[u8], token: &str) -> session::SessionRecord {
    let claims = session::verify_session(secret, token, NOW).expect("issued token verifies");
    session::SessionRecord {
        id: claims.session_id,
        user_id: claims.user_id,
        created_at: claims.created_at,
        expires_at: claims.expires_at,
        rotation_counter: claims.rotation_counter,
        revoked: false,
    }
}

fn login(secret: &[u8], user_id: &str) -> (String, session::SessionRecord) {
    let token = session::issue_session(secret, user_id, NOW, 3600).expect("login issues a session");
    let record = record_for(secret, &token);
    (token, record)
}

#[test]
fn login_response_cookie_carries_all_pinned_flags() {
    let secret = test_secret();
    let (token, _record) = login(&secret, "user-123");

    assert_eq!(session::COOKIE_NAME, "__Host-nntune-session");

    let header = session::set_cookie_header(&token, 3600);
    assert_eq!(
        header,
        format!(
            "__Host-nntune-session={token}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=3600"
        ),
        "login cookie must carry exactly the pinned flags"
    );
    assert!(
        !header.contains("Domain="),
        "__Host- cookie must never carry Domain=: {header}"
    );
    assert!(
        !header.contains("SameSite=None"),
        "SameSite=None is banned: {header}"
    );
}

#[test]
fn login_response_cookie_max_age_is_bounded() {
    let secret = test_secret();
    let (token, _record) = login(&secret, "user-123");

    for asked in [session::MAX_SESSION_SECS + 1, u64::MAX] {
        let header = session::set_cookie_header(&token, asked);
        assert_eq!(
            header,
            format!(
                "__Host-nntune-session={token}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age={}",
                session::MAX_SESSION_SECS
            ),
            "asked Max-Age={asked} must clamp to the session lifetime cap"
        );
    }

    let header = session::set_cookie_header(&token, 60);
    assert!(
        header.ends_with("Max-Age=60"),
        "in-cap Max-Age passes through: {header}"
    );
}

#[test]
fn logout_everywhere_invalidates_all_sessions_for_the_user() {
    let secret = test_secret();
    let keys = session::SessionKeys::single(&secret);

    let (token_a, record_a) = login(&secret, "user-123");
    let (token_b, record_b) = login(&secret, "user-123");
    let (token_other, record_other) = login(&secret, "user-999");
    assert_ne!(
        record_a.id, record_b.id,
        "each login is a distinct stored session"
    );

    let mut records = vec![record_a, record_b, record_other];
    for (token, record) in [
        (&token_a, &records[0]),
        (&token_b, &records[1]),
        (&token_other, &records[2]),
    ] {
        assert!(
            session::verify_stored_session(&keys, token, NOW + 60, record).is_ok(),
            "session must be valid before logout-everywhere"
        );
    }

    let revoked = session::revoke_all_sessions(&mut records, "user-123");
    assert_eq!(revoked, 2, "both of the user's sessions are revoked");
    assert!(records[0].revoked, "first session row revoked");
    assert!(records[1].revoked, "second session row revoked");
    assert!(!records[2].revoked, "another user's session is untouched");

    for (token, record) in [(&token_a, &records[0]), (&token_b, &records[1])] {
        assert_eq!(
            session::verify_stored_session(&keys, token, NOW + 61, record),
            Err(session::SessionError::Invalid),
            "pre-logout-everywhere cookie must be rejected"
        );
    }
    assert!(
        session::verify_stored_session(&keys, &token_other, NOW + 61, &records[2]).is_ok(),
        "another user's session survives someone else's logout-everywhere"
    );

    assert_eq!(
        session::clear_cookie_header(),
        "__Host-nntune-session=; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=0",
        "logout-everywhere must clear the same __Host- cookie"
    );

    assert_eq!(
        session::revoke_all_sessions(&mut records, "user-123"),
        0,
        "already-revoked rows are not counted twice"
    );

    let (token_fresh, record_fresh) = login(&secret, "user-123");
    assert!(
        session::verify_stored_session(&keys, &token_fresh, NOW + 62, &record_fresh).is_ok(),
        "a fresh login after logout-everywhere must work"
    );
}

#[test]
fn logout_everywhere_with_empty_user_id_revokes_nothing() {
    let secret = test_secret();
    let (_token, record) = login(&secret, "user-123");
    let mut records = vec![record];

    assert_eq!(session::revoke_all_sessions(&mut records, ""), 0);
    assert!(!records[0].revoked, "no row revoked for an empty user id");
    assert_eq!(session::revoke_all_sessions(&mut [], "user-123"), 0);
}
