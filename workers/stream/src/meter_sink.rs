use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::delivered::DeliveredInterval;
use crate::grant::hmac_sha256;
use crate::meter::{derive_play_idempotency_key, is_valid_key_field};

pub const SINK_PATH: &str = "/internal/v1/play-windows";
pub const SINK_AUTH_SCHEME: &str = "MeterSink";
pub const METER_SINK_SECRET_VAR: &str = "METER_SINK_SECRET";
pub const MIN_SECRET_BYTES: usize = 32;
pub const MAX_BATCH_WINDOWS: usize = 64;
pub const MAX_BATCH_BODY_BYTES: usize = 16 * 1024;
const MAX_ACK_BODY_BYTES: usize = 64 * 1024;
pub const MAX_TRACKED_PLAYS: usize = 128;
pub const MAX_UNION_SPANS: usize = 4096;
pub const FLUSHED_RETENTION_SECS: u64 = 3600;
pub const METER_BOOK_KEY: &str = "meter_book_v1";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntervalUnion {
    spans: Vec<(u64, u64)>,
}

impl IntervalUnion {
    pub fn add(&mut self, start: u64, end: u64) {
        if end <= start {
            return;
        }
        let lo = self.spans.partition_point(|&(_, e)| e < start);
        let hi = self.spans.partition_point(|&(s, _)| s <= end);
        if lo == hi {
            if self.spans.len() >= MAX_UNION_SPANS {
                return;
            }
            self.spans.insert(lo, (start, end));
            return;
        }
        let merged = (start.min(self.spans[lo].0), end.max(self.spans[hi - 1].1));
        self.spans.splice(lo..hi, [merged]);
    }

    pub fn total_bytes(&self) -> u64 {
        self.spans.iter().map(|(s, e)| e - s).sum()
    }

