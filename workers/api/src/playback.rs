use crate::billing::{resolve_effective_plan, EffectivePlan, SubscriptionView};

pub const LEASE_TTL_SECS: u64 = 45;
pub const HEARTBEAT_INTERVAL_SECS: u64 = 15;

const CONTINUATION_SLACK_SECS: u64 = 120;
const UNKNOWN_DURATION_WINDOW_SECS: u64 = 900;

pub(crate) fn continuation_deadline(now: u64, meta: crate::meter_sink::TrackMeterMeta) -> u64 {
    let window = meta
        .track_duration_ms
        .filter(|&ms| ms > 0)
        .or_else(|| meta.mb_duration_ms.filter(|&ms| ms > 0))
        .map_or(UNKNOWN_DURATION_WINDOW_SECS, |ms| {
            ms.div_ceil(1000) + CONTINUATION_SLACK_SECS
        });
    now.saturating_add(window)
}

pub(crate) fn lease_expiry(now: u64, continuation_deadline: u64) -> u64 {
    now.saturating_add(LEASE_TTL_SECS)
        .min(continuation_deadline)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionRefusal {
    NeverSubscribed,
    Lapsed,
}

impl SubscriptionRefusal {
    pub fn reason(self) -> &'static str {
        match self {
            SubscriptionRefusal::NeverSubscribed => "never_subscribed",
            SubscriptionRefusal::Lapsed => "lapsed",
        }
    }
}

pub fn subscription_refusal(
    effective: &EffectivePlan,
    ever_paid: bool,
) -> Option<SubscriptionRefusal> {
    if effective.entitled {
        return None;
    }
    Some(if ever_paid {
        SubscriptionRefusal::Lapsed
    } else {
        SubscriptionRefusal::NeverSubscribed
    })
}

/// What library and catalogue access turns on when no cohort is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberAccess {
    pub subscription: Option<SubscriptionRow>,
    /// They paid once, or the owner gave them a term.
    pub ever_paid: bool,
    pub admin: bool,
}

