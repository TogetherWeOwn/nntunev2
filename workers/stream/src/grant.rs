pub const MAX_GRANT_TTL: u64 = 900;

pub const CLOCK_SKEW_SECS: u64 = 60;

const MAX_GRANT_TOKEN_BYTES: usize = 1_800;
const HMAC_ENCODED_BYTES: usize = 43;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub user_id: String,
    pub track_id: String,
    pub play_id: Option<String>,
    pub lease_epoch: Option<u64>,
    pub exp_unix: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrantError {
    Malformed,
    BadSignature,
    Expired,
    TtlTooLong,
}

pub fn issue(user_id: &str, track_id: &str, exp_unix: u64, secret: &[u8]) -> String {
    let payload = format!("{user_id}|{track_id}|{exp_unix}");
    let payload_b64 = base64url_encode(payload.as_bytes());
    let sig = hmac_sha256(secret, payload_b64.as_bytes());
    format!("v1.{payload_b64}.{}", base64url_encode(&sig))
}

pub fn issue_at(
    user_id: &str,
    track_id: &str,
    now_unix: u64,
    ttl_secs: u64,
    secret: &[u8],
) -> String {
    let exp_unix = now_unix.saturating_add(ttl_secs.min(MAX_GRANT_TTL));
    issue(user_id, track_id, exp_unix, secret)
}

pub fn issue_v2(
    user_id: &str,
    track_id: &str,
    play_id: &str,
    lease_epoch: u64,
    exp_unix: u64,
    secret: &[u8],
) -> String {
    let payload = format!("{user_id}|{track_id}|{play_id}|{lease_epoch}|{exp_unix}");
    let payload_b64 = base64url_encode(payload.as_bytes());
    let sig = hmac_sha256(secret, payload_b64.as_bytes());
    format!("v2.{payload_b64}.{}", base64url_encode(&sig))
}

pub fn issue_v2_at(
    user_id: &str,
    track_id: &str,
    play_id: &str,
    lease_epoch: u64,
    now_unix: u64,
    ttl_secs: u64,
    secret: &[u8],
) -> String {
    let exp_unix = now_unix.saturating_add(ttl_secs.min(MAX_GRANT_TTL));
    issue_v2(user_id, track_id, play_id, lease_epoch, exp_unix, secret)
}

pub fn verify(token: &str, secret: &[u8], now_unix: u64) -> Result<Grant, GrantError> {
    verify_with_user(token, secret, now_unix).map_err(|(err, _)| err)
}

pub(crate) fn verify_with_user(
    token: &str,
    secret: &[u8],
    now_unix: u64,
) -> Result<Grant, (GrantError, Option<String>)> {
    if token.starts_with("v3.") {
        return Err((GrantError::Malformed, None));
    }
    verify_for_r2(token, secret, now_unix).map(|(grant, _)| grant)
}

pub(crate) fn verify_for_r2(
    token: &str,
    secret: &[u8],
    now_unix: u64,
) -> Result<(Grant, Option<String>), (GrantError, Option<String>)> {
    if token.starts_with("v4.") {
        return Err((GrantError::Malformed, None));
    }
    verify_signed(token, secret, now_unix)
}

