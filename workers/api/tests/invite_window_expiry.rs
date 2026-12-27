use nntune_api::auth::{invite_attempt_allowed, invite_attempt_retention_cutoff};

const NOW: u64 = 1_700_000_000;

#[test]
fn nine_fresh_plus_one_stale_is_allowed() {
    let cutoff = invite_attempt_retention_cutoff(NOW);
    let mut attempts: Vec<u64> = (0..9).map(|i| NOW - i).collect();
    attempts.push(cutoff);
    assert_eq!(attempts.len(), 10);
    assert!(
        invite_attempt_allowed(&attempts, NOW),
        "9 fresh + 1 stale-at-cutoff must be allowed (stale does not count)"
    );

    attempts[9] = cutoff + 1;
    assert!(
        !invite_attempt_allowed(&attempts, NOW),
        "10 fresh attempts must block the next attempt"
    );
}
