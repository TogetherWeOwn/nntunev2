//! Play grants for the `stream` Worker: this Worker mints them at the
//! grant-issuance gate, the stream Worker verifies one per play before
//! serving bytes.
//!
//! Token shape (byte-exact mirror of `workers/stream/src/grant.rs`,
//! which is the format definition): `v2.<base64url(payload)>.
//! <base64url(hmac-sha256)>` where the HMAC covers the base64url payload
//! segment exactly as spelled, and the payload is
//! `user_id|track_id|play_id|lease_epoch|exp_unix`. Keyed with the
//! [`PLAY_GRANT_SECRET_VAR`] Worker secret, provisioned with the same
//! value on both Workers. The stream side reads that secret as a string
//! and keys the HMAC with its raw bytes, so this side must too — the
//! value is never base64-decoded here. Lifetimes clamp to
//! [`MAX_GRANT_TTL`], mirroring the verifier's cap. Both crates pin the
//! shared vectors in `fixtures/play-grant/vectors.json` (generated with
//! Python's hmac, independent of either implementation).
//!
//! Minting requires a configured secret, meterable identities, a persisted
//! lease epoch and an expiry strictly after issuance. The mint uses
//! [`crate::ledger::derive_play_idempotency_key`] to apply the same
//! field rule (`[A-Za-z0-9_-]`, user ≤ 128 bytes, track/play ≤ 512
//! bytes) the verifier enforces — so a grant minted here can always be
//! metered by construction, with no second copy of the rule to drift.

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Worker secret shared with the `stream` Worker
/// (`wrangler secret put PLAY_GRANT_SECRET` on both; never a `[vars]`
/// entry). Used as raw string bytes on both sides.
pub const PLAY_GRANT_SECRET_VAR: &str = "PLAY_GRANT_SECRET";

/// Minimum secret length in bytes; below it no grant is minted.
pub const MIN_SECRET_BYTES: usize = 32;

/// Maximum grant lifetime: 15 minutes, matching the stream verifier's
/// cap (`grant::MAX_GRANT_TTL`); longer requests clamp to it.
pub const MAX_GRANT_TTL: u64 = 900;

/// Lease epochs start at 1 and are stored as PostgreSQL BIGINT.
pub(crate) fn valid_lease_epoch(epoch: u64) -> bool {
    (1..=i64::MAX as u64).contains(&epoch)
}

/// Why no grant was minted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MintError {
    /// The secret is absent or shorter than [`MIN_SECRET_BYTES`].
    NotConfigured,
    /// The identity fields, lease epoch or expiry do not describe a valid play.
    InvalidIdentity,
}

/// A minted grant: the token plus its expiry (the handler reports both;
/// the client refreshes ahead of `exp_unix` for a continuing play).
#[derive(Clone, PartialEq, Eq)]
pub struct IssuedGrant {
    pub token: String,
    pub exp_unix: u64,
}

impl std::fmt::Debug for IssuedGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedGrant")
            .field("exp_unix", &self.exp_unix)
            .finish_non_exhaustive()
    }
}

/// Mint a `v2` play grant for (`user_id`, `track_id`, `play_id`) at
/// `lease_epoch`, valid for up to `min(ttl_secs, MAX_GRANT_TTL)` seconds from
/// `now_unix` (saturating). Byte-exact with the stream Worker's
/// `issue_v2_at`; pinned by `fixtures/play-grant/vectors.json` on both
/// sides.
pub fn issue_v2_at(
    user_id: &str,
    track_id: &str,
    play_id: &str,
    lease_epoch: u64,
    now_unix: u64,
    ttl_secs: u64,
    secret: Option<&[u8]>,
) -> Result<IssuedGrant, MintError> {
    let secret = match secret {
        Some(s) if s.len() >= MIN_SECRET_BYTES => s,
        _ => return Err(MintError::NotConfigured),
    };
    let exp_unix = now_unix.saturating_add(ttl_secs.min(MAX_GRANT_TTL));
    if !valid_lease_epoch(lease_epoch)
        || exp_unix <= now_unix
        || crate::ledger::derive_play_idempotency_key(user_id, track_id, play_id).is_err()
    {
        return Err(MintError::InvalidIdentity);
    }
    let payload = format!("{user_id}|{track_id}|{play_id}|{lease_epoch}|{exp_unix}");
    let payload_b64 = crate::b64::encode(payload.as_bytes());
    let mut mac = HmacSha256::new_from_slice(secret).map_err(|_| MintError::NotConfigured)?;
    mac.update(payload_b64.as_bytes());
    let sig = mac.finalize().into_bytes();
    Ok(IssuedGrant {
        token: format!("v2.{payload_b64}.{}", crate::b64::encode(&sig)),
        exp_unix,
    })
}

/// What a live grant (`v5`) binds: the account, the recording, the play and
/// the source job whose bytes it may read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveGrant {
    pub user_id: String,
    pub track_id: String,
    pub play_id: String,
    pub lease_epoch: u64,
    pub source_job_id: String,
    pub exp_unix: u64,
}