pub(crate) fn verify_private(
    token: &str,
    secret: &[u8],
    now_unix: u64,
) -> Result<(Grant, String), GrantError> {
    if !token.starts_with("v4.") || secret.len() < 32 {
        return Err(GrantError::Malformed);
    }
    let (grant, digest) = verify_signed(token, secret, now_unix).map_err(|(e, _)| e)?;
    Ok((grant, digest.ok_or(GrantError::Malformed)?))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveGrant {
    pub user_id: String,
    pub track_id: String,
    pub play_id: String,
    pub lease_epoch: u64,
    pub source_job_id: String,
    pub exp_unix: u64,
}

pub fn issue_live(grant: &LiveGrant, secret: &[u8]) -> String {
    let payload = format!(
        "{}|{}|{}|{}|{}|{}",
        grant.user_id,
        grant.track_id,
        grant.play_id,
        grant.lease_epoch,
        grant.exp_unix,
        grant.source_job_id
    );
    let payload_b64 = base64url_encode(payload.as_bytes());
    let sig = hmac_sha256(secret, format!("v5.{payload_b64}").as_bytes());
    format!("v5.{payload_b64}.{}", base64url_encode(&sig))
}

pub fn verify_live(token: &str, secret: &[u8], now_unix: u64) -> Result<LiveGrant, GrantError> {
    let rest = token.strip_prefix("v5.").ok_or(GrantError::Malformed)?;
    let (payload_b64, sig_b64) = rest.split_once('.').ok_or(GrantError::Malformed)?;
    if token.len() > MAX_GRANT_TOKEN_BYTES
        || secret.len() < 32
        || payload_b64.is_empty()
        || sig_b64.len() > HMAC_ENCODED_BYTES
    {
        return Err(GrantError::Malformed);
    }
    let sig = base64url_decode(sig_b64).ok_or(GrantError::Malformed)?;
    let expected = hmac_sha256(secret, &token.as_bytes()[..3 + payload_b64.len()]);
    let sig: [u8; 32] = sig.try_into().map_err(|_| GrantError::BadSignature)?;
    if !constant_time_eq(&sig, &expected) {
        return Err(GrantError::BadSignature);
    }
    let payload = base64url_decode(payload_b64)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or(GrantError::Malformed)?;
    let mut parts = payload.split('|');
    let (Some(user), Some(track), Some(play), Some(epoch), Some(exp), Some(job), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(GrantError::Malformed);
    };
    let job_ok = !job.is_empty()
        && job.len() <= 128
        && job
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !crate::meter::is_valid_key_field(user, 128)
        || !crate::meter::is_valid_key_field(track, 512)
        || !crate::meter::is_valid_key_field(play, 512)
        || !job_ok
    {
        return Err(GrantError::Malformed);
    }
    let lease_epoch = parse_decimal(epoch).ok_or(GrantError::Malformed)?;
    let exp_unix = parse_decimal(exp).ok_or(GrantError::Malformed)?;
    if now_unix >= exp_unix {
        return Err(GrantError::Expired);
    }
    if exp_unix - now_unix > MAX_GRANT_TTL + CLOCK_SKEW_SECS {
        return Err(GrantError::TtlTooLong);
    }
    Ok(LiveGrant {
        user_id: user.into(),
        track_id: track.into(),
        play_id: play.into(),
        lease_epoch,
        source_job_id: job.into(),
        exp_unix,
    })
}

fn verify_signed(
    token: &str,
    secret: &[u8],
    now_unix: u64,
) -> Result<(Grant, Option<String>), (GrantError, Option<String>)> {
    if token.len() > MAX_GRANT_TOKEN_BYTES || secret.is_empty() {
        return Err((GrantError::Malformed, None));
    }
    let (version, rest) = match token
        .strip_prefix("v1.")
        .map(|r| (1u8, r))
        .or_else(|| token.strip_prefix("v2.").map(|r| (2u8, r)))
        .or_else(|| token.strip_prefix("v3.").map(|r| (3u8, r)))
        .or_else(|| token.strip_prefix("v4.").map(|r| (4u8, r)))
    {
        Some(pair) => pair,
        None => return Err((GrantError::Malformed, None)),
    };
    let (payload_b64, sig_b64) = rest.split_once('.').ok_or((GrantError::Malformed, None))?;
    if payload_b64.is_empty() || sig_b64.is_empty() || sig_b64.len() > HMAC_ENCODED_BYTES {
        return Err((GrantError::Malformed, None));
    }
    let sig = base64url_decode(sig_b64).ok_or((GrantError::Malformed, None))?;
    let sig: [u8; 32] = sig
        .try_into()
        .map_err(|_| (GrantError::BadSignature, None))?;
    let mac_input = if version >= 3 {
        &token[..3 + payload_b64.len()]
    } else {
        payload_b64
    };
    let expected = hmac_sha256(secret, mac_input.as_bytes());
    if !constant_time_eq(&sig, &expected) {
        return Err((GrantError::BadSignature, None));
    }
    let payload = base64url_decode(payload_b64).ok_or((GrantError::Malformed, None))?;
    let payload = String::from_utf8(payload).map_err(|_| (GrantError::Malformed, None))?;
    let (identity, artifact_sha256) = if version >= 3 {
        let (identity, hash) = payload
            .rsplit_once('|')
            .ok_or((GrantError::Malformed, None))?;
        let lowercase_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        if hash.len() != 64 || !hash.bytes().all(lowercase_hex) {
            return Err((GrantError::Malformed, None));
        }
        (identity, Some(hash.to_string()))
    } else {
        (payload.as_str(), None)
    };
    let mut parts = identity.split('|');
    let (user_id, track_id, play_id, lease_epoch, exp) = match version {
        1 => match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(u), Some(t), Some(e), None) if !u.is_empty() && !t.is_empty() => {
                (u, t, None, None, e)
            }
            _ => return Err((GrantError::Malformed, None)),
        },
        _ => match (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) {
            (Some(u), Some(t), Some(p), Some(epoch), Some(e), None) => {
                if !crate::meter::is_valid_key_field(u, 128)
                    || !crate::meter::is_valid_key_field(t, 512)
                    || !crate::meter::is_valid_key_field(p, 512)
                {
                    return Err((GrantError::Malformed, None));
                }
                let epoch = parse_decimal(epoch).ok_or((GrantError::Malformed, None))?;
                (u, t, Some(p.to_string()), Some(epoch), e)
            }
            _ => return Err((GrantError::Malformed, None)),
        },
    };
    let exp_unix = parse_decimal(exp).ok_or((GrantError::Malformed, None))?;
    let user_id = user_id.to_string();
    if now_unix >= exp_unix {
        return Err((GrantError::Expired, Some(user_id)));
    }
    if exp_unix - now_unix > MAX_GRANT_TTL + CLOCK_SKEW_SECS {
        return Err((GrantError::TtlTooLong, Some(user_id)));
    }
    let grant = Grant {
        user_id,
        track_id: track_id.to_string(),
        play_id,
        lease_epoch,
        exp_unix,
    };
    Ok((grant, artifact_sha256))
}

