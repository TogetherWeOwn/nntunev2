use nntune_api::session::{
    self, SessionError, SessionKeys, SessionRecord, PRIVILEGE_REAUTH_WINDOW_SECS,
    REAUTH_REQUIRED_CODE,
};

const NOW: u64 = 1_700_000_000;
const SECRET: &[u8] = b"synthetic-session-secret-at-least-32-bytes";
const USER: &str = "user-acceptance";

fn keys() -> SessionKeys<'static> {
    SessionKeys::single(SECRET)
}

fn record_for(claims: &session::SessionClaims) -> SessionRecord {
    SessionRecord {
        id: claims.session_id.clone(),
        user_id: claims.user_id.clone(),
        created_at: claims.created_at,
        expires_at: claims.expires_at,
        rotation_counter: claims.rotation_counter,
        revoked: false,
    }
}

fn active_session() -> (String, SessionRecord) {
    let token = session::issue_session(SECRET, USER, NOW, 3600).expect("issue");
    let claims = session::verify_session(SECRET, &token, NOW).expect("verify");
    let row = record_for(&claims);
    (token, row)
}

#[test]
fn freshness_window_and_reauth_code_are_the_documented_constants() {
    assert_eq!(PRIVILEGE_REAUTH_WINDOW_SECS, 600, "10-minute window");
    assert_eq!(REAUTH_REQUIRED_CODE, "reauth_required");
    assert_eq!(SessionError::ReauthRequired.code(), REAUTH_REQUIRED_CODE);
    assert_eq!(SessionError::ReauthRequired.http_status(), 401);
    assert_eq!(SessionError::Invalid.http_status(), 401);
    assert_ne!(
        SessionError::Invalid.code(),
        REAUTH_REQUIRED_CODE,
        "a dead session must not be reported as merely stale"
    );
    assert_ne!(SessionError::ReauthRequired, SessionError::Invalid);
}

#[test]
fn stale_session_rejected_with_reauth_code_while_ordinary_auth_still_passes() {
    let (token, row) = active_session();
    let stale_at = NOW + PRIVILEGE_REAUTH_WINDOW_SECS + 1;
    assert!(
        session::verify_stored_session(&keys(), &token, stale_at, &row).is_ok(),
        "freshness is a privilege gate, not a second session expiry"
    );
    let err = session::require_fresh_session(&keys(), &token, stale_at, &row)
        .expect_err("stale authentication must not authorize a privilege change");
    assert_eq!(err, SessionError::ReauthRequired);
    assert_eq!(err.code(), "reauth_required");
    assert_eq!(err.http_status(), 401);
}

#[test]
fn refresh_rotation_does_not_restore_freshness() {
    let (token, _row) = active_session();
    let rotated_at = NOW + PRIVILEGE_REAUTH_WINDOW_SECS + 300;
    let rotated =
        session::rotate_session(&keys(), &token, rotated_at, 3600).expect("rotate stale session");
    let claims = session::verify_session(SECRET, &rotated, rotated_at).expect("rotated verifies");
    assert_eq!(claims.created_at, NOW, "rotation preserves auth time");
    assert_eq!(claims.issued_at, rotated_at);
    let row = record_for(&claims);
    assert_eq!(
        session::require_fresh_session(&keys(), &rotated, rotated_at + 1, &row),
        Err(SessionError::ReauthRequired),
        "issued 1s ago but authenticated outside the window: must re-auth"
    );
}

#[test]
fn invalid_sessions_never_receive_the_reauth_code() {
    let (token, row) = active_session();
    let stale_at = NOW + PRIVILEGE_REAUTH_WINDOW_SECS + 1;
    let mut tampered = token.clone();
    tampered.push('A');
    assert_eq!(
        session::require_fresh_session(&keys(), &tampered, stale_at, &row),
        Err(SessionError::Invalid)
    );
    let revoked = SessionRecord {
        revoked: true,
        ..row.clone()
    };
    assert_eq!(
        session::require_fresh_session(&keys(), &token, stale_at, &revoked),
        Err(SessionError::Invalid)
    );
    let foreign = SessionRecord {
        id: "other-session".into(),
        ..row.clone()
    };
    assert_eq!(
        session::require_fresh_session(&keys(), &token, stale_at, &foreign),
        Err(SessionError::Invalid)
    );
    assert_eq!(
        session::require_fresh_session(&keys(), &token, NOW + 3600, &row),
        Err(SessionError::Invalid)
    );
    assert_eq!(
        session::require_fresh_session(&SessionKeys::single(b"short"), &token, NOW, &row),
        Err(SessionError::Invalid)
    );
}

