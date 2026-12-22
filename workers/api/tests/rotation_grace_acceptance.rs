use nntune_api::{session, vault};

const NOW: u64 = 1_700_000_000;
const DRILL_USER: &str = "rotation-drill-user";
const DRILL_PLAINTEXT: &[u8] = b"synthetic-credential-payload";

const KEK_V1: [u8; 32] = [0xA1; 32];
const KEK_V2: [u8; 32] = [0xB2; 32];
const KEK_WRONG: [u8; 32] = [0xC3; 32];

const PRIMARY_SECRET: &[u8] = b"synthetic-primary-secret-32-bytes!!";
const PREVIOUS_SECRET: &[u8] = b"synthetic-previous-secret-32-bytes!";

#[test]
fn kek_grace_window_old_reads_succeed_until_retire() {
    let v1_blob =
        vault::encrypt_vault(&KEK_V1, 1, DRILL_USER, DRILL_PLAINTEXT).expect("encrypt under v1");
    assert_eq!(v1_blob.kek_version, 1);
    let recovered = vault::decrypt_vault(&KEK_V1, DRILL_USER, &v1_blob).expect("v1 reads v1");
    assert_eq!(recovered, DRILL_PLAINTEXT);

    let v2_blob =
        vault::encrypt_vault(&KEK_V2, 2, DRILL_USER, DRILL_PLAINTEXT).expect("encrypt under v2");
    assert_eq!(v2_blob.kek_version, 2);
    let post_flip_read =
        vault::decrypt_vault(&KEK_V2, DRILL_USER, &v2_blob).expect("v2 reads post-flip writes");
    assert_eq!(post_flip_read, DRILL_PLAINTEXT);
    let grace_read =
        vault::decrypt_vault(&KEK_V1, DRILL_USER, &v1_blob).expect("old KEK reads during grace");
    assert_eq!(grace_read, DRILL_PLAINTEXT);

    let rewrapped =
        vault::rewrap_dek(&KEK_V1, &KEK_V2, 2, DRILL_USER, &v1_blob).expect("re-wrap v1 -> v2");
    assert_eq!(rewrapped.kek_version, 2);
    assert_eq!(
        rewrapped.payload_b64url, v1_blob.payload_b64url,
        "re-wrap must not touch the payload ciphertext"
    );
    assert_eq!(
        rewrapped.payload_nonce_b64url, v1_blob.payload_nonce_b64url,
        "re-wrap must not touch the payload nonce"
    );
    let migrated =
        vault::decrypt_vault(&KEK_V2, DRILL_USER, &rewrapped).expect("v2 reads rewrapped row");
    assert_eq!(migrated, DRILL_PLAINTEXT);

    for err in [
        vault::decrypt_vault(&KEK_V2, DRILL_USER, &v1_blob).unwrap_err(),
        vault::decrypt_vault(&KEK_V1, DRILL_USER, &rewrapped).unwrap_err(),
        vault::decrypt_vault(&KEK_WRONG, DRILL_USER, &v1_blob).unwrap_err(),
        vault::decrypt_vault(&KEK_WRONG, DRILL_USER, &rewrapped).unwrap_err(),
    ] {
        assert_eq!(
            err.to_string(),
            "vault unavailable",
            "wrong-version reads must fail generically"
        );
    }

    let mut skewed = v1_blob.clone();
    skewed.kek_version = 2;
    let skew_err = vault::decrypt_vault(&KEK_V1, DRILL_USER, &skewed).unwrap_err();
    assert_eq!(
        skew_err.to_string(),
        "vault unavailable",
        "same-key version skew must fail generically"
    );
}

#[test]
fn session_rotation_window_end_old_tokens_already_dead() {
    let old_token =
        session::issue_session(PREVIOUS_SECRET, DRILL_USER, NOW, 3600).expect("issue pre-cutover");
    let window = session::SessionKeys::rotation(PRIMARY_SECRET, PREVIOUS_SECRET);
    let claims = session::verify_session_dual(&window, &old_token, NOW + 60)
        .expect("pre-cutover cookie authenticates during the window");
    let row = session::SessionRecord {
        id: claims.session_id.clone(),
        user_id: claims.user_id.clone(),
        created_at: claims.created_at,
        expires_at: claims.expires_at,
        rotation_counter: claims.rotation_counter,
        revoked: false,
    };
    session::verify_stored_session(&window, &old_token, NOW + 60, &row)
        .expect("row check passes during the window");
    assert_eq!(claims.rotation_counter, 0);

    let single = session::SessionKeys::single(PRIMARY_SECRET);
    let rejection = session::verify_session_dual(&single, &old_token, NOW + 60).unwrap_err();
    assert_eq!(
        rejection.to_string(),
        "invalid session",
        "pre-cutover token must depend on the previous key"
    );

    let new_token =
        session::issue_session(PRIMARY_SECRET, DRILL_USER, NOW, 3600).expect("issue under primary");
    session::verify_session_dual(&single, &new_token, NOW + 60)
        .expect("primary-signed token verifies while the window is open");

    let after_window = NOW + session::MAX_SESSION_SECS + session::CLOCK_SKEW_SECS + 1;
    for err in [
        session::verify_session_dual(&window, &old_token, after_window).unwrap_err(),
        session::verify_stored_session(&window, &old_token, after_window, &row).unwrap_err(),
        session::verify_stored_session(&single, &old_token, after_window, &row).unwrap_err(),
        session::verify_session_dual(&single, &new_token, after_window).unwrap_err(),
    ] {
        assert_eq!(
            err.to_string(),
            "invalid session",
            "post-window failures must stay generic"
        );
    }
}
