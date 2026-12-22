pub const RECONCILE_MISMATCH_METRIC: &str = "play_reconcile_mismatch";

use crate::pool::Lane;

pub const METER_DATASET_BINDING: &str = "METER";
pub const METER_DATASET: &str = "nntune_meter";

pub const STREAM_BYTES_PER_SEC: u64 = 48_000;

pub fn stream_seconds_for_bytes(bytes: u64) -> u64 {
    bytes.div_ceil(STREAM_BYTES_PER_SEC)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeterKind {
    PlayStart,
    CacheHit,
    CacheMiss,
    BytesServed,
    PrefetchEnqueued,
    ProviderError,
    SizeRefused,
    GrantRejectedExpired,
    GrantRejectedExcessiveExpiry,
    GrantRejectedWrongTrack,
    QuarantineEntered,
    QuarantineExited,
    WarmRedial,
    ArticleMissing,
    DecodeFailed,
    ReconcileMismatch,
}

pub fn kind_slug(kind: MeterKind) -> &'static str {
    match kind {
        MeterKind::PlayStart => "play_start",
        MeterKind::CacheHit => "cache_hit",
        MeterKind::CacheMiss => "cache_miss",
        MeterKind::BytesServed => "bytes_served",
        MeterKind::PrefetchEnqueued => "prefetch_enqueued",
        MeterKind::ProviderError => "provider_error",
        MeterKind::SizeRefused => "size_refused",
        MeterKind::GrantRejectedExpired => "grant_rejected_expired",
        MeterKind::GrantRejectedExcessiveExpiry => "grant_rejected_excessive_expiry",
        MeterKind::GrantRejectedWrongTrack => "grant_rejected_wrong_track",
        MeterKind::QuarantineEntered => "quarantine_entered",
        MeterKind::QuarantineExited => "quarantine_exited",
        MeterKind::WarmRedial => "warm_redial",
        MeterKind::ArticleMissing => "article_missing",
        MeterKind::DecodeFailed => "decode_failed",
        MeterKind::ReconcileMismatch => "play_reconcile_mismatch",
    }
}

#[derive(Clone, Debug)]
pub struct MeterEvent {
    pub kind: MeterKind,
    pub user_id: String,
    pub track_id: String,
    pub bytes: u64,
    pub seconds: u64,
    pub lane: Option<Lane>,
    pub backoff_ms: u64,
}

pub trait Meter {
    fn emit(&mut self, event: MeterEvent);
}

#[derive(Default, Debug)]
pub struct MemoryMeter {
    pub events: Vec<MeterEvent>,
}

impl Meter for MemoryMeter {
    fn emit(&mut self, event: MeterEvent) {
        self.events.push(event);
    }
}

impl MemoryMeter {
    pub fn has_kind(&self, kind: MeterKind) -> bool {
        self.events.iter().any(|e| e.kind == kind)
    }
}