#[test]
fn reauth_mints_new_session_id_and_resets_freshness() {
    let (old_token, old_row) = active_session();
    let reauth_at = NOW + 1200;
    assert_eq!(
        session::require_fresh_session(&keys(), &old_token, reauth_at, &old_row),
        Err(SessionError::ReauthRequired),
        "precondition: the old session is stale"
    );
    let reauthed =
        session::reauthenticate_session(&keys(), &old_token, reauth_at, &old_row, USER, 3600)
            .expect("re-authentication of a valid session mints a replacement");

    assert_eq!(reauthed.revoked_session_id, old_row.id);
    assert_eq!(reauthed.revoked_user_id, USER);
    assert_eq!(
        reauthed.revoked_rotation_counter,
        u64::from(old_row.rotation_counter)
    );

    let claims =
        session::verify_session(SECRET, &reauthed.token, reauth_at).expect("new token verifies");
    assert_ne!(claims.session_id, old_row.id, "a NEW session id is minted");
    assert_eq!(claims.user_id, USER);
    assert_eq!(claims.created_at, reauth_at, "freshness resets at re-auth");
    assert_eq!(claims.issued_at, reauth_at);
    assert_eq!(claims.rotation_counter, 0);
    assert_eq!(claims.expires_at, reauth_at + 3600);

    assert_eq!(reauthed.new_record.id, claims.session_id);
    assert_eq!(reauthed.new_record.user_id, USER);
    assert_eq!(reauthed.new_record.created_at, reauth_at);
    assert_eq!(reauthed.new_record.expires_at, claims.expires_at);
    assert_eq!(reauthed.new_record.rotation_counter, 0);
    assert!(!reauthed.new_record.revoked);

    assert!(session::require_fresh_session(
        &keys(),
        &reauthed.token,
        reauth_at,
        &reauthed.new_record
    )
    .is_ok());
    assert!(session::require_fresh_session(
        &keys(),
        &reauthed.token,
        reauth_at + PRIVILEGE_REAUTH_WINDOW_SECS,
        &reauthed.new_record
    )
    .is_ok());
    assert_eq!(
        session::require_fresh_session(
            &keys(),
            &reauthed.token,
            reauth_at + PRIVILEGE_REAUTH_WINDOW_SECS + 1,
            &reauthed.new_record
        ),
        Err(SessionError::ReauthRequired)
    );
}

#[test]
fn reauth_revokes_only_the_old_session_not_the_users_others() {
    let (old_token, old_row) = active_session();
    let (sibling_token, sibling_row) = active_session();
    assert_ne!(sibling_row.id, old_row.id);

    let reauth_at = NOW + 1200;
    let reauthed =
        session::reauthenticate_session(&keys(), &old_token, reauth_at, &old_row, USER, 3600)
            .expect("re-auth");
    assert_ne!(
        reauthed.revoked_session_id, sibling_row.id,
        "single-session revoke: the sibling is never slated"
    );
    assert_eq!(reauthed.revoked_user_id, USER);

    let revoked_old = SessionRecord {
        revoked: true,
        ..old_row.clone()
    };
    assert_eq!(
        session::verify_stored_session(&keys(), &old_token, reauth_at, &revoked_old),
        Err(SessionError::Invalid),
        "the old id is dead after re-auth"
    );
    assert_eq!(
        session::require_fresh_session(&keys(), &old_token, reauth_at, &revoked_old),
        Err(SessionError::Invalid),
        "a revoked old id is Invalid at the gate, not re-auth-able"
    );
    assert!(
        session::verify_stored_session(&keys(), &sibling_token, reauth_at, &sibling_row).is_ok(),
        "the user's other session must survive a privilege re-auth"
    );
    assert!(session::verify_stored_session(
        &keys(),
        &reauthed.token,
        reauth_at,
        &reauthed.new_record
    )
    .is_ok());
}

