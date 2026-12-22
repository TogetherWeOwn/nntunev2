use std::collections::HashSet;

use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha2::Sha256;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

pub const METER_SINK_SECRET_VAR: &str = "METER_SINK_SECRET";
pub const MIN_SECRET_BYTES: usize = 32;
pub const SINK_PATH: &str = "/internal/v1/play-windows";
pub const SINK_AUTH_SCHEME: &str = "MeterSink";
pub const MAX_TIMESTAMP_SKEW_SECS: u64 = 300;
pub const MAX_BATCH_WINDOWS: usize = 64;
pub const MAX_BATCH_BODY_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkError {
    NotConfigured,
    Unauthorized,
    Malformed,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowReport {
    pub user_id: String,
    pub track_id: String,
    pub play_id: String,
    pub union_bytes: u64,
    pub file_bytes: Option<u64>,
    pub started_at: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FlushBatch {
    windows: Vec<WindowReport>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrackMeterMeta {
    pub track_duration_ms: Option<u64>,
    pub mb_duration_ms: Option<u64>,
    pub bitrate_kbps: Option<u64>,
    pub file_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayWindowOutcome {
    Written,
    Covered,
    Fenced,
}

pub fn track_meter_meta_app_statement() -> &'static str {
    "SELECT t.duration_ms AS track_duration_ms, t.mbid::text AS track_mbid, \
     (SELECT m.bitrate FROM track_media m WHERE m.track_id = t.id AND m.user_id = $2 \
     ORDER BY m.verified_at DESC, m.content_hash ASC LIMIT 1) AS bitrate_kbps, \
     (SELECT c.byte_size FROM track_media m JOIN cache_objects c \
     ON c.content_hash = m.content_hash WHERE m.track_id = t.id AND m.user_id = $2 \
     ORDER BY m.verified_at DESC, m.content_hash ASC LIMIT 1) AS file_bytes, \
     (t.id <> $1::uuid AND (SELECT COUNT(*) FROM tracks t2 WHERE t2.mbid = $1::uuid) > 1) \
     AS occurrence_ambiguous \
     FROM tracks t WHERE t.id = $1::uuid OR t.mbid = $1::uuid \
     ORDER BY (t.id = $1::uuid) DESC, t.id LIMIT 1"
}

pub fn track_meter_meta_mirror_statement() -> &'static str {
    "SELECT duration_ms AS mb_duration_ms FROM mb_recording WHERE mbid = $1::uuid"
}

pub fn is_uuid_shaped(track_id: &str) -> bool {
    let bytes = track_id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(i, b)| match i {
        8 | 13 | 18 | 23 => *b == b'-',
        _ => b.is_ascii_hexdigit(),
    })
}

fn signature_hex(secret: &[u8], timestamp: u64, body: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(secret).expect("hmac accepts any key length");
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    hex_lower(&mac.finalize().into_bytes())
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from_digit(u32::from(byte >> 4), 16).expect("hex digit"));
        out.push(char::from_digit(u32::from(byte & 0x0f), 16).expect("hex digit"));
    }
    out
}

pub fn authorization_header(secret: Option<&[u8]>, timestamp: u64, body: &[u8]) -> Option<String> {
    let secret = secret.filter(|s| s.len() >= MIN_SECRET_BYTES)?;
    Some(format!(
        "{SINK_AUTH_SCHEME} {timestamp}.{}",
        signature_hex(secret, timestamp, body)
    ))
}

pub fn verify(
    secret: Option<&[u8]>,
    authorization: Option<&str>,
    body: &[u8],
    now_unix: u64,
) -> Result<(), SinkError> {
    let Some(secret) = secret.filter(|s| s.len() >= MIN_SECRET_BYTES) else {
        return Err(SinkError::NotConfigured);
    };
    let Some(header) = authorization else {
        return Err(SinkError::Unauthorized);
    };
    let Some(credentials) = header.strip_prefix(SINK_AUTH_SCHEME) else {
        return Err(SinkError::Unauthorized);
    };
    let Some(credentials) = credentials.strip_prefix(' ') else {
        return Err(SinkError::Unauthorized);
    };
    let Some((timestamp_text, signature)) = credentials.split_once('.') else {
        return Err(SinkError::Unauthorized);
    };
    let Ok(timestamp) = timestamp_text.parse::<u64>() else {
        return Err(SinkError::Unauthorized);
    };
    if timestamp_text != timestamp.to_string()
        || now_unix.abs_diff(timestamp) > MAX_TIMESTAMP_SKEW_SECS
    {
        return Err(SinkError::Unauthorized);
    }
    let expected = signature_hex(secret, timestamp, body);
    if expected.as_bytes().ct_eq(signature.as_bytes()).into() {
        Ok(())
    } else {
        Err(SinkError::Unauthorized)
    }
}

