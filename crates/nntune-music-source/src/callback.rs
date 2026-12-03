//! Completion-callback authentication. A verified callback is still only a
//! trigger: the receiver re-reads the job with [`crate::MusicSource::job_status`].

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::ApiKey;

/// Accepted callback clock skew.
pub const CALLBACK_MAX_SKEW_S: u64 = 300;

/// Verify `X-Music-Source-Signature: sha256=<hex>` over
/// `"<X-Music-Source-Timestamp>.<raw body>"` with the API key, and that
/// the timestamp is within [`CALLBACK_MAX_SKEW_S`] of `now_unix`.
pub fn verify_callback(
    key: &ApiKey,
    timestamp: &str,
    signature: &str,
    body: &[u8],
    now_unix: u64,
) -> bool {
    let timestamp = timestamp.trim();
    let Ok(ts) = timestamp.parse::<u64>() else {
        return false;
    };
    if ts.abs_diff(now_unix) > CALLBACK_MAX_SKEW_S {
        return false;
    }
    let Some(tag) = signature
        .trim()
        .strip_prefix("sha256=")
        .and_then(hex_decode)
    else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key.hmac_key()) else {
        return false;
    };
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);
    mac.verify_slice(&tag).is_ok()
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    (0..hex.len()).step_by(2).map(byte).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_signature_verification() {
        let key = ApiKey::new("test-key-1").unwrap();
        let body = br#"{"job_id":"j1"}"#;
        let mut mac = Hmac::<Sha256>::new_from_slice(b"test-key-1").unwrap();
        mac.update(b"1000.");
        mac.update(body);
        let tag = mac.finalize().into_bytes();
        let hex: String = tag.iter().map(|b| format!("{b:02x}")).collect();
        let sig = format!("sha256={hex}");
        assert!(verify_callback(&key, "1000", &sig, body, 1_100));
        assert!(verify_callback(
            &key,
            "1000",
            &sig.to_uppercase().replace("SHA256", "sha256"),
            body,
            700
        ));
        assert!(!verify_callback(&key, "1000", &sig, body, 1_301), "stale");
        assert!(
            !verify_callback(&key, "1001", &sig, body, 1_100),
            "timestamp is signed"
        );
        assert!(
            !verify_callback(&key, "1000", &sig, b"{}", 1_100),
            "body is signed"
        );
        assert!(
            !verify_callback(&key, "1000", &hex, body, 1_100),
            "prefix required"
        );
        assert!(!verify_callback(&key, "x", &sig, body, 1_100));
        let other = ApiKey::new("other").unwrap();
        assert!(!verify_callback(&other, "1000", &sig, body, 1_100));
    }
}
