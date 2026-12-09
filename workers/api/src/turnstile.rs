//! Cloudflare Turnstile: the bot challenge at sign-in and at play start.
//!
//! Two admin switches (`turnstile_signin_enabled`, `turnstile_play_enabled`,
//! default off) gate it, and the Worker is inert until the
//! `TURNSTILE_SECRET_KEY` secret and `TURNSTILE_SITE_KEY` var are set.
//! Service accounts (bearer keys) never reach these gates.
//!
//! A play-start challenge is not asked for on every track. A solved token
//! earns a stateless *pass*: an HMAC over the account and the time it was
//! earned. The pass keeps tracks starting for [`PASS_SOFT_SECS`]; a hidden
//! page (locked phone, background tab) cannot solve a widget, so it may
//! keep going on an older pass up to [`PASS_HARD_SECS`] and the player
//! solves the next challenge as soon as the page is visible again.

use std::future::Future;
use std::pin::Pin;

use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha2::Sha256;

use crate::b64;

type HmacSha256 = Hmac<Sha256>;

/// A pass keeps tracks starting this long after the challenge it came from.
pub const PASS_SOFT_SECS: u64 = 20 * 60;
/// A hidden page may keep using an expired pass this long.
pub const PASS_HARD_SECS: u64 = 3 * 60 * 60;
/// The player is asked to solve a new challenge once a pass is this old.
const PASS_DUE_SECS: u64 = PASS_SOFT_SECS / 2;

pub const ACTION_SIGNIN: &str = "signin";
pub const ACTION_PLAY: &str = "play";

/// The provisioned Turnstile widget: its public site key and the verifier.
pub struct Turnstile {
    pub site_key: String,
    pub verifier: Box<dyn Verifier>,
}

/// Checks one token with Cloudflare. `Err` is a transport failure, which
/// the caller treats as a failed challenge (fail closed).
pub trait Verifier {
    fn verify<'a>(
        &'a self,
        token: &'a str,
        remote_ip: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ()>> + 'a>>;
}

#[derive(Deserialize)]
struct Siteverify {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    action: Option<String>,
    #[serde(default, rename = "error-codes")]
    error_codes: Vec<String>,
}

/// What a `siteverify` reply says about a token.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Accepted,
    Refused,
    /// Cloudflare rejected our secret, not the token. Refusing every token
    /// would lock every member and the owner out of sign-in, so the caller
    /// lets the request through.
    SecretRejected,
}

/// Judge a `siteverify` reply body for `action`. Turnstile's own widget
/// settings already pin the hostname. A reply that names an action must name
/// this one, so a sign-in token cannot start a play; the documented test keys
/// reply with no action.
pub fn judge(reply: &str, action: &str) -> Verdict {
    let Ok(reply) = serde_json::from_str::<Siteverify>(reply) else {
        return Verdict::Refused;
    };
    if reply
        .error_codes
        .iter()
        .any(|code| code == "invalid-input-secret" || code == "missing-input-secret")
    {
        return Verdict::SecretRejected;
    }
    let action_ok = reply
        .action
        .as_deref()
        .is_none_or(|got| got.is_empty() || got == action);
    if reply.success && action_ok {
        Verdict::Accepted
    } else {
        Verdict::Refused
    }
}

fn pass_mac(secret: &[u8], user_id: &str, issued_at: u64) -> Option<HmacSha256> {
    let mut mac = HmacSha256::new_from_slice(secret).ok()?;
    mac.update(b"turnstile-pass|");
    mac.update(user_id.as_bytes());
    mac.update(b"|");
    mac.update(&issued_at.to_be_bytes());
    Some(mac)
}

/// A pass for `user_id`, earned at `now`: `<issued_at>.<tag>`.
pub fn mint_pass(secret: &[u8], user_id: &str, now: u64) -> Option<String> {
    let tag = pass_mac(secret, user_id, now)?.finalize().into_bytes();
    Some(format!("{now}.{}", b64::encode(&tag)))
}