impl MemberAccess {
    /// Missing payment ends access (decision N18), so browsing closes with playback once a
    /// payment or owner term is over. A member who never had either keeps browsing.
    pub fn browse_refusal(&self, now_unix: i64) -> Option<SubscriptionRefusal> {
        let current = self.subscription.as_ref().map(SubscriptionRow::as_view);
        let effective = resolve_effective_plan(current, now_unix);
        subscription_refusal(&effective, self.ever_paid)
            .filter(|refusal| *refusal == SubscriptionRefusal::Lapsed && !self.admin)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionRow {
    pub plan_id: String,
    pub status: String,
    pub cancel_at_period_end: bool,
    pub paid_through_at_unix: Option<i64>,
    pub grace_until_unix: Option<i64>,
    pub current_period_end_unix: Option<i64>,
}

impl SubscriptionRow {
    pub fn as_view(&self) -> SubscriptionView<'_> {
        SubscriptionView {
            plan_id: &self.plan_id,
            status: &self.status,
            cancel_at_period_end: self.cancel_at_period_end,
            paid_through_at_unix: self.paid_through_at_unix,
            grace_until_unix: self.grace_until_unix,
            current_period_end_unix: self.current_period_end_unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRow {
    pub session_id: String,
    pub track_id: String,
    pub play_id: String,
    pub epoch: u64,
    pub expires_at: u64,
    pub continuation_deadline: u64,
}

impl LeaseRow {
    pub fn is_live(&self, now: u64) -> bool {
        crate::play_grant::valid_lease_epoch(self.epoch)
            && self.expires_at > now
            && self.continuation_deadline > now
    }

    pub fn is_continuation(
        &self,
        session_id: &str,
        play_id: &str,
        track_id: &str,
        now: u64,
    ) -> bool {
        self.is_live(now)
            && self.session_id == session_id
            && self.play_id == play_id
            && self.track_id == track_id
    }

    pub fn retry_after_secs(&self, now: u64) -> u64 {
        if self.is_live(now) {
            self.expires_at.min(self.continuation_deadline) - now
        } else {
            0
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseAcquire {
    Acquired { epoch: u64 },
    Held { retry_after_secs: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseHeartbeat {
    Active,
    Superseded,
    Expired,
}

impl LeaseHeartbeat {
    pub fn as_str(self) -> &'static str {
        match self {
            LeaseHeartbeat::Active => "active",
            LeaseHeartbeat::Superseded => "superseded",
            LeaseHeartbeat::Expired => "expired",
        }
    }

    pub fn classify(
        row: Option<&LeaseRow>,
        session_id: &str,
        play_id: &str,
        epoch: u64,
        now: u64,
    ) -> Self {
        match row {
            None => LeaseHeartbeat::Expired,
            Some(row)
                if row.session_id == session_id && row.play_id == play_id && row.epoch == epoch =>
            {
                if row.is_live(now) {
                    LeaseHeartbeat::Active
                } else {
                    LeaseHeartbeat::Expired
                }
            }
            Some(_) => LeaseHeartbeat::Superseded,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseEnd {
    Released,
    Expired,
    Superseded,
}

impl LeaseEnd {
    pub fn as_str(self) -> &'static str {
        match self {
            LeaseEnd::Released => "released",
            LeaseEnd::Expired => "expired",
            LeaseEnd::Superseded => "superseded",
        }
    }
}

pub const MAX_LEASE_SLOTS: u32 = 64;

pub type SlotRow = (u32, LeaseRow);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotChoice {
    /// Play in `slot`. The live leases in `ends` have to end, so that no more are live than the plan allows.
    Use {
        slot: u32,
        ends: Vec<u32>,
    },
    Held {
        retry_after_secs: u64,
    },
}

/// What an account's devices last said about themselves. A service account's sessions say nothing, so for them each live
/// lease is one that plays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reported {
    /// Sessions that have been silent since their lease began.
    pub silent: Vec<String>,
    /// Other devices that may sound without a live lease.
    pub unleased: u32,
}

/// The one decision about concurrent streams, for a caller that holds the account lock. A new start takes a free slot, or
/// that of a silent session. Once `max_streams` others play it is refused, unless it may take one over. A session that plays
/// keeps its slot and counts only leases: each start ends those over the limit, so more are left only once that was lowered.
pub fn choose_lease_slot(
    rows: &[SlotRow],
    session_id: &str,
    reported: &Reported,
    max_streams: u32,
    takeover: bool,
    now: u64,
) -> SlotChoice {
    let cap = max_streams.clamp(1, MAX_LEASE_SLOTS);
    let silent = |row: &LeaseRow| reported.silent.contains(&row.session_id);
    let (own, mut others): (Vec<&SlotRow>, Vec<&SlotRow>) = rows
        .iter()
        .filter(|(_, row)| row.is_live(now))
        .partition(|(_, row)| row.session_id == session_id);
    let plays = own.iter().any(|(slot, row)| *slot < cap && !silent(row));
    let playing = others.iter().filter(|(_, row)| !silent(row)).count();
    let busy = u32::try_from(playing)
        .unwrap_or(u32::MAX)
        .saturating_add(if plays { 0 } else { reported.unleased });
    if busy >= cap && !takeover {
        return SlotChoice::Held {
            retry_after_secs: others
                .iter()
                .map(|(_, row)| row.retry_after_secs(now))
                .min()
                .unwrap_or(0),
        };
    }
    // The silent sessions go first, then the lease that would lapse first.
    let mut ends: Vec<u32> = own.iter().map(|(slot, _)| *slot).collect();
    while others.len() >= cap as usize {
        let first = others.iter().enumerate().min_by_key(|(_, (slot, row))| {
            let lapse = row.expires_at.min(row.continuation_deadline);
            (!silent(row), lapse, *slot)
        });
        let Some((at, _)) = first else { break };
        ends.push(others.swap_remove(at).0);
    }
    let free = |slot: &u32| *slot < cap && !others.iter().any(|(taken, _)| taken == slot);
    let previous = rows.iter().filter(|(_, row)| row.session_id == session_id);
    let slot = own
        .iter()
        .copied()
        .chain(previous)
        .map(|(slot, _)| *slot)
        .find(free)
        .or_else(|| (0..cap).find(free))
        .unwrap_or(0);
    ends.retain(|ended| *ended != slot);
    SlotChoice::Use { slot, ends }
}

pub fn lease_holds(slots: &[SlotRow], play_id: &str, epoch: u64, now: u64) -> bool {
    slots
        .iter()
        .any(|(_, row)| row.play_id == play_id && row.epoch == epoch && row.is_live(now))
}

pub fn holder_row(slots: Vec<SlotRow>, play_id: &str) -> Option<LeaseRow> {
    let mut fallback = None;
    for (_, row) in slots {
        if row.play_id == play_id {
            return Some(row);
        }
        fallback.get_or_insert(row);
    }
    fallback
}

pub fn playback_lease_select_statement() -> &'static str {
    "SELECT session_id, track_id, play_id, epoch, expires_at, COALESCE(CASE WHEN continuation_epoch = epoch THEN continuation_deadline END, expires_at) AS continuation_deadline FROM playback_leases WHERE user_id = $1"
}

macro_rules! lease_acquire_sql {
    ($column:literal, $value:literal, $set:literal) => {
        concat!(
            "INSERT INTO playback_leases (user_id, session_id, track_id, play_id, epoch, expires_at, updated_at, continuation_deadline, continuation_epoch",
            $column,
            ") SELECT $1, $2, $3, $4, 1, LEAST($5::bigint, $8), $6, $8, 1",
            $value,
            " FROM (SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE) AS writer_fence ON CONFLICT (user_id) DO UPDATE SET session_id = EXCLUDED.session_id, track_id = EXCLUDED.track_id, play_id = EXCLUDED.play_id, epoch = playback_leases.epoch + 1, expires_at = EXCLUDED.expires_at, updated_at = EXCLUDED.updated_at, continuation_deadline = EXCLUDED.continuation_deadline, continuation_epoch = playback_leases.epoch + 1",
            $set,
            " WHERE playback_leases.expires_at <= $6 OR (playback_leases.continuation_epoch = playback_leases.epoch AND playback_leases.continuation_deadline <= $6) OR playback_leases.session_id = EXCLUDED.session_id OR $7 RETURNING epoch"
        )
    };
}

pub fn playback_lease_acquire_statement() -> &'static str {
    lease_acquire_sql!("", "", "")
}

pub fn playback_lease_acquire_with_receipt_statement() -> &'static str {
    lease_acquire_sql!(
        ", browser_receipt",
        ", jsonb_set($9::text::jsonb, '{epoch}', '1')",
        ", browser_receipt = jsonb_set($9::text::jsonb, '{epoch}', to_jsonb(playback_leases.epoch + 1))"
    )
}

pub fn playback_lease_touch_statement() -> &'static str {
    "UPDATE playback_leases SET expires_at = LEAST(GREATEST(playback_leases.expires_at, $5), COALESCE(CASE WHEN playback_leases.continuation_epoch = playback_leases.epoch THEN playback_leases.continuation_deadline END, playback_leases.expires_at)), updated_at = GREATEST(playback_leases.updated_at, $6) FROM (SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE) AS writer_fence WHERE user_id = $1 AND session_id = $2 AND play_id = $3 AND epoch = $4 AND playback_leases.expires_at > $6 AND COALESCE(CASE WHEN playback_leases.continuation_epoch = playback_leases.epoch THEN playback_leases.continuation_deadline END, playback_leases.expires_at) > $6 RETURNING expires_at"
}

pub fn playback_lease_release_statement() -> &'static str {
    "UPDATE playback_leases SET expires_at = 0, updated_at = GREATEST(playback_leases.updated_at, $5) FROM (SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE) AS writer_fence WHERE user_id = $1 AND session_id = $2 AND play_id = $3 AND epoch = $4 AND playback_leases.expires_at > $5 AND COALESCE(CASE WHEN playback_leases.continuation_epoch = playback_leases.epoch THEN playback_leases.continuation_deadline END, playback_leases.expires_at) > $5 RETURNING epoch"
}

pub fn playback_lease_slots_select_statement() -> &'static str {
    "SELECT 0 AS slot, session_id, track_id, play_id, epoch, expires_at, COALESCE(CASE WHEN continuation_epoch = epoch THEN continuation_deadline END, expires_at) AS continuation_deadline FROM playback_leases WHERE user_id = $1 UNION ALL SELECT slot, session_id, track_id, play_id, epoch, expires_at, continuation_deadline FROM playback_lease_slots WHERE user_id = $1 ORDER BY slot"
}

macro_rules! lease_slot_acquire_sql {
    ($column:literal, $value:literal, $set:literal) => {
        concat!(
            "INSERT INTO playback_lease_slots (user_id, slot, session_id, track_id, play_id, epoch, expires_at, updated_at, continuation_deadline",
            $column,
            ") SELECT $1, $9, $2, $3, $4, 1, LEAST($5::bigint, $8), $6, $8",
            $value,
            " FROM (SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE) AS writer_fence ON CONFLICT (user_id, slot) DO UPDATE SET session_id = EXCLUDED.session_id, track_id = EXCLUDED.track_id, play_id = EXCLUDED.play_id, epoch = playback_lease_slots.epoch + 1, expires_at = EXCLUDED.expires_at, updated_at = EXCLUDED.updated_at, continuation_deadline = EXCLUDED.continuation_deadline",
            $set,
            " WHERE playback_lease_slots.expires_at <= $6 OR playback_lease_slots.continuation_deadline <= $6 OR playback_lease_slots.session_id = EXCLUDED.session_id OR $7 RETURNING epoch"
        )
    };
}

pub fn playback_lease_slot_acquire_statement() -> &'static str {
    lease_slot_acquire_sql!("", "", "")
}

pub fn playback_lease_slot_acquire_with_receipt_statement() -> &'static str {
    lease_slot_acquire_sql!(
        ", browser_receipt",
        ", jsonb_set($10::text::jsonb, '{epoch}', '1')",
        ", browser_receipt = jsonb_set($10::text::jsonb, '{epoch}', to_jsonb(playback_lease_slots.epoch + 1))"
    )
}

/// The play `$2` goes on, so its session is no longer known to be silent. When its device already says that it plays, the
/// time stays: it tells which song began first.
pub fn playback_lease_resume_statement() -> &'static str {
    "WITH silent AS (SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM member_devices d JOIN (SELECT session_id, play_id FROM playback_leases WHERE user_id = $1 UNION ALL SELECT session_id, play_id FROM playback_lease_slots WHERE user_id = $1) l ON l.session_id = d.device_id WHERE d.user_id = $1 AND l.play_id = $2 AND NOT d.paused)), zero AS (UPDATE playback_leases SET updated_at = GREATEST(updated_at, $3) FROM silent WHERE user_id = $1 AND play_id = $2) UPDATE playback_lease_slots SET updated_at = GREATEST(updated_at, $3) FROM silent WHERE user_id = $1 AND play_id = $2"
}