pub fn parse_batch(body: &[u8]) -> Result<Vec<WindowReport>, SinkError> {
    if body.len() > MAX_BATCH_BODY_BYTES {
        return Err(SinkError::Malformed);
    }
    let batch: FlushBatch = serde_json::from_slice(body).map_err(|_| SinkError::Malformed)?;
    if batch.windows.len() > MAX_BATCH_WINDOWS {
        return Err(SinkError::Malformed);
    }
    let mut play_ids = HashSet::with_capacity(batch.windows.len());
    for window in &batch.windows {
        if !play_ids.insert(window.play_id.as_str()) {
            return Err(SinkError::Malformed);
        }
    }
    Ok(batch.windows)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"meter-sink-test-secret-32-bytes!!";
    const NOW: u64 = 1_893_456_000;

    #[test]
    fn signing_matches_the_shared_vector() {
        let header = authorization_header(Some(SECRET), NOW, br#"{"windows":[]}"#).expect("signs");
        assert_eq!(
            header,
            "MeterSink 1893456000.\
             c4fd315da275680a274b8d3001f8df5e1633c11864cf0daf6dc65ecfab0ea3bb"
        );
    }

    #[test]
    fn verify_accepts_fresh_and_refuses_the_rest() {
        let body = br#"{"windows":[]}"#;
        let header = authorization_header(Some(SECRET), NOW, body).expect("signs");
        assert_eq!(verify(Some(SECRET), Some(&header), body, NOW), Ok(()));
        assert_eq!(
            verify(
                Some(SECRET),
                Some(&header),
                body,
                NOW + MAX_TIMESTAMP_SKEW_SECS
            ),
            Ok(())
        );
        assert_eq!(
            verify(
                Some(SECRET),
                Some(&header),
                body,
                NOW + MAX_TIMESTAMP_SKEW_SECS + 1
            ),
            Err(SinkError::Unauthorized)
        );
        assert_eq!(
            verify(
                Some(SECRET),
                Some(&header),
                body,
                NOW - MAX_TIMESTAMP_SKEW_SECS - 1
            ),
            Err(SinkError::Unauthorized)
        );
        assert_eq!(
            verify(Some(SECRET), Some(&header), br#"{"windows":[1]}"#, NOW),
            Err(SinkError::Unauthorized)
        );
        assert_eq!(
            verify(
                Some(b"another-meter-sink-secret-32-byte"),
                Some(&header),
                body,
                NOW
            ),
            Err(SinkError::Unauthorized)
        );
        for bad in [
            None,
            Some(""),
            Some("Bearer x"),
            Some("MeterSink "),
            Some("MeterSink soon.00"),
            Some("MeterSink 1893456000"),
        ] {
            assert_eq!(
                verify(Some(SECRET), bad, body, NOW),
                Err(SinkError::Unauthorized),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn verify_fails_closed_without_a_provisioned_secret() {
        let body = br#"{"windows":[]}"#;
        let header = authorization_header(Some(SECRET), NOW, body).expect("signs");
        assert_eq!(
            verify(None, Some(&header), body, NOW),
            Err(SinkError::NotConfigured)
        );
        assert_eq!(
            verify(Some(b"short"), Some(&header), body, NOW),
            Err(SinkError::NotConfigured)
        );
        assert!(authorization_header(None, NOW, body).is_none());
        assert!(authorization_header(Some(b"short"), NOW, body).is_none());
    }

    #[test]
    fn parse_batch_bounds_and_shapes() {
        let one = br#"{"windows":[{"user_id":"u1","track_id":"t1","play_id":"p1",
            "union_bytes":42,"file_bytes":1000,"started_at":7}]}"#;
        let windows = parse_batch(one).expect("parses");
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].union_bytes, 42);
        assert_eq!(windows[0].file_bytes, Some(1000));
        let null_file = br#"{"windows":[{"user_id":"u1","track_id":"t1","play_id":"p1",
            "union_bytes":42,"file_bytes":null,"started_at":7}]}"#;
        assert_eq!(parse_batch(null_file).expect("parses")[0].file_bytes, None);
        let extra = br#"{"windows":[{"user_id":"u1","track_id":"t1","play_id":"p1",
            "union_bytes":42,"file_bytes":null,"started_at":7,"seconds":9}]}"#;
        assert_eq!(parse_batch(extra), Err(SinkError::Malformed));
        assert_eq!(parse_batch(b"not json"), Err(SinkError::Malformed));
        assert_eq!(parse_batch(br#"{"windows":[]}"#), Ok(vec![]));
    }

    #[test]
    fn uuid_shape_gate() {
        assert!(is_uuid_shaped("3f6f1b2a-9c4d-4e5f-8a7b-1c2d3e4f5a6b"));
        assert!(is_uuid_shaped("3F6F1B2A-9C4D-4E5F-8A7B-1C2D3E4F5A6B"));
        for bad in [
            "track-1",
            "",
            "3f6f1b2a9c4d4e5f8a7b1c2d3e4f5a6b",
            "3f6f1b2a-9c4d-4e5f-8a7b-1c2d3e4f5a6",
            "zf6f1b2a-9c4d-4e5f-8a7b-1c2d3e4f5a6b",
        ] {
            assert!(!is_uuid_shaped(bad), "{bad}");
        }
    }

    #[test]
    fn constants_are_pinned() {
        assert_eq!(METER_SINK_SECRET_VAR, "METER_SINK_SECRET");
        assert_eq!(SINK_PATH, "/internal/v1/play-windows");
        assert_eq!(SINK_AUTH_SCHEME, "MeterSink");
        assert_eq!(MIN_SECRET_BYTES, 32);
        assert_eq!(MAX_TIMESTAMP_SKEW_SECS, 300);
        assert_eq!(MAX_BATCH_WINDOWS, 64);
    }
}
