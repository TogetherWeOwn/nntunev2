use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

pub const CALLER_SECRET_VAR: &str = "INGEST_CALLER_SECRET";

pub const MIN_SECRET_BYTES: usize = 32;

pub const INGEST_WRITE_SCOPE: &str = "ingest:write";

const INGEST_REVIEW_RETRY_SCOPE: &str = "ingest:review:retry";

pub const MAX_GRANT_TTL: u64 = 900;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MintError {
    NotConfigured,
    InvalidUser,
    InvalidScope,
    InvalidLifetime,
}

pub fn issue_at(
    user_id: &str,
    now_unix: u64,
    ttl_secs: u64,
    secret: Option<&str>,
) -> Result<String, MintError> {
    issue_scoped_at(user_id, INGEST_WRITE_SCOPE, now_unix, ttl_secs, secret)
}

pub(crate) fn issue_scoped_at(
    user_id: &str,
    scope: &str,
    now_unix: u64,
    ttl_secs: u64,
    secret: Option<&str>,
) -> Result<String, MintError> {
    let secret = match secret {
        Some(s) if s.len() >= MIN_SECRET_BYTES => s.as_bytes(),
        _ => return Err(MintError::NotConfigured),
    };
    if !valid_user_id(user_id) {
        return Err(MintError::InvalidUser);
    }
    if !matches!(scope, INGEST_WRITE_SCOPE | INGEST_REVIEW_RETRY_SCOPE) {
        return Err(MintError::InvalidScope);
    }
    let exp_unix = now_unix.saturating_add(ttl_secs.min(MAX_GRANT_TTL));
    if exp_unix <= now_unix {
        return Err(MintError::InvalidLifetime);
    }
    let payload_hex = hex_encode(format!("{user_id}|{scope}|{exp_unix}").as_bytes());
    let mut mac = HmacSha256::new_from_slice(secret).map_err(|_| MintError::NotConfigured)?;
    mac.update(payload_hex.as_bytes());
    let sig = mac.finalize().into_bytes();
    Ok(format!("v1.{payload_hex}.{}", hex_encode(&sig)))
}

pub fn bearer(grant: &str) -> String {
    format!("Bearer {grant}")
}

fn valid_user_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 128
        && !raw.contains(':')
        && !raw.contains('|')
        && !raw.contains('\0')
}

fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[usize::from(b >> 4)] as char);
        out.push(DIGITS[usize::from(b & 0x0f)] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "test-secret-test-secret-test-secret!";
    const NOW: u64 = 1_800_000_000;

    fn payload(token: &str) -> String {
        let hex = token
            .strip_prefix("v1.")
            .and_then(|rest| rest.split_once('.'))
            .map(|(p, _)| p)
            .expect("token shape");
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
            .collect();
        String::from_utf8(bytes).expect("utf8")
    }

    #[test]
    fn grant_carries_user_scope_and_expiry() {
        let token = issue_at("user_01", NOW, 600, Some(SECRET)).unwrap();
        assert_eq!(
            payload(&token),
            format!("user_01|ingest:write|{}", NOW + 600)
        );
    }

    #[test]
    fn mints_only_supported_scopes() {
        let retry =
            issue_scoped_at("user_01", INGEST_REVIEW_RETRY_SCOPE, NOW, 1, Some(SECRET)).unwrap();
        assert_eq!(
            payload(&retry),
            format!("user_01|ingest:review:retry|{}", NOW + 1)
        );
        for scope in ["", "ingest:read"] {
            assert_eq!(
                issue_scoped_at("user_01", scope, NOW, 1, Some(SECRET)),
                Err(MintError::InvalidScope)
            );
        }
    }

    #[test]
    fn lifetime_clamps_to_the_cap_and_saturates() {
        let token = issue_at("user_01", NOW, 86_400, Some(SECRET)).unwrap();
        assert_eq!(
            payload(&token),
            format!("user_01|ingest:write|{}", NOW + MAX_GRANT_TTL)
        );
        let token = issue_at("user_01", u64::MAX - 5, 600, Some(SECRET)).unwrap();
        assert_eq!(
            payload(&token),
            format!("user_01|ingest:write|{}", u64::MAX)
        );
    }

    #[test]
    fn missing_or_short_secret_fails_closed() {
        assert_eq!(
            issue_at("user_01", NOW, 600, None),
            Err(MintError::NotConfigured)
        );
        assert_eq!(
            issue_at("user_01", NOW, 600, Some(&SECRET[..MIN_SECRET_BYTES - 1])),
            Err(MintError::NotConfigured)
        );
    }

    #[test]
    fn user_ids_ingest_would_reject_are_never_minted() {
        let long = "u".repeat(129);
        for bad in ["", "user:01", "user|01", "user\0", long.as_str()] {
            assert_eq!(
                issue_at(bad, NOW, 600, Some(SECRET)),
                Err(MintError::InvalidUser),
                "{bad:?}"
            );
        }
        assert!(issue_at(&"u".repeat(128), NOW, 600, Some(SECRET)).is_ok());
    }

    #[test]
    fn bearer_header_shape() {
        assert_eq!(bearer("v1.ab.cd"), "Bearer v1.ab.cd");
    }
}
