//! Missing-track requests (queue row 161, migration 0065).
//!
//! Members on an entitled paid plan whose `plan_features` row enables
//! `track_requests`, and admins, ask for a MusicBrainz recording or release
//! that has no audio yet. Requests are deduplicated per target (one `open`
//! row per kind and MBID); a later asker becomes a supporter of the open
//! row. Admins decline or fulfil requests, and an open request is
//! fulfilled automatically once a shared library ledger row carries its
//! target (a lazy sweep run on queue reads, so the ingest write path is
//! never touched).
//!
//! The whole surface is dormant unless the Worker var
//! `TRACK_REQUESTS_ENABLED` is `"1"` (`Config::track_requests`): with the
//! flag off every route answers the plain unknown-path 404 before
//! authentication or any store read.
//!
//! This module holds the pure decisions plus the parameterized statements
//! and their transaction bodies. `PgStore` and the disposable-database
//! tests run the same functions.

use serde::Serialize;

use crate::billing::EffectivePlan;
use crate::plan_limits::PlanId;

/// The only feature `plan_features.feature` may hold today (CHECK in
/// migration 0065).
pub const FEATURE_TRACK_REQUESTS: &str = "track_requests";
/// Upper bound for an admin-set monthly quota (CHECK in migration 0065).
pub const MAX_MONTHLY_QUOTA: u32 = 10_000;
/// Rows the member list returns (most recent first).
pub const MEMBER_LIST_MAX: i64 = 100;
/// Rows the admin queue returns (open first, most supported first).
pub const ADMIN_LIST_MAX: i64 = 200;
/// Releases one mirror search returns.
pub const SEARCH_MAX: i64 = 20;
/// Tracks one release view returns.
pub const RELEASE_TRACKS_MAX: i64 = 500;
/// Search text bounds, in characters after trimming.
pub const QUERY_MIN_CHARS: usize = 3;
pub const QUERY_MAX_CHARS: usize = 100;

/// Audit action for an admin status change (old-to-new in `details`).
pub const STATUS_CHANGED_AUDIT_ACTION: &str = "track_request.status_changed";
/// Audit action for an admin plan-feature write (old-to-new in `details`).
pub const PLAN_FEATURE_CHANGED_AUDIT_ACTION: &str = "plan_feature.changed";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    Recording,
    Release,
}

impl TargetKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "recording" => Some(Self::Recording),
            "release" => Some(Self::Release),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Release => "release",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestStatus {
    Open,
    Fulfilled,
    Declined,
}

impl RequestStatus {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "open" => Some(Self::Open),
            "fulfilled" => Some(Self::Fulfilled),
            "declined" => Some(Self::Declined),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Fulfilled => "fulfilled",
            Self::Declined => "declined",
        }
    }
}

/// One `plan_features` row for the `track_requests` feature, joined onto
/// every `plans` row: a plan with no row reads as disabled with no quota.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanFeatureRow {
    pub plan_id: String,
    pub enabled: bool,
    pub monthly_quota: Option<u32>,
    /// 0 for a migration seed or a plan with no row.
    pub updated_at: u64,
    /// Bumped by every admin write; an admin write names the revision it
    /// last saw. 0 for a migration seed or a plan with no row.
    pub revision: u64,
}

/// How many requests the caller may make this UTC month.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Allowance {
    /// Admins: no quota.
    Unlimited,
    /// Paid tiers: the plan's monthly quota (0 means exhausted), for
    /// display. The spend transaction re-resolves the live plan and
    /// re-reads its feature row, so a downgrade, lapse or admin edit that
    /// lands after this read still governs the spend.
    Monthly { plan_id: &'static str, limit: u32 },
}

/// Who may request, and how much. Admins always may. Members need an
/// entitled paid plan (never the reserved `free` row) whose feature row is
/// enabled; a missing quota reads as 0, never unlimited.
pub fn allowance(
    is_admin: bool,
    effective: &EffectivePlan,
    features: &[PlanFeatureRow],
) -> Option<Allowance> {
    if is_admin {
        return Some(Allowance::Unlimited);
    }
    if !effective.entitled || effective.plan == PlanId::Free {
        return None;
    }
    let row = features
        .iter()
        .find(|row| row.plan_id == effective.plan.as_str())?;
    row.enabled.then(|| Allowance::Monthly {
        plan_id: effective.plan.as_str(),
        limit: row.monthly_quota.unwrap_or(0),
    })
}

/// `[start, next)` Unix seconds of the UTC calendar month holding `now`.
pub fn month_window(now: u64) -> (u64, u64) {
    let days = (now / 86_400) as i64;
    let (year, month) = year_month_of_days(days);
    let start = days_from_civil(year, month) as u64 * 86_400;
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let next = days_from_civil(next_year, next_month) as u64 * 86_400;
    (start, next)
}

// Howard Hinnant's civil-date algorithms, as in `ledger::civil_from_days`.
fn year_month_of_days(days: i64) -> (i64, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month)
}