/// Seconds since the pass was earned, when it is this account's own.
pub fn pass_age(secret: &[u8], user_id: &str, pass: &str, now: u64) -> Option<u64> {
    let (issued, tag) = pass.split_once('.')?;
    let issued_at: u64 = issued.parse().ok()?;
    let tag = b64::decode(tag).ok()?;
    pass_mac(secret, user_id, issued_at)?
        .verify_slice(&tag)
        .ok()?;
    now.checked_sub(issued_at)
}

/// What a play start owes the challenge.
#[derive(Debug, PartialEq, Eq)]
pub enum PlayGate {
    /// Start the play. `due` asks the player to solve a new challenge soon.
    Allow { due: bool },
    /// No token and no usable pass: refuse until a challenge is solved.
    Require,
}

/// The play-start rule for a request that carries no fresh, valid token.
pub fn play_gate(pass_age: Option<u64>, page_hidden: bool) -> PlayGate {
    match pass_age {
        Some(age) if age <= PASS_SOFT_SECS => PlayGate::Allow {
            due: age >= PASS_DUE_SECS,
        },
        Some(age) if age <= PASS_HARD_SECS && page_hidden => PlayGate::Allow { due: true },
        _ => PlayGate::Require,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn siteverify_reply_must_succeed_for_this_action() {
        let play = |reply: &str| judge(reply, ACTION_PLAY);
        assert_eq!(play(r#"{"success":true}"#), Verdict::Accepted);
        assert_eq!(play(r#"{"success":true,"action":""}"#), Verdict::Accepted);
        assert_eq!(
            play(r#"{"success":true,"action":"play"}"#),
            Verdict::Accepted
        );
        assert_eq!(
            play(r#"{"success":true,"action":"signin"}"#),
            Verdict::Refused
        );
        assert_eq!(play(r#"{"success":false}"#), Verdict::Refused);
        assert_eq!(play("{}"), Verdict::Refused);
        assert_eq!(play("not json"), Verdict::Refused);
        assert_eq!(
            play(r#"{"success":false,"error-codes":["invalid-input-response"]}"#),
            Verdict::Refused
        );
        assert_eq!(
            play(r#"{"success":false,"error-codes":["invalid-input-secret"]}"#),
            Verdict::SecretRejected
        );
    }

    #[test]
    fn a_pass_belongs_to_one_account_and_cannot_be_forged() {
        let secret = b"0123456789abcdef0123456789abcdef";
        let pass = mint_pass(secret, "user-a", 1_000).unwrap();
        assert_eq!(pass_age(secret, "user-a", &pass, 1_500), Some(500));
        assert_eq!(pass_age(secret, "user-b", &pass, 1_500), None);
        assert_eq!(
            pass_age(
                b"another-secret-another-secret-xxxx",
                "user-a",
                &pass,
                1_500
            ),
            None
        );
        let forged = pass.replacen("1000", "2000", 1);
        assert_eq!(pass_age(secret, "user-a", &forged, 2_500), None);
        assert_eq!(pass_age(secret, "user-a", "garbage", 1_500), None);
        // A pass from the future is never valid.
        assert_eq!(pass_age(secret, "user-a", &pass, 999), None);
    }

    #[test]
    fn a_hidden_page_may_keep_playing_on_an_expired_pass_for_a_while() {
        assert_eq!(play_gate(None, false), PlayGate::Require);
        assert_eq!(play_gate(None, true), PlayGate::Require);
        assert_eq!(play_gate(Some(60), false), PlayGate::Allow { due: false });
        assert_eq!(
            play_gate(Some(PASS_DUE_SECS), false),
            PlayGate::Allow { due: true }
        );
        assert_eq!(
            play_gate(Some(PASS_SOFT_SECS), false),
            PlayGate::Allow { due: true }
        );
        assert_eq!(
            play_gate(Some(PASS_SOFT_SECS + 1), false),
            PlayGate::Require
        );
        assert_eq!(
            play_gate(Some(PASS_SOFT_SECS + 1), true),
            PlayGate::Allow { due: true }
        );
        assert_eq!(
            play_gate(Some(PASS_HARD_SECS), true),
            PlayGate::Allow { due: true }
        );
        assert_eq!(play_gate(Some(PASS_HARD_SECS + 1), true), PlayGate::Require);
    }
}