pub(crate) fn is_valid_key_field(field: &str, max_bytes: usize) -> bool {
    !field.is_empty()
        && field.len() <= max_bytes
        && field
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn derive_play_idempotency_key(
    user_id: &str,
    track_id: &str,
    play_id: &str,
) -> Result<String, &'static str> {
    if !is_valid_key_field(user_id, 128) {
        return Err("user id must be 1-128 bytes of ASCII alphanumerics, '-', or '_'");
    }
    if !is_valid_key_field(track_id, 512) {
        return Err("track id must be 1-512 bytes of ASCII alphanumerics, '-', or '_'");
    }
    if !is_valid_key_field(play_id, 512) {
        return Err("play id must be 1-512 bytes of ASCII alphanumerics, '-', or '_'");
    }
    Ok(format!("play:{user_id}:{track_id}:{play_id}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletePlay {
    pub idempotency_key: String,
    pub user_id: String,
    pub track_id: String,
    pub bytes: u64,
}

impl CompletePlay {
    pub fn new(
        user_id: &str,
        track_id: &str,
        play_id: &str,
        bytes: u64,
    ) -> Result<Self, &'static str> {
        let idempotency_key = derive_play_idempotency_key(user_id, track_id, play_id)?;
        if bytes == 0 {
            return Err("complete play must carry delivered bytes");
        }
        Ok(Self {
            idempotency_key,
            user_id: user_id.to_string(),
            track_id: track_id.to_string(),
            bytes,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerEntry {
    pub idempotency_key: String,
    pub user_id: String,
    pub track_id: String,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordOutcome {
    Recorded,
    Duplicate,
    AccountDeleting,
    Conflict,
}

fn key_binds_identity(play: &CompletePlay) -> bool {
    if !is_valid_key_field(&play.user_id, 128) || !is_valid_key_field(&play.track_id, 512) {
        return false;
    }
    let Some(rest) = play.idempotency_key.strip_prefix("play:") else {
        return false;
    };
    let mut parts = rest.split(':');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(user), Some(track), Some(play_id), None) => {
            user == play.user_id && track == play.track_id && is_valid_key_field(play_id, 512)
        }
        _ => false,
    }
}

pub const LEDGER_WRITE_FENCE_SQL: &str =
    "(SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE) AS writer_fence";

#[derive(Default, Debug)]
pub struct UsageLedger {
    entries: Vec<LedgerEntry>,
}

impl UsageLedger {
    pub fn record(&mut self, play: &CompletePlay) -> RecordOutcome {
        if play.bytes == 0 || !key_binds_identity(play) {
            return RecordOutcome::Conflict;
        }
        if let Some(existing) = self
            .entries
            .iter()
            .find(|e| e.idempotency_key == play.idempotency_key)
        {
            if existing.user_id == play.user_id
                && existing.track_id == play.track_id
                && existing.bytes == play.bytes
            {
                return RecordOutcome::Duplicate;
            }
            return RecordOutcome::Conflict;
        }
        self.entries.push(LedgerEntry {
            idempotency_key: play.idempotency_key.clone(),
            user_id: play.user_id.clone(),
            track_id: play.track_id.clone(),
            bytes: play.bytes,
        });
        RecordOutcome::Recorded
    }

    pub fn record_fenced(&mut self, play: &CompletePlay, account_deleting: bool) -> RecordOutcome {
        if account_deleting {
            return RecordOutcome::AccountDeleting;
        }
        self.record(play)
    }

    pub fn entries(&self) -> &[LedgerEntry] {
        &self.entries
    }

    pub fn get(&self, idempotency_key: &str) -> Option<&LedgerEntry> {
        self.entries
            .iter()
            .find(|e| e.idempotency_key == idempotency_key)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes_for_user(&self, user_id: &str) -> u64 {
        self.entries
            .iter()
            .filter(|e| e.user_id == user_id)
            .fold(0u64, |acc, e| acc.saturating_add(e.bytes))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcileMismatch {
    pub idempotency_key: String,
    pub user_id: String,
    pub track_id: String,
    pub metered_bytes: u64,
    pub ledger_bytes: Option<u64>,
}

fn escape_log_field(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':') {
            escaped.push(byte as char);
        } else {
            escaped.push_str(&format!("%{byte:02X}"));
        }
    }
    escaped
}

impl ReconcileMismatch {
    pub fn log_line(&self) -> String {
        let ledger_bytes = match self.ledger_bytes {
            Some(bytes) => bytes.to_string(),
            None => "missing".to_string(),
        };
        format!(
            "event={} idempotency_key={} user_id={} track_id={} metered_bytes={} ledger_bytes={}",
            RECONCILE_MISMATCH_METRIC,
            escape_log_field(&self.idempotency_key),
            escape_log_field(&self.user_id),
            escape_log_field(&self.track_id),
            self.metered_bytes,
            ledger_bytes,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcileReport {
    pub checked: usize,
    pub mismatches: Vec<ReconcileMismatch>,
}

impl ReconcileReport {
    pub fn is_clean(&self) -> bool {
        self.mismatches.is_empty()
    }
}

pub fn reconcile(
    plays: &[CompletePlay],
    ledger: &UsageLedger,
    meter: &mut dyn Meter,
) -> ReconcileReport {
    let mut first_seen: Vec<&CompletePlay> = Vec::with_capacity(plays.len());
    let mut mismatches: Vec<ReconcileMismatch> = Vec::new();

    let flag = |play: &CompletePlay,
                ledger_bytes: Option<u64>,
                meter: &mut dyn Meter,
                mismatches: &mut Vec<ReconcileMismatch>| {
        mismatches.push(ReconcileMismatch {
            idempotency_key: play.idempotency_key.clone(),
            user_id: play.user_id.clone(),
            track_id: play.track_id.clone(),
            metered_bytes: play.bytes,
            ledger_bytes,
        });
        meter.emit(MeterEvent {
            kind: MeterKind::ReconcileMismatch,
            user_id: play.user_id.clone(),
            track_id: play.track_id.clone(),
            bytes: 0,
            seconds: 0,
            lane: None,
            backoff_ms: 0,
        });
    };

    for play in plays {
        if let Some(first) = first_seen
            .iter()
            .find(|seen| seen.idempotency_key == play.idempotency_key)
        {
            if first.user_id != play.user_id
                || first.track_id != play.track_id
                || first.bytes != play.bytes
            {
                let ledger_bytes = ledger.get(&play.idempotency_key).map(|entry| entry.bytes);
                flag(play, ledger_bytes, meter, &mut mismatches);
            }
            continue;
        }
        first_seen.push(play);

        let ledger_entry = ledger.get(&play.idempotency_key);
        let ledger_bytes = ledger_entry.map(|entry| entry.bytes);
        let is_mismatch = match ledger_entry {
            Some(entry) => {
                entry.user_id != play.user_id
                    || entry.track_id != play.track_id
                    || entry.bytes != play.bytes
            }
            None => true,
        };
        if !is_mismatch {
            continue;
        }

        flag(play, ledger_bytes, meter, &mut mismatches);
    }

    ReconcileReport {
        checked: first_seen.len(),
        mismatches,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnalyticsPoint {
    pub dataset: &'static str,
    pub index: String,
    pub blobs: [String; 3],
    pub doubles: [f64; 2],
}

pub fn analytics_point(event: &MeterEvent) -> AnalyticsPoint {
    AnalyticsPoint {
        dataset: METER_DATASET,
        index: event.user_id.clone(),
        blobs: [
            kind_slug(event.kind).to_string(),
            event.user_id.clone(),
            event.track_id.clone(),
        ],
        doubles: [event.bytes as f64, event.seconds as f64],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idempotency_key_fields_reject_log_breakers_and_oversized_values() {
        for invalid in [
            "has space",
            "has\t tab",
            "has\nnewline",
            "forged=value",
            "bell\u{7}char",
            "nul\0char",
        ] {
            assert!(derive_play_idempotency_key(invalid, "track", "play").is_err());
            assert!(derive_play_idempotency_key("user", invalid, "play").is_err());
            assert!(derive_play_idempotency_key("user", "track", invalid).is_err());
        }
        assert!(derive_play_idempotency_key(&"u".repeat(129), "track", "play").is_err());
        assert!(derive_play_idempotency_key("user", &"t".repeat(513), "play").is_err());
        assert!(derive_play_idempotency_key("user", "track", &"p".repeat(513)).is_err());
    }

    #[test]
    fn record_conflicts_on_disagreeing_redelivery_without_rewriting() {
        let mut ledger = UsageLedger::default();
        assert_eq!(
            ledger.record(&CompletePlay::new("user-1", "track-9", "play-7", 40_000).unwrap()),
            RecordOutcome::Recorded
        );
        assert_eq!(
            ledger.record(&CompletePlay::new("user-1", "track-9", "play-7", 41_500).unwrap()),
            RecordOutcome::Conflict
        );
        assert_eq!(ledger.len(), 1);
        assert_eq!(
            ledger.get("play:user-1:track-9:play-7").map(|e| e.bytes),
            Some(40_000),
            "conflict must neither overwrite nor sum into the entry"
        );
        assert_eq!(ledger.total_bytes_for_user("user-1"), 40_000);
    }

    #[test]
    fn fenced_record_refuses_deleting_accounts_and_records_normal_plays() {
        let play = CompletePlay::new("user-1", "track-9", "play-7", 40_000).unwrap();
        let mut ledger = UsageLedger::default();
        assert_eq!(ledger.record_fenced(&play, false), RecordOutcome::Recorded);
        assert_eq!(ledger.record_fenced(&play, false), RecordOutcome::Duplicate);
        assert_eq!(ledger.len(), 1);
        let later = CompletePlay::new("user-1", "track-9", "play-8", 40_000).unwrap();
        assert_eq!(
            ledger.record_fenced(&later, true),
            RecordOutcome::AccountDeleting
        );
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger.total_bytes_for_user("user-1"), 40_000);
        assert_eq!(
            ledger.record_fenced(&play, true),
            RecordOutcome::AccountDeleting
        );
        assert_eq!(ledger.len(), 1);
    }

    #[test]
    fn ledger_write_fence_sql_locks_only_a_non_deleting_owner_row() {
        assert_eq!(
            LEDGER_WRITE_FENCE_SQL,
            "(SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE) AS writer_fence"
        );
        assert!(!LEDGER_WRITE_FENCE_SQL.contains("FOR UPDATE"));
        assert!(!LEDGER_WRITE_FENCE_SQL.contains("NOWAIT"));
        assert!(!LEDGER_WRITE_FENCE_SQL.contains("SKIP LOCKED"));
        assert!(!LEDGER_WRITE_FENCE_SQL.contains("IS NOT NULL"));
    }

    #[test]
    fn idempotency_key_fields_accept_exact_byte_limits() {
        let user = "u".repeat(128);
        let track = "t".repeat(512);
        let play_id = "p".repeat(512);
        let key = derive_play_idempotency_key(&user, &track, &play_id).unwrap();
        assert_eq!(key, format!("play:{user}:{track}:{play_id}"));

        assert!(derive_play_idempotency_key(&"\u{e9}".repeat(64), "t", "p").is_err());
        assert!(derive_play_idempotency_key(&"\u{e9}".repeat(65), "t", "p").is_err());

        let play = CompletePlay::new(&user, &track, &play_id, 1).unwrap();
        let mut ledger = UsageLedger::default();
        assert_eq!(ledger.record(&play), RecordOutcome::Recorded);
        assert_eq!(ledger.record(&play), RecordOutcome::Duplicate);
        assert_eq!(ledger.len(), 1);
    }

    fn forged(key: &str, user: &str, track: &str) -> CompletePlay {
        CompletePlay {
            idempotency_key: key.to_string(),
            user_id: user.to_string(),
            track_id: track.to_string(),
            bytes: 5,
        }
    }

    #[test]
    fn record_conflicts_on_each_forged_identity_arm() {
        let long_user = "u".repeat(129);
        let long_track = "t".repeat(513);
        let long_play = "p".repeat(513);
        let cases = [
            (
                "user differs from key",
                forged("play:alice:t:1", "mallory", "t"),
            ),
            ("track differs from key", forged("play:u:t:1", "u", "other")),
            ("empty user", forged("play::t:1", "", "t")),
            ("whitespace user", forged("play:a b:t:1", "a b", "t")),
            ("'=' user", forged("play:a=b:t:1", "a=b", "t")),
            ("control user", forged("play:a\u{7}b:t:1", "a\u{7}b", "t")),
            (
                "oversized user",
                forged(&format!("play:{long_user}:t:1"), &long_user, "t"),
            ),
            ("empty track", forged("play:u::1", "u", "")),
            ("whitespace track", forged("play:u:a b:1", "u", "a b")),
            ("'=' track", forged("play:u:a=b:1", "u", "a=b")),
            (
                "oversized track",
                forged(&format!("play:u:{long_track}:1"), "u", &long_track),
            ),
            ("empty play id", forged("play:u:t:", "u", "t")),
            ("whitespace play id", forged("play:u:t:p 1", "u", "t")),
            ("'=' play id", forged("play:u:t:p=1", "u", "t")),
            ("newline play id", forged("play:u:t:p\n1", "u", "t")),
            (
                "oversized play id",
                forged(&format!("play:u:t:{long_play}"), "u", "t"),
            ),
            ("wrong prefix", forged("pay:u:t:1", "u", "t")),
            ("missing play id segment", forged("play:u:t", "u", "t")),
            ("extra segment", forged("play:u:t:1:2", "u", "t")),
        ];
        for (label, play) in cases {
            let mut ledger = UsageLedger::default();
            assert_eq!(ledger.record(&play), RecordOutcome::Conflict, "{label}");
            assert!(ledger.is_empty(), "{label}");
            assert_eq!(ledger.total_bytes_for_user(&play.user_id), 0, "{label}");
        }
    }

    #[test]
    fn reconcile_flags_a_forged_same_key_redelivery_with_equal_bytes() {
        let first = CompletePlay::new("user-1", "track-9", "play-7", 40_000).unwrap();
        let mut ledger = UsageLedger::default();
        ledger.record(&first);

        let mut other_user = first.clone();
        other_user.user_id = "user-2".to_string();
        let mut other_track = first.clone();
        other_track.track_id = "track-8".to_string();

        for (label, replay) in [("user", other_user), ("track", other_track)] {
            let mut meter = MemoryMeter::default();
            let report = reconcile(&[first.clone(), replay.clone()], &ledger, &mut meter);
            assert_eq!(report.checked, 1, "{label}");
            assert_eq!(report.mismatches.len(), 1, "{label}");
            assert_eq!(report.mismatches[0].user_id, replay.user_id, "{label}");
            assert_eq!(report.mismatches[0].track_id, replay.track_id, "{label}");
            assert_eq!(report.mismatches[0].metered_bytes, 40_000, "{label}");
            assert_eq!(report.mismatches[0].ledger_bytes, Some(40_000), "{label}");
            assert_eq!(meter.events.len(), 1, "{label}");
            assert_eq!(meter.events[0].bytes, 0, "{label}");
        }
    }

    #[test]
    fn reconcile_does_not_flag_an_agreeing_redelivery_in_the_same_batch() {
        let play = CompletePlay::new("user-1", "track-9", "play-7", 40_000).unwrap();

        let mut ledger = UsageLedger::default();
        ledger.record(&play);
        let mut meter = MemoryMeter::default();
        let report = reconcile(&[play.clone(), play.clone()], &ledger, &mut meter);
        assert_eq!(report.checked, 1);
        assert!(report.is_clean());
        assert!(meter.events.is_empty());

        let empty = UsageLedger::default();
        let mut meter = MemoryMeter::default();
        let report = reconcile(&[play.clone(), play.clone(), play], &empty, &mut meter);
        assert_eq!(report.checked, 1);
        assert_eq!(report.mismatches.len(), 1);
        assert_eq!(report.mismatches[0].ledger_bytes, None);
        assert_eq!(meter.events.len(), 1);
    }

    #[test]
    fn mismatch_log_escapes_public_unvalidated_identity_fields() {
        let mismatch = ReconcileMismatch {
            idempotency_key: "play:user\nledger_bytes=999".to_string(),
            user_id: "user with space".to_string(),
            track_id: "track=value".to_string(),
            metered_bytes: 40,
            ledger_bytes: Some(40),
        };
        let line = mismatch.log_line();
        assert!(!line.contains('\n'));
        assert!(line.contains("idempotency_key=play:user%0Aledger_bytes%3D999"));
        assert!(line.contains("user_id=user%20with%20space"));
        assert!(line.contains("track_id=track%3Dvalue"));
        assert!(line.ends_with("metered_bytes=40 ledger_bytes=40"));
    }

    #[test]
    fn seconds_vectors() {
        assert_eq!(stream_seconds_for_bytes(0), 0);
        assert_eq!(stream_seconds_for_bytes(1), 1);
        assert_eq!(stream_seconds_for_bytes(47_999), 1);
        assert_eq!(stream_seconds_for_bytes(48_000), 1);
        assert_eq!(stream_seconds_for_bytes(48_001), 2);
        assert_eq!(stream_seconds_for_bytes(96_000), 2);
        assert_eq!(stream_seconds_for_bytes(96_001), 3);
        assert_eq!(stream_seconds_for_bytes(u64::MAX), 384_307_168_202_283);
    }

    #[test]
    fn two_plays_on_one_track_bill_independently() {
        let play_7 = CompletePlay::new("user-1", "track-9", "play-7", 40_000).unwrap();
        let play_8 = CompletePlay::new("user-1", "track-9", "play-8", 75_000).unwrap();
        assert_ne!(play_7.idempotency_key, play_8.idempotency_key);
        let mut ledger = UsageLedger::default();
        assert_eq!(ledger.record(&play_7), RecordOutcome::Recorded);
        assert_eq!(ledger.record(&play_8), RecordOutcome::Recorded);
        assert_eq!(ledger.len(), 2);
        assert_eq!(
            ledger.get(&play_7.idempotency_key).map(|e| e.bytes),
            Some(40_000),
            "play-7 bills only its own bytes, never the cross-play sum"
        );
        assert_eq!(
            ledger.get(&play_8.idempotency_key).map(|e| e.bytes),
            Some(75_000)
        );
        assert_eq!(ledger.total_bytes_for_user("user-1"), 115_000);
        assert_eq!(ledger.record(&play_7), RecordOutcome::Duplicate);
        assert_eq!(ledger.len(), 2);
        assert_eq!(
            ledger.get(&play_8.idempotency_key).map(|e| e.bytes),
            Some(75_000)
        );
    }

    fn rng_next(state: &mut u64) -> u64 {
        *state ^= *state >> 12;
        *state ^= *state << 25;
        *state ^= *state >> 27;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    #[test]
    fn seconds_are_the_ceiling_monotone_and_split_bounded() {
        let mut state = 0x1234_5678_9ABC_DEF1u64;
        for i in 0usize..5_000 {
            let bytes = if i.is_multiple_of(7) {
                48_000 * (rng_next(&mut state) % 5) + rng_next(&mut state) % 3
            } else {
                rng_next(&mut state) % 20_000_000
            };
            let seconds = stream_seconds_for_bytes(bytes);
            assert!(seconds * STREAM_BYTES_PER_SEC >= bytes, "bytes {bytes}");
            if bytes > 0 {
                assert!(
                    seconds
                        .saturating_sub(1)
                        .saturating_mul(STREAM_BYTES_PER_SEC)
                        < bytes,
                    "bytes {bytes}"
                );
            } else {
                assert_eq!(seconds, 0);
            }
        }
        let mut sorted: Vec<u64> = {
            let mut s = 0xABCDu64;
            (0..2_000).map(|_| rng_next(&mut s) % 50_000_000).collect()
        };
        sorted.sort_unstable();
        let mut last = 0u64;
        for bytes in sorted {
            let seconds = stream_seconds_for_bytes(bytes);
            assert!(seconds >= last, "monotone at {bytes}");
            last = seconds;
        }
        let mut s2 = 0x99u64;
        for _ in 0..2_000 {
            let a = rng_next(&mut s2) % 5_000_000;
            let b = rng_next(&mut s2) % 5_000_000;
            let whole = stream_seconds_for_bytes(a.saturating_add(b));
            let split = stream_seconds_for_bytes(a).saturating_add(stream_seconds_for_bytes(b));
            assert!(split >= whole, "split {a}+{b}");
            assert!(split <= whole.saturating_add(1), "split {a}+{b}");
        }
    }
}