fn days_from_civil(year: i64, month: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let month = i64::from(month);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Trim and bound member search text. `None` rejects.
pub fn normalize_query(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let chars = trimmed.chars().count();
    if !(QUERY_MIN_CHARS..=QUERY_MAX_CHARS).contains(&chars)
        || trimmed.chars().any(char::is_control)
        || !has_trigram_term(trimmed)
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// `pg_trgm` extracts trigrams only from alphanumeric words, so an
/// `ILIKE` pattern without a 3-character alphanumeric run cannot use the
/// trigram indexes and would scan the mirror.
fn has_trigram_term(query: &str) -> bool {
    let mut run = 0;
    for ch in query.chars() {
        run = if ch.is_alphanumeric() { run + 1 } else { 0 };
        if run >= 3 {
            return true;
        }
    }
    false
}

/// `ILIKE` substring pattern with the LIKE metacharacters escaped (the
/// statement keeps the default `\` escape).
pub fn like_pattern(query: &str) -> String {
    let mut out = String::with_capacity(query.len() + 2);
    out.push('%');
    for ch in query.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('%');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(plan: PlanId, entitled: bool) -> EffectivePlan {
        EffectivePlan { plan, entitled }
    }

    fn features() -> Vec<PlanFeatureRow> {
        vec![
            PlanFeatureRow {
                plan_id: "plus".into(),
                enabled: true,
                monthly_quota: Some(5),
                updated_at: 0,
                revision: 0,
            },
            PlanFeatureRow {
                plan_id: "pro".into(),
                enabled: false,
                monthly_quota: Some(15),
                updated_at: 0,
                revision: 0,
            },
            PlanFeatureRow {
                plan_id: "max".into(),
                enabled: true,
                monthly_quota: None,
                updated_at: 0,
                revision: 0,
            },
            PlanFeatureRow {
                plan_id: "free".into(),
                enabled: true,
                monthly_quota: Some(100),
                updated_at: 0,
                revision: 0,
            },
        ]
    }

    #[test]
    fn allowance_follows_role_entitlement_and_plan_features() {
        let rows = features();
        // Admins are never capped, entitled or not.
        assert_eq!(
            allowance(true, &plan(PlanId::Free, false), &rows),
            Some(Allowance::Unlimited)
        );
        assert_eq!(
            allowance(false, &plan(PlanId::Plus, true), &rows),
            Some(Allowance::Monthly {
                plan_id: "plus",
                limit: 5
            })
        );
        // Disabled feature, unentitled plan and the reserved free row
        // (even with an enabled row) all refuse.
        assert_eq!(allowance(false, &plan(PlanId::Pro, true), &rows), None);
        assert_eq!(allowance(false, &plan(PlanId::Plus, false), &rows), None);
        assert_eq!(allowance(false, &plan(PlanId::Free, true), &rows), None);
        // A missing quota is zero, never unlimited.
        assert_eq!(
            allowance(false, &plan(PlanId::Max, true), &rows),
            Some(Allowance::Monthly {
                plan_id: "max",
                limit: 0
            })
        );
        // A plan with no feature row is disabled.
        assert_eq!(allowance(false, &plan(PlanId::Plus, true), &[]), None);
    }

    #[test]
    fn month_window_spans_the_utc_calendar_month() {
        // 2026-12-02T12:00:00Z.
        let now = 1_796_212_800;
        assert_eq!(month_window(now), (1_796_083_200, 1_798_761_600));
        // December rolls into January; the first second belongs to it.
        assert_eq!(month_window(1_798_761_600).0, 1_798_761_600);
        // Leap February 2028: 29 days.
        let (start, next) = month_window(1_834_185_600);
        assert_eq!(next - start, 29 * 86_400);
        assert_eq!(month_window(0), (0, 31 * 86_400));
    }

    #[test]
    fn queries_are_bounded_and_like_escaped() {
        assert_eq!(normalize_query("  abc "), Some("abc".to_string()));
        assert_eq!(normalize_query("ab"), None);
        // No 3-character alphanumeric run: not trigram-indexable.
        assert_eq!(normalize_query("a b c d"), None);
        assert_eq!(normalize_query("%%%_"), None);
        assert_eq!(normalize_query("Ölé x"), Some("Ölé x".to_string()));
        assert_eq!(normalize_query(&"x".repeat(101)), None);
        assert_eq!(normalize_query("a\u{0}b"), None);
        assert_eq!(like_pattern(r"50%_a\b"), r"%50\%\_a\\b%");
    }

    #[test]
    fn kinds_and_statuses_parse_exactly() {
        assert_eq!(TargetKind::parse("release"), Some(TargetKind::Release));
        assert_eq!(TargetKind::parse("Release"), None);
        assert_eq!(
            RequestStatus::parse("declined"),
            Some(RequestStatus::Declined)
        );
        assert_eq!(RequestStatus::parse(" open"), None);
        for status in [
            RequestStatus::Open,
            RequestStatus::Fulfilled,
            RequestStatus::Declined,
        ] {
            assert_eq!(RequestStatus::parse(status.as_str()), Some(status));
        }
    }
}
