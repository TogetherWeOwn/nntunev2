//! Completion-callback authentication. A verified callback is still only a
//! trigger: the receiver re-reads the job with [`crate::MusicSource::job_status`].

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::{ApiKey, JobId};
use serde::Deserialize;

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

/// Authenticate Sonari's signed `job.finished` body with the callback-only
/// key. The timestamp header must match the signed `sent_at` value.
pub fn sonari_completion(
    signing_key: &ApiKey,
    timestamp: &str,
    signature: &str,
    body: &[u8],
    now_unix: u64,
) -> Option<JobId> {
    #[derive(Deserialize)]
    struct Summary {
        id: String,
    }

    #[derive(Deserialize)]
    struct Completion {
        event: String,
        job: Summary,
        sent_at: u64,
    }

    let timestamp = timestamp.parse::<u64>().ok()?;
    if timestamp.abs_diff(now_unix) > CALLBACK_MAX_SKEW_S {
        return None;
    }
    let tag = signature.strip_prefix("sha256=").and_then(hex_decode)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(signing_key.hmac_key()).ok()?;
    mac.update(body);
    mac.verify_slice(&tag).ok()?;
    let completion: Completion = serde_json::from_slice(body).ok()?;
    if completion.sent_at != timestamp || completion.event != "job.finished" {
        return None;
    }
    JobId::parse(&completion.job.id).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sonari_completion_requires_an_authentic_fresh_body_and_matching_timestamp() {
        let key = ApiKey::new("synthetic-callback-key-for-testing").unwrap();
        let body = br#"{"event":"job.finished","job":{"id":"j1","status":"done"},"sent_at":1000,"attempt":1}"#;
        let mut mac = Hmac::<Sha256>::new_from_slice(key.hmac_key()).unwrap();
        mac.update(body);
        let tag = mac.finalize().into_bytes();
        let hex: String = tag.iter().map(|b| format!("{b:02x}")).collect();
        let signature = format!("sha256={hex}");
        let job = sonari_completion(&key, "1000", &signature, body, 1005).unwrap();
        assert_eq!(job.as_str(), "j1");
        assert!(sonari_completion(&key, "1001", &signature, body, 1005).is_none());
        assert!(sonari_completion(&key, "1000", &signature, body, 1301).is_none());
        assert!(sonari_completion(&key, "1000", &signature, b"{}", 1005).is_none());
        let wrong_key = ApiKey::new("wrong-key").unwrap();
        assert!(sonari_completion(&wrong_key, "1000", &signature, body, 1005).is_none());
    }
}
