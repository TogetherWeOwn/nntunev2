//! Inert selection of caller-supplied eligible subscription keys.
//!
//! This module does not query, schedule, persist, or dispatch work. The
//! caller must supply the complete eligible set and stable, unique keys (the
//! billing schema makes `stripe_subscription_id` unique). Keys and cursors
//! use Rust's bytewise string ordering, not a database collation.

pub const CRON: &str = "0 * * * *";
pub const BATCH_SIZE: i64 = 16;
// Scheduled events carry integer epoch milliseconds in the JavaScript Date range.
const MAX_EPOCH_MILLIS: f64 = 8_640_000_000_000_000.0;

/// Accept only the hourly trigger with a usable scheduled timestamp.
pub fn scheduled_hour(cron: &str, millis: f64) -> Option<i64> {
    (cron == CRON && (0.0..=MAX_EPOCH_MILLIS).contains(&millis) && millis.fract() == 0.0)
        .then(|| (millis / 3_600_000.0).floor() as i64)
}

/// One bounded, rotating window over the same due set. A persistent
/// failure stays eligible, but cannot hold a place at the front forever.
/// Parameters: UTC scheduled hour, positive batch size.
pub const DUE_TARGETS: &str = r#"
    WITH due AS (
        SELECT user_id, NULL::text AS subscription_id FROM billing_operations
        WHERE kind = 'checkout' AND state IN ('pending', 'submitted', 'needs_reconcile')
        UNION ALL
        SELECT user_id, stripe_subscription_id FROM subscriptions
        WHERE status IN ('incomplete', 'active', 'past_due', 'unpaid', 'paused')
          AND (paid_through_at IS NULL OR paid_through_at <= now())
    ), ordered AS (
        SELECT due.*, row_number() OVER (
            ORDER BY due.user_id COLLATE "C", subscription_id COLLATE "C" NULLS FIRST
        ) - 1 AS slot, count(*) OVER () AS eligible
        FROM due JOIN users ON users.id = due.user_id AND users.deleting_at IS NULL
    )
    SELECT user_id, subscription_id FROM ordered
    ORDER BY (slot - (($1 % eligible) * $2 % eligible) + eligible) % eligible
    LIMIT $2"#;

/// Duplicate keys are rejected rather than silently dropping eligible entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DuplicateKey;

/// Select at most `limit` keys in circular order strictly after `cursor`.
///
/// `None` starts at the smallest key. The returned cursor is the last key
/// selected, or the original cursor when the batch is empty. A cursor need
/// not be present in the set. Each key appears at most once per batch.
///
/// Repeated batches reach every key only for a stable eligibility set and
/// when the caller atomically persists and advances the returned cursor.
/// This function establishes no concurrency, scheduling, or delivery guarantee.
pub fn select<'a>(
    eligible: &[&'a str],
    cursor: Option<&'a str>,
    limit: usize,
) -> Result<(Vec<&'a str>, Option<&'a str>), DuplicateKey> {
    let mut keys = eligible.to_vec();
    keys.sort_unstable();
    if keys.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(DuplicateKey);
    }
    let start = cursor.map_or(0, |cursor| keys.partition_point(|key| *key <= cursor));
    let count = limit.min(keys.len());
    let selected: Vec<_> = keys[start..]
        .iter()
        .chain(keys[..start].iter())
        .take(count)
        .copied()
        .collect();
    let next = selected.last().copied().or(cursor);
    Ok((selected, next))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_hourly_trigger_and_clock() {
        assert_eq!(scheduled_hour(CRON, 7_200_000.0), Some(2));
        assert_eq!(scheduled_hour("5 * * * *", 7_200_000.0), None);
        assert_eq!(scheduled_hour(CRON, f64::NAN), None);
        assert_eq!(scheduled_hour(CRON, -1.0), None);
    }
}