fn parse_decimal(s: &str) -> Option<u64> {
    if s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn constant_time_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(crate) fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let key_block: [u8; 64] = if key.len() > 64 {
        let digest = sha256(key);
        let mut block = [0u8; 64];
        block[..32].copy_from_slice(&digest);
        block
    } else {
        let mut block = [0u8; 64];
        block[..key.len()].copy_from_slice(key);
        block
    };
    let mut inner = [0u8; 64];
    let mut outer = [0u8; 64];
    for (i, k) in key_block.iter().enumerate() {
        inner[i] = k ^ 0x36;
        outer[i] = k ^ 0x5c;
    }
    let mut inner_msg = Vec::with_capacity(64 + msg.len());
    inner_msg.extend_from_slice(&inner);
    inner_msg.extend_from_slice(msg);
    let inner_digest = sha256(&inner_msg);
    let mut outer_msg = Vec::with_capacity(64 + 32);
    outer_msg.extend_from_slice(&outer);
    outer_msg.extend_from_slice(&inner_digest);
    sha256(&outer_msg)
}

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, slot) in w.iter_mut().enumerate().take(16) {
            *slot = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64url_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let mut n: u32 = 0;
        for (i, b) in chunk.iter().enumerate() {
            n |= (*b as u32) << (16 - 8 * i);
        }
        let chars = if chunk.len() == 3 { 4 } else { chunk.len() + 1 };
        for i in 0..chars {
            out.push(B64URL[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

fn base64url_decode(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'-' => Some(62),
            b'_' => Some(63),
            _ => None,
        }
    }
    if s.is_empty() || !s.is_ascii() {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let mut n: u32 = 0;
        for (i, c) in chunk.iter().enumerate() {
            n |= val(*c)? << (18 - 6 * i);
        }
        match chunk.len() {
            4 => {
                out.push((n >> 16) as u8);
                out.push((n >> 8) as u8);
                out.push(n as u8);
            }
            3 => {
                if n & 0xff != 0 {
                    return None;
                }
                out.push((n >> 16) as u8);
                out.push((n >> 8) as u8);
            }
            2 => {
                if n & 0xffff != 0 {
                    return None;
                }
                out.push((n >> 16) as u8);
            }
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"test-secret-please-ignore";

    fn sign_payload(version: &str, payload: &str, secret: &[u8]) -> String {
        let encoded = base64url_encode(payload.as_bytes());
        let signed = format!("{version}.{encoded}");
        let mac_input = if matches!(version, "v1" | "v2") {
            &encoded
        } else {
            &signed
        };
        let sig = base64url_encode(&hmac_sha256(secret, mac_input.as_bytes()));
        format!("{signed}.{sig}")
    }

    #[test]
    fn malformed_signed_fields_have_no_metering_attribution() {
        for (version, payload) in [
            ("v1", "|track|10"),
            ("v1", "user||10"),
            ("v1", "user|track|+10"),
            ("v2", "user|track|play|+1|10"),
            ("v2", "user|track|play|18446744073709551616|10"),
            ("v2", "user|track|play|1|000000000000000000010"),
            ("v2", "user|track|play|1|18446744073709551616"),
        ] {
            let token = sign_payload(version, payload, SECRET);
            assert_eq!(
                verify_with_user(&token, SECRET, 10),
                Err((GrantError::Malformed, None))
            );
        }
        let token = issue("user", "track", 10, &[]);
        assert_eq!(
            verify_with_user(&token, &[], 9),
            Err((GrantError::Malformed, None))
        );
    }

    #[test]
    fn verification_bounds_the_wire_before_authentication() {
        let oversized_payload = format!(
            "v2.{}.{}",
            "A".repeat(MAX_GRANT_TOKEN_BYTES),
            "A".repeat(43)
        );
        let oversized_signature = format!("v2.AAA.{}", "A".repeat(44));
        for token in [oversized_payload, oversized_signature] {
            assert_eq!(
                verify_with_user(&token, SECRET, 0),
                Err((GrantError::Malformed, None))
            );
        }
    }

    #[test]
    fn clamped_and_signed_grants_preserve_exact_expiry_edges() {
        let now = u64::MAX - 10;
        let token = issue_v2_at("user", "track", "play", u64::MAX, now, u64::MAX, SECRET);
        assert_eq!(verify(&token, SECRET, now).unwrap().exp_unix, u64::MAX);
        assert_eq!(verify(&token, SECRET, u64::MAX), Err(GrantError::Expired));
        let zero = issue_v2_at("user", "track", "play", 0, now, 0, SECRET);
        assert_eq!(verify(&zero, SECRET, now), Err(GrantError::Expired));

        let secret = [0xa5; 32];
        let digest = "a".repeat(64);
        let payload = format!(
            "{}|{}|{}|{max}|{max}|{digest}",
            "u".repeat(128),
            "t".repeat(512),
            "p".repeat(512),
            max = u64::MAX
        );
        let token = sign_payload("v4", &payload, &secret);
        let cap = MAX_GRANT_TTL + CLOCK_SKEW_SECS;
        let (grant, hash) = verify_private(&token, &secret, u64::MAX - cap).unwrap();
        assert_eq!(
            (grant.lease_epoch, grant.exp_unix, hash),
            (Some(u64::MAX), u64::MAX, digest)
        );
        assert_eq!(
            verify_private(&token, &secret, u64::MAX - cap - 1),
            Err(GrantError::TtlTooLong)
        );
        assert_eq!(
            verify_private(&token, &secret, u64::MAX),
            Err(GrantError::Expired)
        );
    }

    #[test]
    fn sha256_matches_published_test_vector() {
        let digest = sha256(b"abc");
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn hmac_matches_rfc_4231_test_case_1() {
        let digest = hmac_sha256(&[0x0bu8; 20], b"Hi There");
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn v2_round_trip_carries_play_and_lease_epoch() {
        let token = issue_v2("user-1", "track-9", "play-7", 42, 1_700_000_000, SECRET);
        assert!(token.starts_with("v2."), "{token}");
        let grant = verify(&token, SECRET, 1_699_999_999).expect("verify v2");
        assert_eq!(
            grant,
            Grant {
                user_id: "user-1".to_string(),
                track_id: "track-9".to_string(),
                play_id: Some("play-7".to_string()),
                lease_epoch: Some(42),
                exp_unix: 1_700_000_000,
            }
        );
    }

    #[test]
    fn v2_issuance_clamps_to_the_ttl_cap() {
        let token = issue_v2_at(
            "user-1",
            "track-9",
            "play-7",
            1,
            1_700_000_000,
            86_400,
            SECRET,
        );
        let grant = verify(&token, SECRET, 1_700_000_000).expect("clamped v2 verifies");
        assert_eq!(grant.exp_unix, 1_700_000_000 + MAX_GRANT_TTL);
    }

    #[test]
    fn v2_rejects_unmeterable_play_ids_and_bad_epochs() {
        for bad_play in ["", "play:7", "play 7", "pläy", &"p".repeat(513)] {
            let token = issue_v2("user-1", "track-9", bad_play, 1, 1_700_000_000, SECRET);
            assert_eq!(
                verify(&token, SECRET, 1_699_999_999),
                Err(GrantError::Malformed),
                "play id {bad_play:?}"
            );
        }
        let payload_b64 = base64url_encode(b"user-1|track-9|play-7|soon|1700000000");
        let sig = hmac_sha256(SECRET, payload_b64.as_bytes());
        let token = format!("v2.{payload_b64}.{}", base64url_encode(&sig));
        assert_eq!(
            verify(&token, SECRET, 1_699_999_999),
            Err(GrantError::Malformed)
        );
    }

    #[test]
    fn v2_rejects_unmeterable_user_and_track_ids() {
        for bad_user in ["", "user:1", "user 1", "üsér", &"u".repeat(129)] {
            let token = issue_v2(bad_user, "track-9", "play-7", 1, 1_700_000_000, SECRET);
            assert_eq!(
                verify(&token, SECRET, 1_699_999_999),
                Err(GrantError::Malformed),
                "user id {bad_user:?}"
            );
        }
        for bad_track in ["", "track:9", "track 9", "träck", &"t".repeat(513)] {
            let token = issue_v2("user-1", bad_track, "play-7", 1, 1_700_000_000, SECRET);
            assert_eq!(
                verify(&token, SECRET, 1_699_999_999),
                Err(GrantError::Malformed),
                "track id {bad_track:?}"
            );
        }
        let token = issue_v2(
            &"u".repeat(128),
            &"t".repeat(512),
            &"p".repeat(512),
            1,
            1_700_000_000,
            SECRET,
        );
        let grant = verify(&token, SECRET, 1_699_999_999).expect("exact-limit ids verify");
        assert!(
            crate::meter::derive_play_idempotency_key(
                &grant.user_id,
                &grant.track_id,
                grant.play_id.as_deref().unwrap(),
            )
            .is_ok(),
            "a verified v2 grant is always meterable"
        );
    }

    #[test]
    fn payloads_cannot_be_relabeled_across_versions() {
        let v1 = issue("user-1", "track-9", 1_700_000_000, SECRET);
        let v2 = issue_v2("user-1", "track-9", "play-7", 1, 1_700_000_000, SECRET);
        let relabeled_v1 = format!("v2.{}", v1.strip_prefix("v1.").unwrap());
        let relabeled_v2 = format!("v1.{}", v2.strip_prefix("v2.").unwrap());
        assert_eq!(
            verify(&relabeled_v1, SECRET, 1_699_999_999),
            Err(GrantError::Malformed)
        );
        assert_eq!(
            verify(&relabeled_v2, SECRET, 1_699_999_999),
            Err(GrantError::Malformed)
        );
        assert_eq!(verify("v3.abc.def", SECRET, 1), Err(GrantError::Malformed));
    }

    #[test]
    fn expired_grant_is_rejected() {
        let token = issue("user-1", "track-9", 1_700_000_000, SECRET);
        assert_eq!(
            verify(&token, SECRET, 1_700_000_000),
            Err(GrantError::Expired)
        );
        assert_eq!(
            verify(&token, SECRET, 1_800_000_000),
            Err(GrantError::Expired)
        );
    }

    #[test]
    fn tampered_payload_fails_signature() {
        let token = issue("user-1", "track-9", 1_700_000_000, SECRET);
        let dot = token.find('.').unwrap();
        let mut bytes = token.into_bytes();
        bytes[dot + 1] = if bytes[dot + 1] == b'A' { b'B' } else { b'A' };
        let tampered = String::from_utf8(bytes).unwrap();
        assert_eq!(verify(&tampered, SECRET, 1), Err(GrantError::BadSignature));
    }

    #[test]
    fn truncated_signature_is_rejected() {
        let token = issue("user-1", "track-9", 1_700_000_000, SECRET);
        let (head, sig) = token.rsplit_once('.').unwrap();
        for keep in [4, 8, 40] {
            assert_eq!(
                verify(&format!("{head}.{}", &sig[..keep]), SECRET, 1),
                Err(GrantError::BadSignature),
                "signature cut to {keep} chars"
            );
        }
    }

    #[test]
    fn non_canonical_signature_spelling_is_malformed() {
        let now = 1_700_000_000 - MAX_GRANT_TTL;
        let token = issue("user-1", "track-9", 1_700_000_000, SECRET);
        assert!(verify(&token, SECRET, now).is_ok());
        let mut forged = token.into_bytes();
        let last = forged.last_mut().unwrap();
        let tail = *last;
        let idx = B64URL.iter().position(|&c| c == tail).unwrap();
        assert_eq!(idx & 0b11, 0, "canonical tail has zero pad bits");
        *last = B64URL[idx | 0b01];
        let forged = String::from_utf8(forged).unwrap();
        assert_eq!(verify(&forged, SECRET, now), Err(GrantError::Malformed));
    }
}
