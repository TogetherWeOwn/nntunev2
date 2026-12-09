//! The per-account listening clock: one bucket per lease slot that refills
//! one audio-millisecond per wall-millisecond, so over any interval the
//! server releases at most the elapsed time plus the bucket's burst.
//!
//! Portable core of `POST /admit` on the `NntpPool` Durable Object. The
//! buckets live in DO memory only; an eviction refills them to full.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::delivered::{validate_delivered, DeliveredInterval, MAX_DELIVERED_REQUEST_BYTES};
use crate::meter::is_valid_key_field;
use crate::probe::{ProbeError, ProbeReply};
use crate::trace::LogFields;

/// Audio-milliseconds a full bucket holds: the burst a skip run can use.
pub const BUCKET_CAP_MS: u32 = 60_000;
/// Slots an account can hold (`MAX_LEASE_SLOTS` in `workers/api/src/playback.rs`).
pub const MAX_SLOTS: u32 = 64;
/// Error code of the `429` an enforcing caller gets when the bucket is short.
pub const EXHAUSTED_CODE: &str = "piece_budget_exhausted";
/// An admit envelope: its own fields plus one delivered interval.
pub const MAX_ADMIT_REQUEST_BYTES: usize = 2 * MAX_DELIVERED_REQUEST_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admit {
    Granted,
    /// Wait this long, then ask again: the shortfall.
    Exhausted {
        retry_after_ms: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bucket {
    bucket_ms: u32,
    last_ms: u64,
}

impl Bucket {
    pub fn full(now_ms: u64) -> Self {
        Self {
            bucket_ms: BUCKET_CAP_MS,
            last_ms: now_ms,
        }
    }

    /// Refill from the elapsed time, then debit `cost_ms` if it is covered.
    /// An exhausted bucket is left as refilled.
    pub fn admit(&mut self, now_ms: u64, cost_ms: u64) -> Admit {
        let gained = now_ms.saturating_sub(self.last_ms);
        let refilled = u64::from(self.bucket_ms).saturating_add(gained);
        self.bucket_ms =
            u32::try_from(refilled.min(u64::from(BUCKET_CAP_MS))).unwrap_or(BUCKET_CAP_MS);
        self.last_ms = self.last_ms.max(now_ms);
        match u32::try_from(cost_ms)
            .ok()
            .filter(|cost| *cost <= self.bucket_ms)
        {
            Some(cost) => {
                self.bucket_ms -= cost;
                Admit::Granted
            }
            // A cost above the cap is never grantable, so the wait is capped too.
            None => Admit::Exhausted {
                retry_after_ms: cost_ms.min(u64::from(BUCKET_CAP_MS)) - u64::from(self.bucket_ms),
            },
        }
    }
}

/// Audio-milliseconds a byte range holds: `ceil(bytes * duration / plaintext)`,
/// the meter's own conversion.
pub fn range_cost_ms(bytes: u64, duration_ms: u64, plaintext_bytes: u64) -> u64 {
    let cost =
        (u128::from(bytes) * u128::from(duration_ms)).div_ceil(u128::from(plaintext_bytes.max(1)));
    u64::try_from(cost).unwrap_or(u64::MAX)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmitRequest {
    pub slot: u32,
    pub play_id: String,
    pub cost_ms: u64,
    /// Refuse (`429`) when the bucket is short. Off, the debit still happens.
    pub enforce: bool,
    /// Recorded into the meter book in the same call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered: Option<DeliveredInterval>,
}

/// Parse and validate one admit body for the pool owned by `pool_user`.
pub fn parse_admit_request(body: &[u8], pool_user: &str) -> Result<AdmitRequest, ProbeError> {
    if body.len() > MAX_ADMIT_REQUEST_BYTES {
        return Err(ProbeError::TooLarge);
    }
    let request: AdmitRequest = serde_json::from_slice(body)
        .map_err(|_| ProbeError::BadRequest("body must be an admit request"))?;
    if request.slot >= MAX_SLOTS || !is_valid_key_field(&request.play_id, 512) {
        return Err(ProbeError::BadRequest("invalid slot or play_id"));
    }
    if let Some(interval) = &request.delivered {
        validate_delivered(interval, pool_user)?;
        if interval.play_id != request.play_id {
            return Err(ProbeError::BadRequest("report is for another play"));
        }
    }
    Ok(request)
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmitReply {
    pub granted: bool,
    /// The bucket could not cover the cost, whether or not the call enforced.
    pub would_refuse: bool,
    pub retry_after_ms: u64,
    /// What the bucket holds after this call.
    pub bucket_ms: u32,
}

impl From<AdmitReply> for ProbeReply {
    fn from(reply: AdmitReply) -> Self {
        if reply.granted {
            return ProbeReply {
                status: 200,
                body: serde_json::to_string(&reply).unwrap_or_default(),
                retry_after_secs: None,
            };
        }
        ProbeReply {
            status: 429,
            body: serde_json::json!({ "error": EXHAUSTED_CODE }).to_string(),
            retry_after_secs: Some(reply.retry_after_ms.div_ceil(1_000).max(1)),
        }
    }
}

/// The buckets of one account, by lease slot. `parse_admit_request` bounds
/// the slot, so the map never holds more than [`MAX_SLOTS`] entries.
#[derive(Debug, Default)]
pub struct Clocks(BTreeMap<u32, Bucket>);

impl Clocks {
    /// Whether an enforcing call would be refused, without spending anything.
    pub fn would_refuse(&self, now_ms: u64, request: &AdmitRequest) -> bool {
        let mut bucket = self
            .0
            .get(&request.slot)
            .copied()
            .unwrap_or_else(|| Bucket::full(now_ms));
        matches!(
            bucket.admit(now_ms, request.cost_ms),
            Admit::Exhausted { .. }
        )
    }

    pub fn admit(&mut self, now_ms: u64, request: &AdmitRequest) -> AdmitReply {
        let bucket = self
            .0
            .entry(request.slot)
            .or_insert_with(|| Bucket::full(now_ms));
        let (would_refuse, retry_after_ms) = match bucket.admit(now_ms, request.cost_ms) {
            Admit::Granted => (false, 0),
            Admit::Exhausted { retry_after_ms } => (true, retry_after_ms),
        };
        // Log-only still spends what was served, so the log shows the real pace.
        if would_refuse && !request.enforce {
            bucket.bucket_ms = 0;
        }
        AdmitReply {
            granted: !(would_refuse && request.enforce),
            would_refuse,
            retry_after_ms,
            bucket_ms: bucket.bucket_ms,
        }
    }
}

/// The one log line per range response on the log-only lane.
pub fn log_fields(request: &AdmitRequest, reply: &AdmitReply) -> Option<LogFields> {
    let mut fields = LogFields::new();
    fields.insert_uint("slot", u64::from(request.slot)).ok()?;
    fields.insert_str("play_id", &request.play_id).ok()?;
    fields.insert_uint("cost_ms", request.cost_ms).ok()?;
    fields
        .insert_bool("would_refuse", reply.would_refuse)
        .ok()?;
    fields
        .insert_uint("bucket_ms", u64::from(reply.bucket_ms))
        .ok()?;
    Some(fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIECE_MS: u64 = 10_000;

    fn request(slot: u32, cost_ms: u64, enforce: bool) -> AdmitRequest {
        AdmitRequest {
            slot,
            play_id: "private_play".into(),
            cost_ms,
            enforce,
            delivered: None,
        }
    }

    #[test]
    fn a_greedy_client_is_never_released_more_than_elapsed_plus_the_burst() {
        let mut bucket = Bucket::full(0);
        let (mut now, mut released) = (0u64, 0u64);
        while now < 3_600_000 {
            match bucket.admit(now, PIECE_MS) {
                Admit::Granted => released += PIECE_MS,
                Admit::Exhausted { retry_after_ms } => now += retry_after_ms,
            }
            assert!(
                released <= now + u64::from(BUCKET_CAP_MS),
                "{released} at {now}"
            );
        }
        assert!(
            released >= now,
            "the clock must not starve a client that waits as told"
        );
    }

    #[test]
    fn skips_burn_the_burst_then_run_at_listening_pace_with_the_exact_shortfall() {
        let mut bucket = Bucket::full(0);
        for _ in 0..6 {
            assert_eq!(bucket.admit(0, PIECE_MS), Admit::Granted);
        }
        assert_eq!(
            bucket.admit(0, PIECE_MS),
            Admit::Exhausted {
                retry_after_ms: 10_000
            }
        );
        assert_eq!(
            bucket.admit(4_000, PIECE_MS),
            Admit::Exhausted {
                retry_after_ms: 6_000
            }
        );
        assert_eq!(bucket.admit(10_000, PIECE_MS), Admit::Granted);
        assert_eq!(
            bucket.admit(10_000, PIECE_MS),
            Admit::Exhausted {
                retry_after_ms: 10_000
            }
        );
    }

    #[test]
    fn cost_follows_the_meters_byte_to_audio_conversion() {
        let (size, duration) = (30 * 1024 * 1024, 300_000);
        assert_eq!(range_cost_ms(4 * 1024 * 1024, duration, size), 40_000);
        assert_eq!(range_cost_ms(size, duration, size), duration);
        assert_eq!(range_cost_ms(1, duration, size), 1);
        assert_eq!(range_cost_ms(u64::MAX, u64::MAX, 1), u64::MAX);
    }

    #[test]
    fn log_only_never_refuses_enforcing_answers_429_and_slots_are_separate() {
        let mut clocks = Clocks::default();
        let big = u64::from(BUCKET_CAP_MS) + 1;
        let log_only = clocks.admit(0, &request(0, big, false));
        assert!(log_only.granted && log_only.would_refuse);
        assert_eq!(log_only.bucket_ms, 0);
        assert_eq!(ProbeReply::from(log_only).status, 200);

        let refused = clocks.admit(0, &request(0, 1_500, true));
        assert!(!refused.granted && refused.would_refuse);
        let reply = ProbeReply::from(refused);
        assert_eq!((reply.status, reply.retry_after_secs), (429, Some(2)));
        assert_eq!(reply.body, r#"{"error":"piece_budget_exhausted"}"#);

        let other = clocks.admit(0, &request(1, PIECE_MS, true));
        assert!(other.granted && !other.would_refuse);
        assert_eq!(other.bucket_ms, BUCKET_CAP_MS - 10_000);
        assert!(log_fields(&request(1, PIECE_MS, true), &other).is_some());
    }

    #[test]
    fn admit_bodies_are_validated_like_delivered_reports() {
        let body = |slot: u64, play: &str, delivered: serde_json::Value| {
            serde_json::json!({
                "slot": slot, "play_id": play, "cost_ms": 10_000, "enforce": false,
                "delivered": delivered,
            })
            .to_string()
            .into_bytes()
        };
        let interval = |user: &str, play: &str| {
            serde_json::json!({
                "user_id": user, "play_id": play, "track_id": "track-9", "start": 0, "end": 5,
            })
        };
        let ok = |bytes: Vec<u8>| parse_admit_request(&bytes, "user-1");
        assert!(ok(body(63, "p1", serde_json::Value::Null)).is_ok());
        assert!(ok(body(0, "p1", interval("user-1", "p1"))).is_ok());
        for bad in [
            body(64, "p1", serde_json::Value::Null),
            body(0, "p:1", serde_json::Value::Null),
            body(0, "p1", interval("user-2", "p1")),
            body(0, "p1", interval("user-1", "p2")),
            br#"{"slot":0,"play_id":"p1","cost_ms":1,"enforce":false,"extra":1}"#.to_vec(),
        ] {
            assert_eq!(ok(bad).expect_err("refused").status(), 400);
        }
        assert_eq!(
            ok(vec![b'x'; MAX_ADMIT_REQUEST_BYTES + 1])
                .expect_err("refused")
                .status(),
            413
        );
    }

    #[test]
    fn an_ungrantable_cost_waits_at_most_for_a_full_bucket_and_time_never_runs_backwards() {
        let mut bucket = Bucket::full(10_000);
        assert_eq!(
            bucket.admit(10_000, 70_000),
            Admit::Exhausted { retry_after_ms: 0 }
        );
        assert_eq!(bucket.admit(5_000, 30_000), Admit::Granted);
        assert_eq!(bucket.admit(5_000, 30_000), Admit::Granted);
        assert_eq!(
            bucket.admit(5_000, 1),
            Admit::Exhausted { retry_after_ms: 1 }
        );
    }
}
