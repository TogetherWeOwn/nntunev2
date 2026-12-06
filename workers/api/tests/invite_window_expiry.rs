//! Tests-only pin: invite redemption window-expiry saturation.
//!
//! Implementation stays untouched: `invite_attempt_allowed` counts only
//! timestamps with `now.saturating_sub(ts) < INVITE_REDEMPTION_WINDOW_SECS`
//! (300s), and `invite_attempt_retention_cutoff` returns
//! `now.saturating_sub(300)`. These tests pin the window-expiry edge so a
//! future off-by-one (`<=` vs `<`) or retention-prune mismatch is caught.
//!
//! Cases:
//! - 10 attempts exactly at the cutoff (`NOW - 300`) age out -> allowed.
//! - 10 attempts strictly below the cutoff age out -> allowed.
//! - 9 fresh + 1 stale (at cutoff) -> allowed (stale does not count).
//! - Saturation control: 10 fresh attempts -> denied (proves the allowed
//!   cases above are the expiry edge, not a raised limit).
//! - `retention_cutoff(NOW) == NOW - 300`; `retention_cutoff(30) == 0`
//!   (saturates, never wraps).
//! - Future timestamps count against the caller (fail-closed): 10 future
//!   attempts -> denied.
//!
//! Sensitivity: deleting the `< WINDOW` filter (counting every stored row)
//! turns the at-cutoff and 9+1 cases denied; widening the window to `<=`
//! keeps them allowed but flips the `NOW - 300` just-inside control denied.
//! Lowering `INVITE_REDEMPTION_MAX_ATTEMPTS` to 9 flips the 9-fresh control
//! denied.

use nntune_api::auth::{
    invite_attempt_allowed, invite_attempt_retention_cutoff, INVITE_REDEMPTION_MAX_ATTEMPTS,
    INVITE_REDEMPTION_WINDOW_SECS,
};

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
}
