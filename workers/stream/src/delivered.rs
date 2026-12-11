use serde::{Deserialize, Serialize};

use crate::meter::is_valid_key_field;
use crate::probe::{ProbeError, ProbeReply, MAX_USER_ID_LEN};

pub const MAX_DELIVERED_REQUEST_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveredInterval {
    pub user_id: String,
    pub play_id: String,
    pub track_id: String,
    pub start: u64,
    pub end: u64,
    #[serde(default)]
    pub file_bytes: Option<u64>,
}

impl DeliveredInterval {
    pub fn len(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }
}

pub trait DeliveredSink {
    fn delivered(&mut self, interval: DeliveredInterval);
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct VecDeliveredSink(pub Vec<DeliveredInterval>);

impl DeliveredSink for VecDeliveredSink {
    fn delivered(&mut self, interval: DeliveredInterval) {
        self.0.push(interval);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveredReply {
    pub status: u16,
    pub body: String,
    pub retry_after_secs: Option<u64>,
}

impl From<Result<(), ProbeError>> for DeliveredReply {
    fn from(result: Result<(), ProbeError>) -> Self {
        match result {
            Ok(()) => DeliveredReply {
                status: 202,
                body: r#"{"accepted":true}"#.to_string(),
                retry_after_secs: None,
            },
            Err(error) => DeliveredReply {
                status: error.status(),
                body: serde_json::json!({ "error": error.code() }).to_string(),
                retry_after_secs: error.retry_after_secs(),
            },
        }
    }
}

pub fn parse_delivered_report(
    body: &[u8],
    pool_user: &str,
) -> Result<DeliveredInterval, ProbeError> {
    if body.len() > MAX_DELIVERED_REQUEST_BYTES {
        return Err(ProbeError::TooLarge);
    }
    let report: DeliveredInterval = serde_json::from_slice(body)
        .map_err(|_| ProbeError::BadRequest("body must be a delivered report"))?;
    validate_delivered(&report, pool_user)?;
    Ok(report)
}

pub fn validate_delivered(report: &DeliveredInterval, pool_user: &str) -> Result<(), ProbeError> {
    debug_assert_eq!(MAX_USER_ID_LEN, 128);
    if !is_valid_key_field(&report.user_id, MAX_USER_ID_LEN) {
        return Err(ProbeError::BadRequest("invalid user_id"));
    }
    if report.user_id != pool_user {
        return Err(ProbeError::BadRequest("report is for another user's pool"));
    }
    if !is_valid_key_field(&report.play_id, 512) || !is_valid_key_field(&report.track_id, 512) {
        return Err(ProbeError::BadRequest("invalid play_id or track_id"));
    }
    if report.is_empty() {
        return Err(ProbeError::BadRequest("empty delivered interval"));
    }
    if let Some(file_bytes) = report.file_bytes {
        if file_bytes < report.end || file_bytes > i64::MAX as u64 {
            return Err(ProbeError::BadRequest("impossible file_bytes"));
        }
    }
    Ok(())
}

pub fn serve_delivered(pool_user: &str, body: &[u8]) -> DeliveredReply {
    DeliveredReply::from(parse_delivered_report(body, pool_user).map(|_| ()))
}

impl From<DeliveredReply> for ProbeReply {
    fn from(reply: DeliveredReply) -> Self {
        ProbeReply {
            status: reply.status,
            body: reply.body,
            retry_after_secs: reply.retry_after_secs,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report_body(user: &str, play: &str, track: &str, start: u64, end: u64) -> Vec<u8> {
        serde_json::json!({
            "user_id": user,
            "play_id": play,
            "track_id": track,
            "start": start,
            "end": end,
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn valid_report_for_the_owner_parses() {
        let parsed = parse_delivered_report(
            &report_body("user-1", "play-7", "track-9", 10, 25),
            "user-1",
        )
        .expect("valid report");
        assert_eq!(parsed.len(), 15);
        assert!(!parsed.is_empty());
        assert_eq!(parsed.play_id, "play-7");
    }

    #[test]
    fn report_for_another_users_pool_is_refused() {
        let err =
            parse_delivered_report(&report_body("user-2", "play-7", "track-9", 0, 1), "user-1")
                .expect_err("foreign report must refuse");
        assert_eq!(err.status(), 400);
    }

    #[test]
    fn empty_or_inverted_intervals_are_refused() {
        for (start, end) in [(5, 5), (9, 5), (0, 0)] {
            assert!(
                parse_delivered_report(
                    &report_body("user-1", "play-7", "track-9", start, end),
                    "user-1"
                )
                .is_err(),
                "[{start}, {end})"
            );
        }
    }

    #[test]
    fn unmeterable_ids_are_refused() {
        for (play, track) in [
            ("play:7", "track-9"),
            ("play-7", "track 9"),
            ("", "track-9"),
        ] {
            assert!(
                parse_delivered_report(&report_body("user-1", play, track, 0, 1), "user-1")
                    .is_err(),
                "play={play:?} track={track:?}"
            );
        }
    }

    #[test]
    fn unmeterable_user_ids_are_refused() {
        for bad_user in ["user:1", "user 1", "", &"u".repeat(129)] {
            assert!(
                parse_delivered_report(&report_body(bad_user, "play-7", "track-9", 0, 1), bad_user)
                    .is_err(),
                "user={bad_user:?}"
            );
        }
    }

    #[test]
    fn oversized_and_garbage_bodies_are_refused() {
        assert_eq!(
            parse_delivered_report(&vec![b'x'; MAX_DELIVERED_REQUEST_BYTES + 1], "user-1")
                .expect_err("too large")
                .status(),
            413
        );
        assert!(parse_delivered_report(b"not json", "user-1").is_err());
        assert!(parse_delivered_report(b"{}", "user-1").is_err());
    }

    #[test]
    fn file_bytes_is_optional_and_must_be_possible() {
        let parsed =
            parse_delivered_report(&report_body("user-1", "play-7", "track-9", 0, 25), "user-1")
                .expect("legacy shape");
        assert_eq!(parsed.file_bytes, None);
        for (file_bytes, ok) in [(1_000u64, true), (25, true), (24, false), (0, false)] {
            let body = serde_json::json!({
                "user_id": "user-1",
                "play_id": "play-7",
                "track_id": "track-9",
                "start": 0,
                "end": 25,
                "file_bytes": file_bytes,
            })
            .to_string()
            .into_bytes();
            let parsed = parse_delivered_report(&body, "user-1");
            assert_eq!(parsed.is_ok(), ok, "file_bytes={file_bytes}");
            if ok {
                assert_eq!(parsed.expect("ok").file_bytes, Some(file_bytes));
            }
        }
    }

    #[test]
    fn serve_delivered_acknowledges_with_202() {
        let reply = serve_delivered("user-1", &report_body("user-1", "play-7", "track-9", 0, 3));
        assert_eq!(reply.status, 202);
        assert_eq!(reply.body, r#"{"accepted":true}"#);
        let refused = serve_delivered("user-1", &report_body("user-2", "play-7", "track-9", 0, 3));
        assert_eq!(refused.status, 400);
        assert_eq!(refused.body, r#"{"error":"bad_request"}"#);
    }
}
