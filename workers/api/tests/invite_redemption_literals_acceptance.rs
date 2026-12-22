use nntune_api::auth::{
    invite_attempt_retention_cutoff, INVITE_REDEMPTION_MAX_ATTEMPTS, INVITE_REDEMPTION_WINDOW_SECS,
};

const NOW: u64 = 1_700_000_000;

#[test]
fn window_literal_is_300() {
    assert_eq!(
        INVITE_REDEMPTION_WINDOW_SECS, 300,
        "redemption window must stay exactly 300s"
    );
}

#[test]
fn window_value_travels_retention_cutoff_path() {
    assert_eq!(
        invite_attempt_retention_cutoff(NOW),
        NOW - 300,
        "cutoff(NOW) must be NOW - 300 through the public retention path"
    );
    assert_eq!(
        invite_attempt_retention_cutoff(300),
        0,
        "cutoff(300) must saturate exactly at zero"
    );
    assert_eq!(
        invite_attempt_retention_cutoff(30),
        0,
        "cutoff(30) must saturate to 0, never wrap"
    );
}

#[test]
fn max_attempts_literal_is_10() {
    assert_eq!(
        INVITE_REDEMPTION_MAX_ATTEMPTS, 10,
        "max redemption attempts must stay exactly 10"
    );
}