/// Ends the leases in the slots `$2`.
pub fn playback_lease_end_statement() -> &'static str {
    "WITH zero AS (UPDATE playback_leases SET expires_at = 0 WHERE user_id = $1 AND 0 = ANY($2)) UPDATE playback_lease_slots SET expires_at = 0 WHERE user_id = $1 AND slot = ANY($2)"
}

pub fn playback_lease_slots_seal_statement() -> &'static str {
    "UPDATE playback_lease_slots SET expires_at = 0 WHERE user_id = $1 AND expires_at > 0 AND (expires_at <= $2 OR continuation_deadline <= $2)"
}

pub fn playback_lease_seal_statement() -> &'static str {
    "UPDATE playback_leases SET expires_at = 0 WHERE user_id = $1 AND expires_at > 0 AND (expires_at <= $2 OR (continuation_epoch = epoch AND continuation_deadline <= $2))"
}

pub fn playback_lease_slot_touch_statement() -> &'static str {
    "UPDATE playback_lease_slots SET expires_at = LEAST(GREATEST(playback_lease_slots.expires_at, $5), playback_lease_slots.continuation_deadline), updated_at = GREATEST(playback_lease_slots.updated_at, $6) FROM (SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE) AS writer_fence WHERE user_id = $1 AND session_id = $2 AND play_id = $3 AND epoch = $4 AND playback_lease_slots.expires_at > $6 AND playback_lease_slots.continuation_deadline > $6 RETURNING expires_at"
}