fn live_mac(secret: &[u8], payload_b64: &str) -> Result<HmacSha256, MintError> {
    let mut mac = HmacSha256::new_from_slice(secret).map_err(|_| MintError::NotConfigured)?;
    mac.update(b"v5.");
    mac.update(payload_b64.as_bytes());
    Ok(mac)
}

fn live_job_id(job: &str) -> bool {
    !job.is_empty()
        && job.len() <= 128
        && job
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Mint a live grant: `v5.<payload>.<hmac>` over
/// `user|track|play|epoch|exp|source_job`, the MAC covering `v5.` and the
/// payload as for the private grants. Mirrors the stream Worker's
/// `issue_live`; lifetimes clamp to [`MAX_GRANT_TTL`].
pub fn issue_live_at(
    grant: &LiveGrant,
    now_unix: u64,
    ttl_secs: u64,
    secret: Option<&[u8]>,
) -> Result<IssuedGrant, MintError> {
    let secret = match secret {
        Some(s) if s.len() >= MIN_SECRET_BYTES => s,
        _ => return Err(MintError::NotConfigured),
    };
    let exp_unix = now_unix.saturating_add(ttl_secs.min(MAX_GRANT_TTL));
    if !valid_lease_epoch(grant.lease_epoch)
        || exp_unix <= now_unix
        || !live_job_id(&grant.source_job_id)
        || crate::ledger::derive_play_idempotency_key(
            &grant.user_id,
            &grant.track_id,
            &grant.play_id,
        )
        .is_err()
    {
        return Err(MintError::InvalidIdentity);
    }
    let payload = format!(
        "{}|{}|{}|{}|{exp_unix}|{}",
        grant.user_id, grant.track_id, grant.play_id, grant.lease_epoch, grant.source_job_id
    );
    let payload_b64 = crate::b64::encode(payload.as_bytes());
    let sig = live_mac(secret, &payload_b64)?.finalize().into_bytes();
    Ok(IssuedGrant {
        token: format!("v5.{payload_b64}.{}", crate::b64::encode(&sig)),
        exp_unix,
    })
}

/// Verify a live grant for the relay route: signature, expiry and the same
/// remaining-lifetime cap the stream Worker applies. `None` for anything else.
pub fn verify_live(token: &str, secret: &[u8], now_unix: u64) -> Option<LiveGrant> {
    let rest = token.strip_prefix("v5.")?;
    let (payload_b64, sig_b64) = rest.split_once('.')?;
    if token.len() > 1_800 || secret.len() < MIN_SECRET_BYTES {
        return None;
    }
    let sig = crate::b64::decode(sig_b64).ok()?;
    live_mac(secret, payload_b64)
        .ok()?
        .verify_slice(&sig)
        .ok()?;
    let payload = String::from_utf8(crate::b64::decode(payload_b64).ok()?).ok()?;
    let mut parts = payload.split('|');
    let (user, track, play, epoch, exp, job, None) = (
        parts.next()?,
        parts.next()?,
        parts.next()?,
        parts.next()?,
        parts.next()?,
        parts.next()?,
        parts.next(),
    ) else {
        return None;
    };
    let exp_unix: u64 = exp.parse().ok()?;
    let lease_epoch: u64 = epoch.parse().ok()?;
    let live = now_unix < exp_unix && exp_unix - now_unix <= MAX_GRANT_TTL + 60;
    (live
        && valid_lease_epoch(lease_epoch)
        && live_job_id(job)
        && crate::ledger::derive_play_idempotency_key(user, track, play).is_ok())
    .then(|| LiveGrant {
        user_id: user.into(),
        track_id: track.into(),
        play_id: play.into(),
        lease_epoch,
        source_job_id: job.into(),
        exp_unix,
    })
}

/// The `Authorization` header value for a play fetch.
pub fn bearer(grant: &str) -> String {
    format!("Bearer {grant}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"play-grant-test-secret-0123456789ab";
    const NOW: u64 = 1_800_000_000;

    #[test]
    fn shared_vectors_mint_byte_exactly() {
        // The same file pins the stream side (issue + verify), so a
        // format drift in either crate fails one of the two suites.
        let doc: serde_json::Value =
            serde_json::from_str(include_str!("../../../fixtures/play-grant/vectors.json"))
                .expect("vectors parse");
        let vectors = doc["vectors"].as_array().expect("vectors array");
        assert!(!vectors.is_empty(), "vector file must not be empty");
        for v in vectors {
            let name = v["name"].as_str().expect("name");
            let issued = issue_v2_at(
                v["user_id"].as_str().expect("user"),
                v["track_id"].as_str().expect("track"),
                v["play_id"].as_str().expect("play"),
                v["lease_epoch"].as_u64().expect("epoch"),
                v["now_unix"].as_u64().expect("now"),
                v["ttl_secs"].as_u64().expect("ttl"),
                Some(v["secret"].as_str().expect("secret").as_bytes()),
            )
            .unwrap_or_else(|e| panic!("{name}: mint failed: {e:?}"));
            assert_eq!(
                issued.token,
                v["token"].as_str().expect("token"),
                "{name}: token must match the shared vector byte-exactly"
            );
            assert_eq!(
                issued.exp_unix,
                v["exp_unix"].as_u64().expect("exp"),
                "{name}: expiry (ttl clamped to the cap)"
            );
        }
    }

    const LIVE_TOKEN: &str = "v5.c3ZjXzAxfDBhMWIyYzNkLTAwMDAtNDAwMC04MDAwLTAwMDAwMDAwMDAwMXxwcml2YXRlX2Jyb3dzZXJfQUFBQUFBQUFBQUFBQUFBQUFBQUFBQXwzfDE4MDAwMDA2MDB8am9iXzkueA.nfORE1skOmHe8GjTzhPeCtfrRqXZ_fhMyumkZeznsmg";

    fn live() -> LiveGrant {
        LiveGrant {
            user_id: "svc_01".into(),
            track_id: "0a1b2c3d-0000-4000-8000-000000000001".into(),
            play_id: "private_browser_AAAAAAAAAAAAAAAAAAAAAA".into(),
            lease_epoch: 3,
            source_job_id: "job_9.x".into(),
            exp_unix: NOW + 600,
        }
    }

    #[test]
    fn live_grant_matches_the_independent_vector_and_round_trips() {
        let issued = issue_live_at(&live(), NOW, 600, Some(SECRET)).expect("mint");
        assert_eq!(issued.token, LIVE_TOKEN, "pinned with Python's hmac");
        assert_eq!(verify_live(LIVE_TOKEN, SECRET, NOW), Some(live()));
    }

    #[test]
    fn live_grant_refuses_forgery_expiry_and_other_versions() {
        let tampered = format!("v5.d{}", &LIVE_TOKEN[4..]);
        let swapped = LIVE_TOKEN.replacen("v5.", "v4.", 1);
        let other_secret: &[u8] = b"another-secret-0123456789abcdefgh";
        for (token, secret, now) in [
            (LIVE_TOKEN, SECRET, NOW + 600),
            (LIVE_TOKEN, SECRET, NOW - 400),
            (LIVE_TOKEN, other_secret, NOW),
            (tampered.as_str(), SECRET, NOW),
            (swapped.as_str(), SECRET, NOW),
            ("v5.", SECRET, NOW),
        ] {
            assert_eq!(verify_live(token, secret, now), None, "{token} {now}");
        }
        let v2 = issue_v2_at("svc_01", "track-9", "play-7", 1, NOW, 600, Some(SECRET)).unwrap();
        assert_eq!(verify_live(&v2.token, SECRET, NOW), None);
        let mut unsafe_job = live();
        unsafe_job.source_job_id = "a|b".into();
        assert_eq!(
            issue_live_at(&unsafe_job, NOW, 600, Some(SECRET)),
            Err(MintError::InvalidIdentity)
        );
    }

    #[test]
    fn short_or_absent_secret_fails_closed() {
        for secret in [None, Some(&b""[..]), Some(&b"short"[..])] {
            assert_eq!(
                issue_v2_at("user_01", "track-9", "play-7", 1, NOW, 600, secret),
                Err(MintError::NotConfigured),
            );
        }
        // Exactly at the minimum mints.
        assert!(issue_v2_at(
            "user_01",
            "track-9",
            "play-7",
            1,
            NOW,
            600,
            Some(&[7u8; 32][..])
        )
        .is_ok());
    }

    #[test]
    fn unmeterable_identities_are_refused() {
        // Each of these would make the stream verifier reject the token
        // as malformed (field rule / byte caps), so minting refuses too.
        for (user, track, play) in [
            ("", "track-9", "play-7"),
            ("user|01", "track-9", "play-7"),
            ("user 01", "track-9", "play-7"),
            ("user_01", "track/9", "play-7"),
            ("user_01", "track-9", "play.7"),
            ("user_01", "track-9", ""),
        ] {
            assert_eq!(
                issue_v2_at(user, track, play, 1, NOW, 600, Some(SECRET)),
                Err(MintError::InvalidIdentity),
                "({user:?}, {track:?}, {play:?})"
            );
        }
        let long_user = "u".repeat(129);
        let long_track = "t".repeat(513);
        assert_eq!(
            issue_v2_at(&long_user, "track-9", "play-7", 1, NOW, 600, Some(SECRET)),
            Err(MintError::InvalidIdentity)
        );
        assert_eq!(
            issue_v2_at("user_01", &long_track, "play-7", 1, NOW, 600, Some(SECRET)),
            Err(MintError::InvalidIdentity)
        );
    }

    #[test]
    fn ttl_clamps_and_saturates() {
        let issued = issue_v2_at(
            "user_01",
            "track-9",
            "play-7",
            1,
            NOW,
            u64::MAX,
            Some(SECRET),
        )
        .expect("mint");
        assert_eq!(issued.exp_unix, NOW + MAX_GRANT_TTL);
        let issued = issue_v2_at(
            "user_01",
            "track-9",
            "play-7",
            1,
            u64::MAX - 10,
            600,
            Some(SECRET),
        )
        .expect("mint");
        assert_eq!(issued.exp_unix, u64::MAX, "saturating near u64::MAX");
    }
}