    pub fn span_count(&self) -> usize {
        self.spans.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayMeter {
    pub track_id: String,
    pub union: IntervalUnion,
    pub file_bytes: Option<u64>,
    pub started_at: u64,
    pub updated_at: u64,
    pub flushed_bytes: u64,
}

impl PlayMeter {
    fn pending(&self) -> bool {
        self.union.total_bytes() > self.flushed_bytes
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeterBook {
    pub user_id: String,
    pub plays: BTreeMap<String, PlayMeter>,
}

impl MeterBook {
    pub fn new(user_id: &str) -> Self {
        Self {
            user_id: user_id.to_string(),
            plays: BTreeMap::new(),
        }
    }

    pub fn record(&mut self, interval: &DeliveredInterval, now_unix: u64) -> bool {
        if interval.user_id != self.user_id
            || interval.is_empty()
            || interval.file_bytes.is_some_and(|size| size < interval.end)
            || derive_play_idempotency_key(&interval.user_id, &interval.track_id, &interval.play_id)
                .is_err()
        {
            return false;
        }
        if let Some(play) = self.plays.get_mut(&interval.play_id) {
            if play.track_id != interval.track_id {
                return false;
            }
            play.union.add(interval.start, interval.end);
            if interval.file_bytes.is_some() {
                play.file_bytes = interval.file_bytes;
            }
            play.updated_at = now_unix;
            return true;
        }
        if self.plays.len() >= MAX_TRACKED_PLAYS {
            self.evict_flushed(now_unix);
            if self.plays.len() >= MAX_TRACKED_PLAYS && !self.evict_idlest_flushed() {
                return false;
            }
        }
        let mut union = IntervalUnion::default();
        union.add(interval.start, interval.end);
        self.plays.insert(
            interval.play_id.clone(),
            PlayMeter {
                track_id: interval.track_id.clone(),
                union,
                file_bytes: interval.file_bytes,
                started_at: now_unix,
                updated_at: now_unix,
                flushed_bytes: 0,
            },
        );
        true
    }

    /// The api holds an acknowledged play's bytes; its slot only merges later
    /// ranges into them, so the play idle longest gives way to a new one.
    fn evict_idlest_flushed(&mut self) -> bool {
        let idlest = (self.plays.iter().filter(|(_, p)| !p.pending()))
            .min_by_key(|(_, p)| p.updated_at)
            .map(|(id, _)| id.clone());
        idlest.and_then(|id| self.plays.remove(&id)).is_some()
    }

    pub fn pending_windows(&self) -> Vec<WindowReport> {
        let mut pending: Vec<(&String, &PlayMeter)> =
            self.plays.iter().filter(|(_, p)| p.pending()).collect();
        pending.sort_by_key(|(_, p)| p.started_at);
        let mut windows: Vec<WindowReport> = Vec::new();
        for (play_id, play) in pending {
            if derive_play_idempotency_key(&self.user_id, &play.track_id, play_id).is_err() {
                continue;
            }
            let window = WindowReport {
                user_id: self.user_id.clone(),
                track_id: play.track_id.clone(),
                play_id: play_id.clone(),
                union_bytes: play.union.total_bytes(),
                file_bytes: play.file_bytes,
                started_at: play.started_at,
            };
            windows.push(window);
            if batch_body(&windows).is_none() {
                windows.pop();
                break;
            }
        }
        windows
    }

    pub fn has_pending(&self) -> bool {
        self.plays.values().any(PlayMeter::pending)
    }

    pub fn mark_flushed(&mut self, sent: &[WindowReport], terminal_play_ids: &[String]) {
        for window in sent {
            if window.user_id != self.user_id || !terminal_play_ids.contains(&window.play_id) {
                continue;
            }
            if let Some(play) = self.plays.get_mut(&window.play_id) {
                if play.track_id != window.track_id || play.started_at != window.started_at {
                    continue;
                }
                play.flushed_bytes = play
                    .flushed_bytes
                    .max(window.union_bytes.min(play.union.total_bytes()));
            }
        }
    }

    pub fn evict_flushed(&mut self, now_unix: u64) {
        self.plays.retain(|_, play| {
            play.pending() || now_unix.saturating_sub(play.updated_at) <= FLUSHED_RETENTION_SECS
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowReport {
    pub user_id: String,
    pub track_id: String,
    pub play_id: String,
    pub union_bytes: u64,
    pub file_bytes: Option<u64>,
    pub started_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlushBatch {
    pub windows: Vec<WindowReport>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct FlushAck {
    #[serde(default)]
    pub accepted: Vec<String>,
    #[serde(default)]
    pub fenced: Vec<String>,
    #[serde(default)]
    pub rejected: Vec<String>,
}

impl FlushAck {
    pub fn terminal_play_ids(&self) -> Vec<String> {
        let mut ids = self.accepted.clone();
        ids.extend(self.fenced.iter().cloned());
        ids.extend(self.rejected.iter().cloned());
        ids
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from_digit(u32::from(byte >> 4), 16).expect("hex digit"));
        out.push(char::from_digit(u32::from(byte & 0x0f), 16).expect("hex digit"));
    }
    out
}

pub fn authorization_header(secret: Option<&[u8]>, now_unix: u64, body: &[u8]) -> Option<String> {
    let secret = secret.filter(|s| s.len() >= MIN_SECRET_BYTES)?;
    let mut signed = Vec::with_capacity(body.len() + 24);
    signed.extend_from_slice(now_unix.to_string().as_bytes());
    signed.push(b'.');
    signed.extend_from_slice(body);
    let mac = hmac_sha256(secret, &signed);
    Some(format!("{SINK_AUTH_SCHEME} {now_unix}.{}", hex_lower(&mac)))
}

pub fn batch_body(windows: &[WindowReport]) -> Option<Vec<u8>> {
    if windows.len() > MAX_BATCH_WINDOWS {
        return None;
    }
    let body = serde_json::to_vec(&FlushBatch {
        windows: windows.to_vec(),
    })
    .ok()?;
    (body.len() <= MAX_BATCH_BODY_BYTES).then_some(body)
}

pub fn parse_ack(body: &[u8]) -> Option<FlushAck> {
    if body.len() > MAX_ACK_BODY_BYTES {
        return None;
    }
    let ack: FlushAck = serde_json::from_slice(body).ok()?;
    let mut ids = BTreeSet::new();
    for id in ack.accepted.iter().chain(&ack.fenced).chain(&ack.rejected) {
        if ids.len() == MAX_BATCH_WINDOWS || !is_valid_key_field(id, 512) || !ids.insert(id) {
            return None;
        }
    }
    Some(ack)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"meter-sink-test-secret-32-bytes!!";

    fn interval(play: &str, track: &str, start: u64, end: u64) -> DeliveredInterval {
        DeliveredInterval {
            user_id: "user-1".to_string(),
            play_id: play.to_string(),
            track_id: track.to_string(),
            start,
            end,
            file_bytes: Some(100_000),
        }
    }

    #[test]
    fn union_merges_overlap_adjacency_and_duplicates() {
        let mut union = IntervalUnion::default();
        union.add(0, 100);
        union.add(50, 150);
        union.add(150, 200);
        assert_eq!(union.total_bytes(), 200);
        assert_eq!(union.span_count(), 1);
        union.add(0, 200);
        union.add(40, 60);
        assert_eq!(union.total_bytes(), 200);
        union.add(500, 650);
        assert_eq!(union.total_bytes(), 350);
        assert_eq!(union.span_count(), 2);
        union.add(190, 510);
        assert_eq!(union.total_bytes(), 650);
        assert_eq!(union.span_count(), 1);
        union.add(10, 10);
        union.add(10, 5);
        assert_eq!(union.total_bytes(), 650);
    }

    #[test]
    fn record_refuses_foreign_users_and_track_mismatch() {
        let mut book = MeterBook::new("user-1");
        let mut foreign = interval("play-1", "track-1", 0, 10);
        foreign.user_id = "user-2".to_string();
        assert!(!book.record(&foreign, 100));
        assert!(book.record(&interval("play-1", "track-1", 0, 10), 100));
        assert!(!book.record(&interval("play-1", "track-2", 10, 20), 101));
        assert_eq!(book.pending_windows()[0].union_bytes, 10);
    }

    #[test]
    fn flush_marks_terminal_and_keeps_the_rest_pending() {
        let mut book = MeterBook::new("user-1");
        assert!(book.record(&interval("play-1", "track-1", 0, 100), 100));
        assert!(book.record(&interval("play-2", "track-1", 0, 50), 101));
        let sent = book.pending_windows();
        assert_eq!(sent.len(), 2);
        book.mark_flushed(&sent, &["play-1".to_string()]);
        let pending = book.pending_windows();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].play_id, "play-2");
        assert!(book.record(&interval("play-1", "track-1", 100, 140), 200));
        let pending = book.pending_windows();
        assert_eq!(pending.len(), 2);
        assert_eq!(
            pending
                .iter()
                .find(|w| w.play_id == "play-1")
                .expect("play-1 pending")
                .union_bytes,
            140
        );
    }

    #[test]
    fn signing_matches_the_shared_vector() {
        let header =
            authorization_header(Some(SECRET), 1_893_456_000, br#"{"windows":[]}"#).expect("signs");
        assert_eq!(
            header,
            "MeterSink 1893456000.\
             c4fd315da275680a274b8d3001f8df5e1633c11864cf0daf6dc65ecfab0ea3bb"
        );
        assert_eq!(
            batch_body(&[]).expect("serializes"),
            br#"{"windows":[]}"#.to_vec()
        );
    }

    #[test]
    fn signing_refuses_short_or_absent_secrets() {
        assert!(authorization_header(None, 1, b"{}").is_none());
        assert!(authorization_header(Some(b"short"), 1, b"{}").is_none());
        assert!(authorization_header(Some(SECRET), 1, b"{}").is_some());
    }

    #[test]
    fn ack_terminal_ids_span_all_dispositions() {
        let ack =
            parse_ack(br#"{"accepted":["p1"],"fenced":["p2"],"rejected":["p3"]}"#).expect("parses");
        assert_eq!(ack.terminal_play_ids(), ["p1", "p2", "p3"]);
        assert!(parse_ack(b"not json").is_none());
        assert_eq!(parse_ack(b"{}"), Some(FlushAck::default()));
    }

    #[test]
    fn batches_pack_by_serialized_bytes_not_just_count() {
        let wide = "t".repeat(512);
        let mut book = MeterBook::new("user-1");
        for i in 0..64u64 {
            let play_id = format!("{i:03}-{}", "p".repeat(508));
            assert_eq!(play_id.len(), 512);
            assert!(book.record(&interval(&play_id, &wide, 0, 100), 100 + i));
        }
        let sent = book.pending_windows();
        assert!(!sent.is_empty(), "a byte-packed batch always advances");
        assert!(sent.len() < 64, "the byte cap binds before the count cap");
        let body = batch_body(&sent).expect("batch serializes");
        assert!(
            body.len() <= MAX_BATCH_BODY_BYTES,
            "batch body {} exceeds {}",
            body.len(),
            MAX_BATCH_BODY_BYTES
        );
        let terminal: Vec<String> = sent.iter().map(|w| w.play_id.clone()).collect();
        book.mark_flushed(&sent, &terminal);
        let next = book.pending_windows();
        assert!(!next.is_empty());
        assert!(next.iter().all(|w| !terminal.contains(&w.play_id)));
        let body = batch_body(&next).expect("batch serializes");
        assert!(body.len() <= MAX_BATCH_BODY_BYTES);
    }

    #[test]
    fn ack_applied_to_a_fresh_book_keeps_midflight_bytes_pending() {
        let mut persisted = MeterBook::new("user-1");
        assert!(persisted.record(&interval("play-1", "track-1", 0, 100), 100));
        let sent = persisted.pending_windows();
        assert!(persisted.record(&interval("play-1", "track-1", 100, 200), 105));
        persisted.mark_flushed(&sent, &["play-1".to_string()]);
        let pending = persisted.pending_windows();
        assert_eq!(pending.len(), 1, "mid-flight bytes stay pending");
        assert_eq!(pending[0].union_bytes, 200);
        assert_eq!(persisted.plays["play-1"].flushed_bytes, 100);
    }

    #[test]
    fn a_book_full_of_acknowledged_plays_still_meters_the_next_one() {
        fn acknowledge(book: &mut MeterBook) {
            while book.has_pending() {
                let sent = book.pending_windows();
                let ids: Vec<String> = sent.iter().map(|w| w.play_id.clone()).collect();
                book.mark_flushed(&sent, &ids);
            }
        }
        let mut book = MeterBook::new("user-1");
        for i in 0..MAX_TRACKED_PLAYS as u64 {
            let play = interval(&format!("play-{i}"), "track-1", 0, 10);
            assert!(book.record(&play, 100 + i));
        }
        acknowledge(&mut book);
        assert!(book.record(&interval("play-0", "track-1", 10, 20), 300));
        acknowledge(&mut book);

        assert!(book.record(&interval("play-new", "track-1", 0, 30), 400));
        let pending = book.pending_windows();
        assert_eq!(pending.len(), 1);
        assert_eq!(
            (pending[0].play_id.as_str(), pending[0].union_bytes),
            ("play-new", 30)
        );
        // The play idle the longest makes way, not the one just heard again.
        assert!(!book.plays.contains_key("play-1"));
        assert!(book.plays.contains_key("play-0"));
    }

    #[test]
    fn a_report_flood_is_bounded_in_plays_and_spans() {
        let mut book = MeterBook::new("user-1");
        for i in 0..MAX_TRACKED_PLAYS {
            assert!(book.record(&interval(&format!("play-{i}"), "track-1", 0, 10), 100));
        }
        assert!(!book.record(&interval("play-new", "track-1", 0, 10), 100));
        let mut union = IntervalUnion::default();
        for i in 0..=MAX_UNION_SPANS as u64 {
            union.add(i * 2, i * 2 + 1);
        }
        assert_eq!(union.span_count(), MAX_UNION_SPANS);
    }
}