pub fn playback_lease_slot_release_statement() -> &'static str {
    "UPDATE playback_lease_slots SET expires_at = 0, updated_at = GREATEST(playback_lease_slots.updated_at, $5) FROM (SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE) AS writer_fence WHERE user_id = $1 AND session_id = $2 AND play_id = $3 AND epoch = $4 AND playback_lease_slots.expires_at > $5 AND playback_lease_slots.continuation_deadline > $5 RETURNING epoch"
}

pub fn playback_lease_slots_live_statement() -> &'static str {
    "SELECT MIN(LEAST(expires_at, continuation_deadline)) AS lapse FROM playback_lease_slots WHERE user_id = $1 AND expires_at > $2 AND continuation_deadline > $2"
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn lease() -> LeaseRow {
        LeaseRow {
            session_id: "sess-1".to_string(),
            track_id: "track-9".to_string(),
            play_id: "play-7".to_string(),
            epoch: 3,
            expires_at: NOW + 30,
            continuation_deadline: NOW + 900,
        }
    }

    #[test]
    fn deadline_prefers_positive_app_then_mirror_duration() {
        let mut meta = crate::meter_sink::TrackMeterMeta {
            track_duration_ms: Some(180_001),
            mb_duration_ms: Some(240_000),
            ..Default::default()
        };
        assert_eq!(continuation_deadline(NOW, meta), NOW + 181 + 120);
        meta.track_duration_ms = Some(0);
        assert_eq!(continuation_deadline(NOW, meta), NOW + 240 + 120);
    }

    #[test]
    fn deadline_uses_finite_fallback_without_authoritative_duration() {
        let meta = crate::meter_sink::TrackMeterMeta {
            mb_duration_ms: Some(0),
            bitrate_kbps: Some(1),
            file_bytes: Some(50_000_000),
            ..Default::default()
        };
        assert_eq!(continuation_deadline(NOW, meta), NOW + 900);
        assert_eq!(continuation_deadline(u64::MAX - 1, meta), u64::MAX);
    }

    #[test]
    fn subscription_gate_reasons() {
        let entitled = EffectivePlan {
            plan: "plus".to_string(),
            entitled: true,
        };
        assert_eq!(subscription_refusal(&entitled, false), None);
        assert_eq!(subscription_refusal(&entitled, true), None);
        let closed = EffectivePlan {
            plan: "free".to_string(),
            entitled: false,
        };
        assert_eq!(
            subscription_refusal(&closed, false),
            Some(SubscriptionRefusal::NeverSubscribed)
        );
        assert_eq!(
            subscription_refusal(&closed, true),
            Some(SubscriptionRefusal::Lapsed)
        );
        assert_eq!(
            SubscriptionRefusal::NeverSubscribed.reason(),
            "never_subscribed"
        );
        assert_eq!(SubscriptionRefusal::Lapsed.reason(), "lapsed");
    }

    #[test]
    fn lease_liveness_and_retry_after() {
        let row = lease();
        assert!(row.is_live(NOW));
        assert!(row.is_live(NOW + 29));
        assert!(!row.is_live(NOW + 30), "at expiry the lease is free");
        assert_eq!(row.retry_after_secs(NOW), 30);
        assert_eq!(row.retry_after_secs(NOW + 45), 0);
    }

    #[test]
    fn continuation_needs_the_exact_session_play_track_and_live_lease() {
        let row = lease();
        assert!(row.is_continuation("sess-1", "play-7", "track-9", row.expires_at - 1));
        assert!(!row.is_continuation("sess-2", "play-7", "track-9", NOW));
        assert!(!row.is_continuation("sess-1", "play-8", "track-9", NOW));
        assert!(!row.is_continuation("sess-1", "play-7", "track-8", NOW));
        assert!(!row.is_continuation("sess-1", "play-7", "track-9", row.expires_at));
        assert!(!row.is_continuation("sess-1", "play-7", "track-9", row.expires_at + 1));
    }

    #[test]
    fn heartbeat_classification() {
        let row = lease();
        assert_eq!(
            LeaseHeartbeat::classify(Some(&row), "sess-1", "play-7", 3, row.expires_at - 1),
            LeaseHeartbeat::Active
        );
        for now in [row.expires_at, row.expires_at + 1] {
            assert_eq!(
                LeaseHeartbeat::classify(Some(&row), "sess-1", "play-7", 3, now),
                LeaseHeartbeat::Expired
            );
        }
        assert_eq!(
            LeaseHeartbeat::classify(Some(&row), "sess-1", "play-7", 2, row.expires_at),
            LeaseHeartbeat::Superseded
        );
        assert_eq!(
            LeaseHeartbeat::classify(Some(&row), "sess-2", "play-7", 3, NOW),
            LeaseHeartbeat::Superseded
        );
        assert_eq!(
            LeaseHeartbeat::classify(Some(&row), "sess-1", "play-9", 3, NOW),
            LeaseHeartbeat::Superseded
        );
        assert_eq!(
            LeaseHeartbeat::classify(None, "sess-1", "play-7", 3, NOW),
            LeaseHeartbeat::Expired
        );
        assert_eq!(LeaseHeartbeat::Active.as_str(), "active");
        assert_eq!(LeaseHeartbeat::Superseded.as_str(), "superseded");
        assert_eq!(LeaseHeartbeat::Expired.as_str(), "expired");
    }

    fn slot(slot: u32, session: &str, play: &str, expires_at: u64) -> SlotRow {
        (
            slot,
            LeaseRow {
                session_id: session.to_string(),
                track_id: "track".to_string(),
                play_id: play.to_string(),
                epoch: 1,
                expires_at,
                continuation_deadline: NOW + 900,
            },
        )
    }

    fn slot_for(
        rows: &[SlotRow],
        session: &str,
        reported: (&[&str], u32),
        cap: u32,
        takeover: bool,
    ) -> Result<(u32, Vec<u32>), u64> {
        let reported = Reported {
            silent: reported.0.iter().map(ToString::to_string).collect(),
            unleased: reported.1,
        };
        match choose_lease_slot(rows, session, &reported, cap, takeover, NOW) {
            SlotChoice::Use { slot, ends } => Ok((slot, ends)),
            SlotChoice::Held { retry_after_secs } => Err(retry_after_secs),
        }
    }

    const QUIET: (&[&str], u32) = (&[], 0);

    #[test]
    fn slot_choice_fills_free_slots_up_to_the_plan_cap() {
        let free = |slot| Ok((slot, vec![]));
        assert_eq!(slot_for(&[], "a", QUIET, 2, false), free(0));
        let one = [slot(0, "a", "p0", NOW + 30)];
        assert_eq!(slot_for(&one, "b", QUIET, 2, false), free(1));
        assert_eq!(slot_for(&one, "b", QUIET, 1, false), Err(30));
        assert_eq!(slot_for(&one, "b", QUIET, 1, true), free(0));
        assert_eq!(slot_for(&one, "b", QUIET, 0, false), Err(30));
        let full = [slot(0, "a", "p0", NOW + 30), slot(1, "b", "p1", NOW + 10)];
        assert_eq!(slot_for(&full, "b", QUIET, 2, false), free(1));
        assert_eq!(slot_for(&full, "c", QUIET, 2, false), Err(10));
        assert_eq!(slot_for(&full, "c", QUIET, 2, true), free(1));
        let freed = [slot(0, "a", "p0", 0), slot(1, "b", "p1", NOW)];
        assert_eq!(slot_for(&freed, "c", QUIET, 2, false), free(0));
        let gap = [slot(0, "a", "p0", NOW + 30), slot(1, "b", "p1", 0)];
        assert_eq!(slot_for(&gap, "c", QUIET, 2, false), free(1));
        let own = [slot(1, "a", "p1", 0)];
        assert_eq!(slot_for(&own, "a", QUIET, 2, false), free(1));
        let many: Vec<SlotRow> = (0..MAX_LEASE_SLOTS)
            .map(|n| slot(n, &format!("s{n}"), &format!("p{n}"), NOW + 30))
            .collect();
        assert_eq!(slot_for(&many, "x", QUIET, u32::MAX, false), Err(30));
    }

    #[test]
    fn a_lowered_cap_ends_the_leases_that_no_longer_fit() {
        let lowered = [slot(0, "a", "p0", NOW + 30), slot(2, "b", "p2", NOW + 5)];
        assert_eq!(slot_for(&lowered, "c", QUIET, 2, false), Err(5));
        // Only `a` plays beside it, so `b` goes on in a slot that the plan still has.
        assert_eq!(slot_for(&lowered, "b", QUIET, 2, false), Ok((1, vec![2])));
        assert_eq!(slot_for(&lowered, "c", QUIET, 2, true), Ok((1, vec![2])));
        // A device that plays keeps its place only while the others leave room for its next song.
        assert_eq!(slot_for(&lowered, "a", QUIET, 1, false), Err(5));
        assert_eq!(slot_for(&lowered, "a", QUIET, 1, true), Ok((0, vec![2])));
        assert_eq!(
            slot_for(&lowered, "a", (&["b"], 0), 1, false),
            Ok((0, vec![2]))
        );
        assert_eq!(slot_for(&lowered, "b", QUIET, 1, false), Err(30));
        assert_eq!(slot_for(&lowered, "b", QUIET, 1, true), Ok((0, vec![2])));
        assert_eq!(slot_for(&lowered, "c", QUIET, 1, true), Ok((0, vec![2])));
    }

    #[test]
    fn a_silent_session_gives_up_its_slot_and_a_device_without_a_lease_counts() {
        let full = [slot(0, "a", "p0", NOW + 30), slot(1, "b", "p1", NOW + 10)];
        assert_eq!(slot_for(&full, "c", (&["a"], 0), 2, false), Ok((0, vec![])));
        assert_eq!(slot_for(&full, "c", (&["a"], 1), 2, false), Err(10));
        assert_eq!(slot_for(&full, "c", (&["a"], 1), 2, true), Ok((0, vec![])));
        // A paused session has no more right to a full plan than a new one. One that plays goes on.
        assert_eq!(slot_for(&full, "a", (&["a"], 0), 2, false), Ok((0, vec![])));
        assert_eq!(slot_for(&full, "a", (&["a"], 1), 2, false), Err(10));
        assert_eq!(slot_for(&full, "a", (&[], 1), 2, false), Ok((0, vec![])));
        let three = [
            slot(0, "a", "p0", NOW + 30),
            slot(1, "b", "p1", NOW + 10),
            slot(2, "d", "p2", NOW + 20),
        ];
        assert_eq!(
            slot_for(&three, "c", (&["a", "b"], 0), 2, false),
            Ok((0, vec![1])),
            "no silent session keeps a lease that it could resume past the cap"
        );
    }

    #[test]
    fn holder_row_matches_the_play_then_any_slot() {
        let rows = vec![slot(0, "a", "p0", NOW + 30), slot(1, "b", "p1", NOW + 30)];
        assert_eq!(holder_row(rows.clone(), "p1").unwrap().play_id, "p1");
        assert_eq!(holder_row(rows, "gone").unwrap().play_id, "p0");
        assert_eq!(holder_row(Vec::new(), "p0"), None);
    }
    #[test]
    fn a_replaced_ended_or_lapsed_play_no_longer_holds_a_slot() {
        let held = |play: &str, epoch: u64, slots: &[SlotRow], now: u64| {
            lease_holds(slots, play, epoch, now)
        };
        let live = LeaseRow {
            play_id: "play-7".into(),
            epoch: 2,
            expires_at: NOW + 600,
            continuation_deadline: NOW + 600,
            ..lease()
        };
        let slots = vec![(0, live.clone())];
        assert!(held("play-7", 2, &slots, NOW));
        assert!(!held("play-7", 1, &slots, NOW), "another epoch");
        assert!(!held("play-8", 2, &slots, NOW), "a replaced play");
        assert!(!held("play-7", 2, &slots, NOW + 600), "a lapsed window");
        let ended = LeaseRow {
            expires_at: 0,
            ..live
        };
        assert!(!held("play-7", 2, &[(0, ended)], NOW), "an ended play");
        assert!(!held("play-7", 2, &[], NOW));
    }
}