#[test]
fn reauth_rejects_invalid_revoked_or_expired_old_sessions() {
    let (token, row) = active_session();
    let revoked = SessionRecord {
        revoked: true,
        ..row.clone()
    };
    assert_eq!(
        session::reauthenticate_session(&keys(), &token, NOW + 60, &revoked, USER, 3600)
            .unwrap_err(),
        SessionError::Invalid
    );
    let mut tampered = token.clone();
    tampered.push('A');
    assert_eq!(
        session::reauthenticate_session(&keys(), &tampered, NOW + 60, &row, USER, 3600)
            .unwrap_err(),
        SessionError::Invalid
    );
    let foreign = SessionRecord {
        user_id: "other-user".into(),
        ..row.clone()
    };
    assert_eq!(
        session::reauthenticate_session(&keys(), &token, NOW + 60, &foreign, USER, 3600)
            .unwrap_err(),
        SessionError::Invalid
    );
    assert_eq!(
        session::reauthenticate_session(&keys(), &token, NOW + 3600, &row, USER, 3600).unwrap_err(),
        SessionError::Invalid
    );
    assert_eq!(
        session::reauthenticate_session(
            &SessionKeys::single(b"short"),
            &token,
            NOW + 60,
            &row,
            USER,
            3600
        )
        .unwrap_err(),
        SessionError::Invalid
    );
}

#[test]
fn reauth_revocation_claim_is_conditional_update_requiring_one_row_before_insert() {
    let (old_token, old_row) = active_session();
    let reauth_at = NOW + 1200;
    let reauthed =
        session::reauthenticate_session(&keys(), &old_token, reauth_at, &old_row, USER, 3600)
            .expect("re-auth");
    assert_eq!(reauthed.revoked_session_id, old_row.id);
    assert_eq!(reauthed.revoked_user_id, old_row.user_id);
    assert_eq!(
        reauthed.revoked_rotation_counter,
        u64::from(old_row.rotation_counter)
    );
    let claim = reauthed.revocation_claim();
    assert!(
        claim
            .statement()
            .contains("id = $1 AND user_id = $2 AND rotation_counter = $3 AND revoked = FALSE"),
        "reauth revoke must be conditional on id, user_id, counter, revoked: {}",
        claim.statement()
    );
    assert_eq!(
        claim.params(),
        vec![
            reauthed.revoked_session_id.as_str(),
            reauthed.revoked_user_id.as_str()
        ],
        "claim must bind the verified old id then user_id"
    );
    assert_eq!(
        claim.rotation_counter(),
        Some(u64::from(old_row.rotation_counter)),
        "claim must bind the verified old rotation counter"
    );
}

#[test]
fn reauth_mints_under_primary_secret_in_rotation_window() {
    let primary: &[u8] = b"primary-secret-00000000000000000000";
    let previous: &[u8] = b"previous-secret-0000000000000000000";
    let window = SessionKeys::rotation(primary, previous);
    let old_token = session::issue_session(previous, USER, NOW, 3600).expect("issue");
    let old_claims = session::verify_session_dual(&window, &old_token, NOW).expect("dual verifies");
    let old_row = record_for(&old_claims);

    let reauthed =
        session::reauthenticate_session(&window, &old_token, NOW + 1200, &old_row, USER, 3600)
            .expect("re-auth in rotation window");
    assert!(
        session::verify_session(primary, &reauthed.token, NOW + 1200).is_ok(),
        "replacement must verify under the primary alone"
    );
    assert!(
        session::verify_session(previous, &reauthed.token, NOW + 1200).is_err(),
        "replacement must never be minted under the previous secret"
    );
    assert_ne!(reauthed.new_record.id, old_row.id);
    assert_eq!(reauthed.revoked_session_id, old_row.id);
}

#[test]
fn readme_documents_freshness_window_and_reauth_code() {
    let readme = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md"))
        .expect("workers/api/README.md must exist");
    let lower = readme.to_ascii_lowercase();
    assert!(
        lower.contains("freshness"),
        "README must describe the privilege freshness window"
    );
    assert!(
        readme.contains(&PRIVILEGE_REAUTH_WINDOW_SECS.to_string()),
        "README must state the window value ({PRIVILEGE_REAUTH_WINDOW_SECS} seconds)"
    );
    assert!(
        readme.contains(REAUTH_REQUIRED_CODE),
        "README must document the {REAUTH_REQUIRED_CODE} error code"
    );
}
