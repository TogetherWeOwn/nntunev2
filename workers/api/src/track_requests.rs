//! Missing-track requests (queue row 161, migration 0066).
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
use tokio_postgres::{error::SqlState, types::Type, Row};

use crate::billing::EffectivePlan;
use crate::handlers::StoreError;
use crate::plan_limits::PlanId;
use crate::postgres::{PgConnect, PgQuery};

/// The only feature `plan_features.feature` may hold today (CHECK in
/// migration 0066).
pub const FEATURE_TRACK_REQUESTS: &str = "track_requests";
/// Upper bound for an admin-set monthly quota (CHECK in migration 0066).
pub const MAX_MONTHLY_QUOTA: i32 = 10_000;
/// Stored `monthly_quota` of an unlimited plan (0075); NULL reads as 0.
pub const UNLIMITED_QUOTA: i32 = -1;
/// The limit an unlimited plan resolves to: no count reaches it.
pub const UNLIMITED: u32 = u32::MAX;

/// -1 is [`UNLIMITED`]; NULL or any other negative value is 0 (fail closed).
pub fn limit_of(quota: Option<i32>) -> u32 {
    match quota {
        Some(UNLIMITED_QUOTA) => UNLIMITED,
        Some(quota) => u32::try_from(quota).unwrap_or(0),
        None => 0,
    }
}
/// Monthly requests a service account may make when the Worker var is unset.
pub const SERVICE_DEFAULT_REQUESTS: u32 = 5_000;

/// `SERVICE_ACCOUNT_MONTHLY_REQUESTS`: -1 is unlimited; an unset, blank or
/// unreadable value is the default, never unlimited.
pub fn service_limit(raw: Option<&str>) -> u32 {
    match raw.map(str::trim).map(str::parse::<i32>) {
        Some(Ok(quota)) if (UNLIMITED_QUOTA..=1_000_000).contains(&quota) => limit_of(Some(quota)),
        _ => SERVICE_DEFAULT_REQUESTS,
    }
}
/// Rows the member list returns (most recent first).
pub const MEMBER_LIST_MAX: i64 = 100;
/// Rows the admin queue returns (open first, most supported first).
pub const ADMIN_LIST_MAX: i64 = 200;
/// Releases one mirror search returns.
pub const SEARCH_MAX: i64 = 20;
/// Candidate releases each search branch may contribute before ordering.
const SEARCH_BRANCH_MAX: i64 = 200;
/// Tracks one release view returns.
pub const RELEASE_TRACKS_MAX: i64 = 500;
/// Search text bounds, in characters after trimming.
pub const QUERY_MIN_CHARS: usize = 3;
/// Statement deadline for one mirror search.
const SEARCH_TIMEOUT_MS: u64 = 2_000;
pub const QUERY_MAX_CHARS: usize = 100;
/// Copied mirror text is capped to the column CHECK.
const TEXT_MAX_CHARS: usize = 1024;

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
    /// -1 ([`UNLIMITED_QUOTA`]) is unlimited; NULL reads as 0.
    pub monthly_quota: Option<i32>,
    /// 0 for a migration seed or a plan with no row.
    pub updated_at: u64,
    /// Bumped by every admin write; an admin write names the revision it
    /// last saw. 0 for a migration seed or a plan with no row.
    pub revision: u64,
}

/// How many requests the caller may make this quota window
/// ([`QUOTA_WINDOW_SQL`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Allowance {
    /// Admins: no quota.
    Unlimited,
    /// Owner queue: unlimited, with no joins to earlier shared requests.
    OwnerOnly,
    /// Paid tiers: the plan's quota ([`UNLIMITED`] for -1), for
    /// display. The spend transaction re-resolves the live plan and
    /// re-reads its feature row, so a downgrade, lapse or admin edit that
    /// lands after this read still governs the spend.
    Monthly { plan_id: &'static str, limit: u32 },
    /// A service account: the deploy-set monthly cap ([`service_limit`]),
    /// counted in the same window as a member's.
    Service { limit: u32 },
}

/// Who may request, and how much. Admins always may. Members need an
/// entitled paid plan (never the reserved `free` row) whose feature row is
/// enabled; a missing quota reads as 0, only -1 is unlimited.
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
        limit: limit_of(row.monthly_quota),
    })
}

/// The member's paid billing period: of the paid invoices whose Stripe
/// line period holds `now`, the earliest start (a mid-period proration never
/// restarts the count); the latest paid end at or before `now`; and the
/// latest subscription period end after `now`. [`quota_window`] combines them.
pub const QUOTA_WINDOW_SQL: &str = "SELECT c.start_unix, c.end_unix, \
       (SELECT EXTRACT(EPOCH FROM MAX(period_end))::BIGINT FROM paid_invoice_history \
         WHERE user_id = $1 AND period_end <= to_timestamp($2::bigint) \
           AND (c.sub IS NULL OR stripe_subscription_id = c.sub)) AS prev_end, \
       (SELECT EXTRACT(EPOCH FROM MAX(current_period_end))::BIGINT FROM subscriptions \
         WHERE user_id = $1 AND current_period_end > to_timestamp($2::bigint)) AS next_end \
     FROM (SELECT 1) AS one LEFT JOIN LATERAL ( \
       SELECT EXTRACT(EPOCH FROM period_start)::BIGINT AS start_unix, \
         EXTRACT(EPOCH FROM period_end)::BIGINT AS end_unix, stripe_subscription_id AS sub \
       FROM paid_invoice_history WHERE user_id = $1 AND period_start <= to_timestamp($2::bigint) \
         AND period_end > to_timestamp($2::bigint) \
       ORDER BY period_start ASC, period_end DESC LIMIT 1) AS c ON TRUE";

/// Longest renewal gap still read as the next billing period: the renewal
/// settlement allowance plus the seven-day past-due grace.
pub const RENEWAL_GAP_SECS: u64 = 8 * 86_400;

/// `[start, end)` of the quota window holding `now`: the paid period, not
/// before its subscription's previous paid end (a proration billed on the
/// renewal stays behind); in a renewal gap or grace under
/// [`RENEWAL_GAP_SECS`], the last paid end to the subscription's next end
/// (else to the gap's end); otherwise the UTC calendar month.
pub fn quota_window(
    now: u64,
    current: Option<(u64, u64)>,
    prev_end: Option<u64>,
    next_end: Option<u64>,
) -> (u64, u64) {
    match (current, prev_end, next_end) {
        (Some((start, end)), prev, _) => (prev.map_or(start, |p| p.max(start)), end),
        (None, Some(prev), next) if now.saturating_sub(prev) < RENEWAL_GAP_SECS => {
            (prev, next.unwrap_or(prev + RENEWAL_GAP_SECS))
        }
        _ => month_window(now),
    }
}

/// [`quota_window`] for `user_id` from [`QUOTA_WINDOW_SQL`].
pub async fn quota_window_on(
    client: &impl PgQuery,
    user_id: &str,
    now: u64,
) -> Result<(u64, u64), StoreError> {
    let row = client
        .query_typed_one(
            QUOTA_WINDOW_SQL,
            &[(&user_id, Type::TEXT), (&i64_of(now)?, Type::INT8)],
        )
        .await
        .map_err(|_| StoreError)?;
    let at = |column: &str| -> Result<Option<u64>, StoreError> {
        get::<Option<i64>>(&row, column)?.map(u64_of).transpose()
    };
    let current = at("start_unix")?.zip(at("end_unix")?);
    Ok(quota_window(now, current, at("prev_end")?, at("next_end")?))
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

fn bounded_text(raw: String) -> String {
    raw.chars().take(TEXT_MAX_CHARS).collect()
}

/// Server-resolved request target: the title and artist come from the
/// mirror, never from the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestTarget {
    pub kind: TargetKind,
    pub mbid: String,
    pub title: String,
    pub artist_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateOutcome {
    /// A new open request with the caller as its first supporter.
    Created(String),
    /// The caller joined an existing open request (one quota unit).
    Joined(String),
    /// The caller already supports the open request; nothing changed and
    /// no quota was spent.
    AlreadySupporting(String),
    /// The caller can already play the target (own or shared ledger row).
    AlreadyAvailable,
    /// The monthly allowance is spent; carries the count used and the
    /// cap that governed the refusal.
    QuotaExhausted {
        used: u32,
        limit: u32,
    },
    SharedRequest,
    /// The open request's fetch failed or awaits review: joining would
    /// charge for a song that is not coming. Nothing was spent.
    NotFindable,
    /// The plan's feature row was switched off (or removed) before the
    /// spend transaction read it.
    NotEligible,
    /// The caller's account is scheduled for deletion.
    AccountDeleting,
}

/// One request as a member or an admin sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrackRequestRow {
    pub id: String,
    pub kind: String,
    pub mbid: String,
    pub title: String,
    pub artist_name: Option<String>,
    pub status: String,
    pub created_at: u64,
    pub resolved_at: Option<u64>,
    pub supporters: u32,
    /// Bumped by every status change; an admin status write names the
    /// revision it last saw.
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusOutcome {
    Applied {
        previous: RequestStatus,
    },
    NotFound,
    /// Reopening would create a second open request for the same target.
    OpenConflict,
    /// The locked status or revision differs from the one the caller
    /// last saw.
    Stale {
        current: RequestStatus,
    },
    ActorNotAdmin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanFeatureOutcome {
    Applied {
        previous: Option<(bool, Option<i32>)>,
    },
    PlanMissing,
    /// The row's revision differs from the one the caller last saw.
    Stale,
    ActorNotAdmin,
}

/// Availability and request state of one target for the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TargetState {
    pub mbid: String,
    pub kind: String,
    pub available: bool,
    /// The newest request the caller supports (open first); other
    /// members' request ids and closed history never surface.
    pub request_id: Option<String>,
    pub request_status: Option<String>,
    pub supporting: bool,
    /// Some open request with at least one supporter exists, so asking
    /// joins it.
    pub open_request: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseHit {
    pub mbid: String,
    pub title: String,
    pub artist_name: Option<String>,
    pub year: Option<i16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseTrackHit {
    pub recording_mbid: String,
    pub title: String,
    pub duration_ms: Option<i32>,
    pub medium_no: i16,
    pub track_no: i16,
}

fn u64_of(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| StoreError)
}

fn i64_of(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| StoreError)
}

fn get<'a, T: tokio_postgres::types::FromSql<'a>>(
    row: &'a Row,
    name: &str,
) -> Result<T, StoreError> {
    row.try_get(name).map_err(|_| StoreError)
}

// --- App database -----------------------------------------------------------------------

const PLAN_FEATURES_SQL: &str = "SELECT p.id AS plan_id, COALESCE(f.enabled, FALSE) AS enabled, \
     f.monthly_quota, COALESCE(f.updated_at, 0) AS updated_at, \
     COALESCE(f.revision, 0) AS revision \
     FROM plans p LEFT JOIN plan_features f ON f.plan_id = p.id AND f.feature = 'track_requests' \
     ORDER BY p.price_cents ASC, p.id ASC";

pub async fn plan_features_on(client: &impl PgQuery) -> Result<Vec<PlanFeatureRow>, StoreError> {
    let rows = client
        .query_typed(PLAN_FEATURES_SQL, &[])
        .await
        .map_err(|_| StoreError)?;
    rows.iter()
        .map(|row| {
            let quota: Option<i32> = get(row, "monthly_quota")?;
            Ok(PlanFeatureRow {
                plan_id: get(row, "plan_id")?,
                enabled: get(row, "enabled")?,
                monthly_quota: quota,
                updated_at: u64_of(get(row, "updated_at")?)?,
                revision: u64_of(get(row, "revision")?)?,
            })
        })
        .collect()
}

const USAGE_SQL: &str = "SELECT count(*) AS used FROM track_request_supporters s \
     JOIN track_requests r ON r.id = s.request_id \
     WHERE s.user_id = $1 AND s.requested_at >= $2 AND s.requested_at < $3 \
       AND r.status <> 'declined'";

/// Spent units: supporter rows the user created inside `[start, end)`.
/// A request whose status is `declined` refunds its unit to every
/// supporter; reopening it charges them again.
pub async fn usage_on(
    client: &impl PgQuery,
    user_id: &str,
    (start, end): (u64, u64),
) -> Result<u32, StoreError> {
    let row = client
        .query_typed_one(
            USAGE_SQL,
            &[
                (&user_id, Type::TEXT),
                (&i64_of(start)?, Type::INT8),
                (&i64_of(end)?, Type::INT8),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    u32::try_from(get::<i64>(&row, "used")?).map_err(|_| StoreError)
}

fn request_row(row: &Row) -> Result<TrackRequestRow, StoreError> {
    Ok(TrackRequestRow {
        id: get(row, "id")?,
        kind: get(row, "target_kind")?,
        mbid: get(row, "target_mbid")?,
        title: get(row, "title")?,
        artist_name: get(row, "artist_name")?,
        status: get(row, "status")?,
        created_at: u64_of(get(row, "created_at")?)?,
        resolved_at: get::<Option<i64>>(row, "resolved_at")?
            .map(u64_of)
            .transpose()?,
        supporters: u32::try_from(get::<i64>(row, "supporters")?).map_err(|_| StoreError)?,
        revision: u64_of(get(row, "revision")?)?,
    })
}

const MEMBER_LIST_SQL: &str = "SELECT r.id, r.target_kind, r.target_mbid, r.title, r.artist_name, \
     r.status, r.created_at, r.resolved_at, r.revision, \
     (SELECT count(*) FROM track_request_supporters c WHERE c.request_id = r.id) AS supporters \
     FROM track_request_supporters s JOIN track_requests r ON r.id = s.request_id \
     WHERE s.user_id = $1 ORDER BY s.requested_at DESC, r.id ASC LIMIT $2";

pub async fn member_requests_on(
    client: &impl PgQuery,
    user_id: &str,
) -> Result<Vec<TrackRequestRow>, StoreError> {
    let rows = client
        .query_typed(
            MEMBER_LIST_SQL,
            &[(&user_id, Type::TEXT), (&MEMBER_LIST_MAX, Type::INT8)],
        )
        .await
        .map_err(|_| StoreError)?;
    rows.iter().map(request_row).collect()
}

/// Whether the request's fulfilment job failed or awaits review.
const STUCK_JOB_SQL: &str = "SELECT EXISTS (SELECT FROM fulfilment_job_requests m \
     JOIN fulfilment_jobs j ON j.request_id = m.job_id \
     WHERE m.request_id = $1 AND j.state IN ('failed', 'needs_review')) AS stuck";

const MEMBER_JOB_STATES_SQL: &str = "SELECT m.request_id, j.state \
     FROM fulfilment_job_requests m JOIN fulfilment_jobs j ON j.request_id = m.job_id \
     WHERE m.request_id IN (SELECT request_id FROM track_request_supporters \
       WHERE user_id = $1 ORDER BY requested_at DESC, request_id LIMIT $2)";

/// The fulfilment job state of each of the member's listed requests.
pub async fn member_job_states_on(
    client: &impl PgQuery,
    user_id: &str,
) -> Result<std::collections::HashMap<String, String>, StoreError> {
    let params = [
        (&user_id as _, Type::TEXT),
        (&MEMBER_LIST_MAX as _, Type::INT8),
    ];
    let rows = client
        .query_typed(MEMBER_JOB_STATES_SQL, &params)
        .await
        .map_err(|_| StoreError)?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get(0).map_err(|_| StoreError)?,
                row.try_get(1).map_err(|_| StoreError)?,
            ))
        })
        .collect()
}

/// What a member sees of a request's progress: `queued`, `fetching`,
/// `ready` or `not_found`. It never names the music source or its errors.
pub fn member_stage(status: &str, job_state: Option<&str>) -> &'static str {
    match (status, job_state) {
        ("fulfilled", _) | (_, Some("playable")) => "ready",
        // A member's job waiting on review has no reviewer: it is not coming.
        ("declined", _) | (_, Some("failed" | "needs_review")) => "not_found",
        (_, Some("fetching" | "pulling" | "ingesting")) => "fetching",
        _ => "queued",
    }
}

const ADMIN_LIST_SQL: &str = "SELECT r.id, r.target_kind, r.target_mbid, r.title, r.artist_name, \
     r.status, r.created_at, r.resolved_at, r.revision, count(s.user_id) AS supporters \
     FROM track_requests r LEFT JOIN track_request_supporters s ON s.request_id = r.id \
     GROUP BY r.id \
     ORDER BY CASE WHEN r.status = 'open' THEN 0 ELSE 1 END ASC, \
       count(s.user_id) DESC, r.created_at DESC, r.id ASC LIMIT $1";

pub async fn admin_requests_on(client: &impl PgQuery) -> Result<Vec<TrackRequestRow>, StoreError> {
    let rows = client
        .query_typed(ADMIN_LIST_SQL, &[(&ADMIN_LIST_MAX, Type::INT8)])
        .await
        .map_err(|_| StoreError)?;
    rows.iter().map(request_row).collect()
}

/// Fulfil every open request whose target now has a shared ledger row.
const SWEEP_SQL: &str = "UPDATE track_requests r SET status = 'fulfilled', resolved_at = $1, \
     resolved_by = NULL, revision = r.revision + 1 \
     WHERE r.status = 'open' AND EXISTS (SELECT 1 FROM library l WHERE l.user_id IS NULL AND \
       ((r.target_kind = 'release' AND lower(l.release_mbid) = r.target_mbid) OR \
        (r.target_kind = 'recording' AND EXISTS (SELECT 1 FROM unnest(l.recording_mbids) AS m \
          WHERE lower(m) = r.target_mbid))))";

/// The admin queue read sweeps every open request; a member read sweeps
/// only the open requests that member supports, so no member can drive a
/// queue-wide scan.
/// A member read's sweep of that member's own requests, skipped (`false`)
/// for a missing or deletion-fenced account (ADR 0002 rule 3: a fenced
/// account triggers no writes). The share lock holds off a concurrent
/// deletion marker until the sweep commits.
pub async fn member_sweep_on(
    client: &mut impl PgConnect,
    user_id: &str,
    now: u64,
) -> Result<bool, StoreError> {
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    let user = tx
        .query_typed_opt(
            "SELECT deleting_at IS NOT NULL AS deleting FROM users WHERE id = $1 FOR SHARE",
            &[(&user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    match user {
        Some(row) if !get::<bool>(&row, "deleting")? => {}
        _ => return Ok(false),
    }
    sweep_fulfilled_on(&tx, now, Some(user_id)).await?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(true)
}

pub async fn sweep_fulfilled_on(
    client: &impl PgQuery,
    now: u64,
    supporter: Option<&str>,
) -> Result<u64, StoreError> {
    match supporter {
        None => client
            .execute_typed(SWEEP_SQL, &[(&i64_of(now)?, Type::INT8)])
            .await
            .map_err(|_| StoreError),
        Some(user_id) => client
            .execute_typed(
                &format!(
                    "{SWEEP_SQL} AND r.id IN (SELECT s.request_id FROM track_request_supporters s \
                     WHERE s.user_id = $2)"
                ),
                &[(&i64_of(now)?, Type::INT8), (&user_id, Type::TEXT)],
            )
            .await
            .map_err(|_| StoreError),
    }
}

/// Own or shared ledger rows already carrying the target. Ledger MBIDs
/// compare case-insensitively, as the catalogue membership reads do.
const AVAILABLE_SQL: &str = "SELECT EXISTS (SELECT 1 FROM library l \
     WHERE (l.user_id IS NULL OR l.user_id = $1) AND \
       (($3 = 'release' AND lower(l.release_mbid) = $2) OR ($3 = 'recording' AND \
         EXISTS (SELECT 1 FROM unnest(l.recording_mbids) AS m WHERE lower(m) = $2)))) \
     AS available";

/// Per-target serialization so concurrent first requests converge on one
/// open row (the partial unique index is the backstop).
const TARGET_LOCK_SQL: &str =
    "SELECT pg_advisory_xact_lock(hashtext('track_request:' || $1 || ':' || $2))";

/// Create a request or join the open one, spending one quota unit, in one
/// transaction. Lock order: (members) the billing reconcile's per-user
/// advisory lock, shared, so the live plan read below cannot interleave
/// with a reconcile write; the caller's `users` row (serializes the
/// caller's quota); the per-target advisory lock; the open request row;
/// (members) the plan's feature row. Availability is read after the
/// target locks, so a sweep that fulfilled the open row concurrently is
/// matched by the ledger row that caused it, and before any repeat
/// answer, so playable audio always answers `AlreadyAvailable`.
pub async fn create_on(
    client: &mut impl PgConnect,
    user_id: &str,
    target: &RequestTarget,
    allowance: Allowance,
    _month: (u64, u64),
    now: u64,
    new_id: &str,
) -> Result<CreateOutcome, StoreError> {
    let kind = target.kind.as_str();
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    if matches!(allowance, Allowance::Monthly { .. }) {
        tx.query_typed(
            "SELECT pg_advisory_xact_lock_shared(hashtext($1))",
            &[(&user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    }
    let user = tx
        .query_typed_opt(
            "SELECT deleting_at IS NOT NULL AS deleting, role FROM users WHERE id = $1 \
             FOR NO KEY UPDATE",
            &[(&user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?
        .ok_or(StoreError)?;
    if get::<bool>(&user, "deleting")? {
        return Ok(CreateOutcome::AccountDeleting);
    }
    // Role writes lock this row FOR UPDATE: a demotion that committed
    // after the handler's read revokes the unlimited allowance here.
    let role: String = get(&user, "role")?;
    if !matches!(allowance, Allowance::Monthly { .. }) && !crate::admin::is_admin_role(Some(&role))
    {
        // A service account's key files as itself under its own cap. The
        // runtime role may read only user_id on this table (migration 0073).
        let service = tx
            .query_typed_opt(
                "SELECT user_id FROM service_accounts WHERE user_id = $1",
                &[(&user_id, Type::TEXT)],
            )
            .await
            .map_err(|_| StoreError)?;
        if service.is_none() {
            return Ok(CreateOutcome::NotEligible);
        }
    }
    tx.query_typed(
        TARGET_LOCK_SQL,
        &[(&kind, Type::TEXT), (&target.mbid, Type::TEXT)],
    )
    .await
    .map_err(|_| StoreError)?;
    let open = tx
        .query_typed_opt(
            "SELECT id FROM track_requests WHERE target_kind = $1 AND target_mbid = $2 \
               AND status = 'open' FOR UPDATE",
            &[(&kind, Type::TEXT), (&target.mbid, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    let open = match open {
        None => None,
        Some(row) => {
            let id: String = get(&row, "id")?;
            // Lock the surviving supporter rows: an account erasure that
            // is deleting one either commits first (the row is skipped)
            // or waits for this transaction, so reuse is decided on
            // supporters that still exist.
            let supporters = tx
                .query_typed(
                    "SELECT user_id FROM track_request_supporters WHERE request_id = $1 \
                     FOR KEY SHARE",
                    &[(&id, Type::TEXT)],
                )
                .await
                .map_err(|_| StoreError)?;
            if supporters.is_empty() {
                // Every supporter was erased: retire the row (it holds no
                // member data) so the next asker starts a fresh request
                // instead of inheriting its id and history.
                tx.execute_typed(
                    "DELETE FROM track_requests WHERE id = $1",
                    &[(&id, Type::TEXT)],
                )
                .await
                .map_err(|_| StoreError)?;
                None
            } else {
                let mut supporting = false;
                for row in &supporters {
                    supporting |= get::<String>(row, "user_id")? == user_id;
                }
                Some((id, supporting, supporters.len()))
            }
        }
    };
    let available = tx
        .query_typed_one(
            AVAILABLE_SQL,
            &[
                (&user_id, Type::TEXT),
                (&target.mbid, Type::TEXT),
                (&kind, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    if get::<bool>(&available, "available")? {
        return Ok(CreateOutcome::AlreadyAvailable);
    }
    if allowance == Allowance::OwnerOnly
        && open
            .as_ref()
            .is_some_and(|(_, mine, count)| !mine || *count != 1)
    {
        return Ok(CreateOutcome::SharedRequest);
    }
    if let Some((id, true, _)) = &open {
        return Ok(CreateOutcome::AlreadySupporting(id.clone()));
    }
    if let Some((id, false, _)) = &open {
        let stuck = tx
            .query_typed_one(STUCK_JOB_SQL, &[(id, Type::TEXT)])
            .await
            .map_err(|_| StoreError)?;
        if get::<bool>(&stuck, "stuck")? {
            return Ok(CreateOutcome::NotFindable);
        }
    }
    if let Allowance::Monthly { .. } = allowance {
        // Resolve the live plan again under the billing lock: a downgrade
        // or lapse that committed after the handler read governs here.
        let rows = tx
            .query_typed(
                crate::billing::subscription_live_select_statement(),
                &[(&user_id, Type::TEXT)],
            )
            .await
            .map_err(|_| StoreError)?;
        if rows.len() > 1 {
            return Err(StoreError);
        }
        let live = rows
            .first()
            .map(|row| {
                Ok::<_, StoreError>(crate::playback::SubscriptionRow {
                    plan_id: get(row, "plan_id")?,
                    status: get(row, "status")?,
                    cancel_at_period_end: get(row, "cancel_at_period_end")?,
                    paid_through_at_unix: get(row, "paid_through_at_unix")?,
                    grace_until_unix: get(row, "grace_until_unix")?,
                    current_period_end_unix: get(row, "current_period_end_unix")?,
                })
            })
            .transpose()?;
        let effective = crate::billing::resolve_effective_plan(
            live.as_ref().map(|row| row.as_view()),
            i64::try_from(now).unwrap_or(i64::MAX),
        );
        if !effective.entitled || effective.plan == PlanId::Free {
            return Ok(CreateOutcome::NotEligible);
        }
        let plan_id = effective.plan.as_str();
        // Admin plan edits take this row FOR UPDATE: the spend sees the
        // committed switch and quota, never the handler's earlier read.
        let feature = tx
            .query_typed_opt(
                "SELECT enabled, monthly_quota FROM plan_features \
                 WHERE plan_id = $1 AND feature = 'track_requests' FOR SHARE",
                &[(&plan_id, Type::TEXT)],
            )
            .await
            .map_err(|_| StoreError)?;
        let limit = match feature {
            Some(row) if get::<bool>(&row, "enabled")? => limit_of(get(&row, "monthly_quota")?),
            _ => return Ok(CreateOutcome::NotEligible),
        };
        // The billing window is read under the billing lock, so a reconcile
        // cannot move it mid-spend; the caller's `_month` is not used.
        let window = quota_window_on(&tx, user_id, now).await?;
        let used = usage_on(&tx, user_id, window).await?;
        if used >= limit {
            return Ok(CreateOutcome::QuotaExhausted { used, limit });
        }
    }
    if let Allowance::Service { limit } = allowance {
        let window = quota_window_on(&tx, user_id, now).await?;
        let used = usage_on(&tx, user_id, window).await?;
        if used >= limit {
            return Ok(CreateOutcome::QuotaExhausted { used, limit });
        }
    }
    let at = i64_of(now)?;
    let (id, outcome) = match open {
        Some((id, _, _)) => (id.clone(), CreateOutcome::Joined(id)),
        None => {
            tx.execute_typed(
                "INSERT INTO track_requests (id, target_kind, target_mbid, title, artist_name, \
                   status, created_at) VALUES ($1, $2, $3, $4, $5, 'open', $6)",
                &[
                    (&new_id, Type::TEXT),
                    (&kind, Type::TEXT),
                    (&target.mbid, Type::TEXT),
                    (&target.title, Type::TEXT),
                    (&target.artist_name, Type::TEXT),
                    (&at, Type::INT8),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
            (
                new_id.to_string(),
                CreateOutcome::Created(new_id.to_string()),
            )
        }
    };
    tx.execute_typed(
        "INSERT INTO track_request_supporters (request_id, user_id, requested_at) VALUES ($1, $2, $3)",
        &[(&id, Type::TEXT), (&user_id, Type::TEXT), (&at, Type::INT8)],
    )
    .await
    .map_err(|_| StoreError)?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(outcome)
}

/// Whether the shared library already holds a published track for the recording.
pub async fn published_recording_on(client: &impl PgQuery, mbid: &str) -> Result<bool, StoreError> {
    let row = client
        .query_typed_one(
            "SELECT EXISTS (SELECT 1 FROM public.tracks t \
               JOIN public.catalogue_s3_sources s ON s.track_id = t.id AND s.accepted_seq > 0 \
               WHERE t.mbid = $1::text::uuid) AS published",
            &[(&mbid, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    get(&row, "published")
}

/// Declines `request_id` while it is open with exactly one supporter, which
/// refunds that supporter's unit.
pub async fn decline_sole_on(
    client: &impl PgQuery,
    request_id: &str,
    now: u64,
) -> Result<(), StoreError> {
    client
        .execute_typed(
            "UPDATE track_requests SET status = 'declined', resolved_at = $2, resolved_by = NULL, \
               revision = revision + 1 WHERE id = $1 AND status = 'open' \
               AND (SELECT count(*) FROM track_request_supporters WHERE request_id = $1) = 1",
            &[(&request_id, Type::TEXT), (&i64_of(now)?, Type::INT8)],
        )
        .await
        .map(drop)
        .map_err(|_| StoreError)
}

const TARGET_STATES_SQL: &str = "WITH wanted AS (\
       SELECT * FROM unnest($2::text[], $3::text[]) AS w (mbid, kind)), \
     lib AS MATERIALIZED (\
       SELECT lower(l.release_mbid) AS release_mbid, \
         ARRAY(SELECT lower(m) FROM unnest(l.recording_mbids) AS m) AS recording_mbids \
       FROM library l WHERE (l.user_id IS NULL OR l.user_id = $1) \
         AND (lower(l.release_mbid) = ANY ($2::text[]) OR EXISTS (SELECT 1 FROM \
           unnest(l.recording_mbids) AS m WHERE lower(m) = ANY ($2::text[])))) \
     SELECT w.mbid, w.kind, \
       EXISTS (SELECT 1 FROM lib WHERE (w.kind = 'release' AND lib.release_mbid = w.mbid) \
         OR (w.kind = 'recording' AND w.mbid = ANY (lib.recording_mbids))) AS available, \
       r.id AS request_id, r.status AS request_status, \
       COALESCE(r.status = 'open', FALSE) AS supporting, \
       EXISTS (SELECT 1 FROM track_requests o JOIN track_request_supporters os \
         ON os.request_id = o.id WHERE o.target_kind = w.kind AND o.target_mbid = w.mbid \
           AND o.status = 'open') AS open_request \
     FROM wanted w LEFT JOIN LATERAL (\
       SELECT t.id, t.status FROM track_requests t \
       JOIN track_request_supporters s ON s.request_id = t.id AND s.user_id = $1 \
       WHERE t.target_kind = w.kind AND t.target_mbid = w.mbid \
       ORDER BY CASE WHEN t.status = 'open' THEN 0 ELSE 1 END ASC, t.created_at DESC, t.id ASC \
       LIMIT 1) r ON TRUE";

/// Availability, the caller's own newest request (open first) and
/// whether a joinable open request exists, for each target.
pub async fn target_states_on(
    client: &impl PgQuery,
    user_id: &str,
    targets: &[(TargetKind, String)],
) -> Result<Vec<TargetState>, StoreError> {
    let mbids: Vec<&str> = targets.iter().map(|(_, mbid)| mbid.as_str()).collect();
    let kinds: Vec<&str> = targets.iter().map(|(kind, _)| kind.as_str()).collect();
    let rows = client
        .query_typed(
            TARGET_STATES_SQL,
            &[
                (&user_id, Type::TEXT),
                (&mbids, Type::TEXT_ARRAY),
                (&kinds, Type::TEXT_ARRAY),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    rows.iter()
        .map(|row| {
            Ok(TargetState {
                mbid: get(row, "mbid")?,
                kind: get(row, "kind")?,
                available: get(row, "available")?,
                request_id: get(row, "request_id")?,
                request_status: get(row, "request_status")?,
                supporting: get(row, "supporting")?,
                open_request: get(row, "open_request")?,
            })
        })
        .collect()
}

/// Admin gate shared by both admin writes: the `admin_writes`
/// serialization lock, then the actor row, as `admin_set_app_setting_on`.
async fn actor_is_admin(tx: &impl PgQuery, actor_user_id: &str) -> Result<bool, StoreError> {
    tx.query_typed(
        "SELECT pg_advisory_xact_lock(hashtext('admin_writes'))",
        &[],
    )
    .await
    .map_err(|_| StoreError)?;
    let actor = tx
        .query_typed_opt(
            "SELECT role, deleting_at IS NOT NULL AS deleting FROM users WHERE id = $1 FOR UPDATE",
            &[(&actor_user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    let Some(actor) = actor else {
        return Ok(false);
    };
    // ADR 0002 rule 3: a deletion-fenced admin writes nothing.
    let role: String = get(&actor, "role")?;
    Ok(crate::admin::is_admin_role(Some(&role)) && !get::<bool>(&actor, "deleting")?)
}

async fn audit(
    tx: &impl PgQuery,
    actor_user_id: &str,
    action: &str,
    source_ip: &str,
    now: u64,
    details: serde_json::Value,
) -> Result<(), StoreError> {
    let details = details.to_string();
    tx.execute_typed(
        "INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id, details) \
         VALUES ($1, $2, TRUE, $3, $4, NULL, $5::text::jsonb)",
        &[
            (&actor_user_id, Type::TEXT),
            (&action, Type::TEXT),
            (
                &crate::vault::sanitize_source_ip(Some(source_ip)),
                Type::TEXT,
            ),
            (&i64_of(now)?, Type::INT8),
            (&details, Type::TEXT),
        ],
    )
    .await
    .map_err(|_| StoreError)?;
    Ok(())
}

/// The admin queue read: its global fulfilment sweep and the queue itself
/// in one transaction behind the same actor gate as the admin writes, so
/// a demoted or deletion-fenced admin sweeps and reads nothing (`None`).
pub async fn admin_queue_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    now: u64,
) -> Result<Option<Vec<TrackRequestRow>>, StoreError> {
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    if !actor_is_admin(&tx, actor_user_id).await? {
        return Ok(None);
    }
    sweep_fulfilled_on(&tx, now, None).await?;
    let queue = admin_requests_on(&tx).await?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(Some(queue))
}

/// Every plan's feature row for the admin page, read under the same actor
/// gate as the admin writes (`None`: the actor no longer qualifies).
pub async fn admin_plan_features_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
) -> Result<Option<Vec<PlanFeatureRow>>, StoreError> {
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    if !actor_is_admin(&tx, actor_user_id).await? {
        return Ok(None);
    }
    let rows = plan_features_on(&tx).await?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(Some(rows))
}

/// Set one request's status with its audit row, only from the caller's
/// `expected` prior status and revision. Reopening takes the per-target lock first so
/// it cannot race a member's create into a second open row.
#[allow(clippy::too_many_arguments)]
pub async fn admin_set_status_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    request_id: &str,
    expected: RequestStatus,
    expected_revision: u64,
    status: RequestStatus,
    source_ip: &str,
    now: u64,
) -> Result<StatusOutcome, StoreError> {
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    if !actor_is_admin(&tx, actor_user_id).await? {
        return Ok(StatusOutcome::ActorNotAdmin);
    }
    // Target columns never change, so an unlocked read names the lock.
    let Some(target) = tx
        .query_typed_opt(
            "SELECT target_kind, target_mbid FROM track_requests WHERE id = $1",
            &[(&request_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?
    else {
        return Ok(StatusOutcome::NotFound);
    };
    let kind: String = get(&target, "target_kind")?;
    let mbid: String = get(&target, "target_mbid")?;
    tx.query_typed(TARGET_LOCK_SQL, &[(&kind, Type::TEXT), (&mbid, Type::TEXT)])
        .await
        .map_err(|_| StoreError)?;
    // A member's create may have retired this row (every supporter
    // erased) while this transaction waited on the target lock.
    let Some(locked) = tx
        .query_typed_opt(
            "SELECT status, revision FROM track_requests WHERE id = $1 FOR UPDATE",
            &[(&request_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?
    else {
        return Ok(StatusOutcome::NotFound);
    };
    let previous = RequestStatus::parse(&get::<String>(&locked, "status")?).ok_or(StoreError)?;
    let revision = u64_of(get(&locked, "revision")?)?;
    if previous != expected || revision != expected_revision {
        return Ok(StatusOutcome::Stale { current: previous });
    }
    if previous == status {
        return Ok(StatusOutcome::Applied { previous });
    }
    let at = i64_of(now)?;
    let updated = match status {
        RequestStatus::Open => {
            tx.execute_typed(
                "UPDATE track_requests SET status = 'open', resolved_at = NULL, resolved_by = NULL, \
                 revision = revision + 1 WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM track_requests o \
                   WHERE o.target_kind = $2 AND o.target_mbid = $3 AND o.status = 'open')",
                &[
                    (&request_id, Type::TEXT),
                    (&kind, Type::TEXT),
                    (&mbid, Type::TEXT),
                ],
            )
            .await
        }
        RequestStatus::Fulfilled | RequestStatus::Declined => {
            tx.execute_typed(
                "UPDATE track_requests SET status = $2, resolved_at = $3, resolved_by = $4, \
                 revision = revision + 1 WHERE id = $1",
                &[
                    (&request_id, Type::TEXT),
                    (&status.as_str(), Type::TEXT),
                    (&at, Type::INT8),
                    (&actor_user_id, Type::TEXT),
                ],
            )
            .await
        }
    };
    match updated {
        Ok(1) => {}
        Ok(0) => return Ok(StatusOutcome::OpenConflict),
        Err(error) if error.code() == Some(&SqlState::UNIQUE_VIOLATION) => {
            return Ok(StatusOutcome::OpenConflict);
        }
        _ => return Err(StoreError),
    }
    audit(
        &tx,
        actor_user_id,
        STATUS_CHANGED_AUDIT_ACTION,
        source_ip,
        now,
        serde_json::json!({
            "request_id": request_id,
            "old": previous.as_str(),
            "new": status.as_str(),
        }),
    )
    .await?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(StatusOutcome::Applied { previous })
}

/// Upsert one plan's `track_requests` feature row with its audit row,
/// only from the caller's `expected_revision` (0 for an absent row).
#[allow(clippy::too_many_arguments)]
pub async fn admin_set_plan_feature_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    plan_id: &str,
    expected_revision: u64,
    enabled: bool,
    monthly_quota: Option<i32>,
    source_ip: &str,
    now: u64,
) -> Result<PlanFeatureOutcome, StoreError> {
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    if !actor_is_admin(&tx, actor_user_id).await? {
        return Ok(PlanFeatureOutcome::ActorNotAdmin);
    }
    let plan = tx
        .query_typed_opt(
            "SELECT id FROM plans WHERE id = $1 FOR SHARE",
            &[(&plan_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if plan.is_none() {
        return Ok(PlanFeatureOutcome::PlanMissing);
    }
    tx.query_typed(
        "SELECT pg_advisory_xact_lock(hashtext('plan_features:' || $1 || ':track_requests'))",
        &[(&plan_id, Type::TEXT)],
    )
    .await
    .map_err(|_| StoreError)?;
    let previous = tx
        .query_typed_opt(
            "SELECT enabled, monthly_quota, revision FROM plan_features \
             WHERE plan_id = $1 AND feature = 'track_requests' FOR UPDATE",
            &[(&plan_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    let revision = match &previous {
        Some(row) => u64_of(get(row, "revision")?)?,
        None => 0,
    };
    if revision != expected_revision {
        return Ok(PlanFeatureOutcome::Stale);
    }
    let previous = match previous {
        Some(row) => Some((
            get::<bool>(&row, "enabled")?,
            get::<Option<i32>>(&row, "monthly_quota")?,
        )),
        None => None,
    };
    let quota = monthly_quota;
    tx.execute_typed(
        "INSERT INTO plan_features (plan_id, feature, enabled, monthly_quota, updated_at, \
           updated_by, revision) \
         VALUES ($1, 'track_requests', $2, $3, $4, $5, 1) \
         ON CONFLICT (plan_id, feature) DO UPDATE SET enabled = EXCLUDED.enabled, \
           monthly_quota = EXCLUDED.monthly_quota, updated_at = EXCLUDED.updated_at, \
           updated_by = EXCLUDED.updated_by, revision = plan_features.revision + 1",
        &[
            (&plan_id, Type::TEXT),
            (&enabled, Type::BOOL),
            (&quota, Type::INT4),
            (&i64_of(now)?, Type::INT8),
            (&actor_user_id, Type::TEXT),
        ],
    )
    .await
    .map_err(|_| StoreError)?;
    audit(
        &tx,
        actor_user_id,
        PLAN_FEATURE_CHANGED_AUDIT_ACTION,
        source_ip,
        now,
        serde_json::json!({
            "plan_id": plan_id,
            "feature": FEATURE_TRACK_REQUESTS,
            "old": previous.map(|(enabled, quota)| serde_json::json!({
                "enabled": enabled, "monthly_quota": quota,
            })),
            "new": {"enabled": enabled, "monthly_quota": monthly_quota},
        }),
    )
    .await?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(PlanFeatureOutcome::Applied { previous })
}

// --- MusicBrainz mirror -----------------------------------------------------------------
//
// CC0 core tables only (`mb_release`, `mb_recording`, `mb_track`,
// `mb_artist`). Inputs reach `uuid` casts only after `is_catalogue_mbid`.

const SEARCH_SQL: &str = "WITH hits AS (\
       (SELECT r.mbid FROM mb_release r WHERE r.title ILIKE $1 LIMIT $3) \
       UNION \
       (SELECT r.mbid FROM mb_artist a JOIN mb_release r ON r.artist_mbid = a.mbid \
        WHERE a.name ILIKE $1 LIMIT $3)) \
     SELECT r.mbid::text AS mbid, r.title, a.name AS artist_name, r.year \
     FROM hits h JOIN mb_release r ON r.mbid = h.mbid \
     LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid \
     ORDER BY length(r.title) ASC, r.title ASC, r.mbid ASC LIMIT $2";
pub(crate) const COMPACT_SEARCH_SQL: &str = "
    WITH hits AS (
        (SELECT mbid FROM mb_pruned.mb_release_like($1) AS hit(mbid) LIMIT $3)
        UNION
        (SELECT r.mbid FROM mb_pruned.mb_artist_like($1) a
         CROSS JOIN LATERAL mb_pruned.mb_linked_releases(a.mbid, 'artist') AS r(mbid)
         LIMIT $3)
    )
    SELECT r.mbid::text, r.title, a.name AS artist_name, r.year
    FROM mb_pruned.mb_release_lookup(ARRAY(SELECT mbid FROM hits)) r
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true
    ORDER BY length(r.title), r.title, r.mbid LIMIT $2";

fn release_hit(row: &Row) -> Result<ReleaseHit, StoreError> {
    Ok(ReleaseHit {
        mbid: get(row, "mbid")?,
        title: get(row, "title")?,
        artist_name: get(row, "artist_name")?,
        year: get(row, "year")?,
    })
}

pub async fn search_releases_on(
    mirror: &mut impl PgConnect,
    query: &str,
) -> Result<Vec<ReleaseHit>, StoreError> {
    let pattern = like_pattern(query);
    let tx = mirror.read_only_snapshot().await.map_err(|_| StoreError)?;
    tx.set_local_statement_timeout(SEARCH_TIMEOUT_MS)
        .await
        .map_err(|_| StoreError)?;
    let rows = tx
        .query_typed(
            tx.mirror_statement(SEARCH_SQL, COMPACT_SEARCH_SQL),
            &[
                (&pattern, Type::TEXT),
                (&SEARCH_MAX, Type::INT8),
                (&SEARCH_BRANCH_MAX, Type::INT8),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    let hits = rows.iter().map(release_hit).collect();
    tx.rollback().await.map_err(|_| StoreError)?;
    hits
}

const RELEASE_SQL: &str = "SELECT r.mbid::text AS mbid, r.title, a.name AS artist_name, r.year \
     FROM mb_release r LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid \
     WHERE r.mbid = $1::text::uuid";

const RELEASE_TRACKS_SQL: &str = "SELECT t.recording_mbid::text AS recording_mbid, rec.title, \
     rec.duration_ms, t.medium_no, t.track_no \
     FROM mb_track t JOIN mb_recording rec ON rec.mbid = t.recording_mbid \
     WHERE t.release_mbid = $1::text::uuid \
     ORDER BY t.medium_no ASC, t.track_no ASC, rec.mbid ASC LIMIT $2";
pub(crate) const COMPACT_RELEASE_TRACKS_SQL: &str = "
    WITH tracks AS MATERIALIZED (
        SELECT recording_mbid, medium_no, track_no
        FROM mb_pruned.mb_tracks_for_release($1::text::uuid)
        ORDER BY medium_no, track_no, recording_mbid LIMIT $2
    )
    SELECT t.recording_mbid::text, rec.title, rec.duration_ms, t.medium_no, t.track_no
    FROM tracks t
    JOIN mb_pruned.mb_recording_lookup(ARRAY(SELECT DISTINCT recording_mbid FROM tracks)) rec
      ON rec.mbid = t.recording_mbid
    ORDER BY t.medium_no, t.track_no, t.recording_mbid";

/// One release and its tracklist, or `None` when the mirror lacks it.
pub async fn release_on(
    mirror: &impl PgQuery,
    mbid: &str,
) -> Result<Option<(ReleaseHit, Vec<ReleaseTrackHit>)>, StoreError> {
    if !crate::catalogue::is_catalogue_mbid(mbid) {
        return Ok(None);
    }
    let Some(release) = mirror
        .query_typed_opt(
            mirror.mirror_statement(RELEASE_SQL, crate::catalogue_compact::RELEASE),
            &[(&mbid, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?
    else {
        return Ok(None);
    };
    let tracks = mirror
        .query_typed(
            mirror.mirror_statement(RELEASE_TRACKS_SQL, COMPACT_RELEASE_TRACKS_SQL),
            &[(&mbid, Type::TEXT), (&RELEASE_TRACKS_MAX, Type::INT8)],
        )
        .await
        .map_err(|_| StoreError)?;
    let tracks = tracks
        .iter()
        .map(|row| {
            Ok(ReleaseTrackHit {
                recording_mbid: get(row, "recording_mbid")?,
                title: get(row, "title")?,
                duration_ms: get(row, "duration_ms")?,
                medium_no: get(row, "medium_no")?,
                track_no: get(row, "track_no")?,
            })
        })
        .collect::<Result<_, StoreError>>()?;
    Ok(Some((release_hit(&release)?, tracks)))
}

fn recording_target_sql() -> &'static str {
    static SQL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    crate::catalogue::with_artist_join(
        &SQL,
        "SELECT rec.title, a.name AS artist_name FROM mb_recording rec \
         LEFT JOIN mb_release r ON r.mbid = rec.release_mbid",
        "WHERE rec.mbid = $1::text::uuid",
    )
}
pub(crate) const COMPACT_RECORDING_TARGET_SQL: &str = "
    SELECT rec.title, a.name AS artist_name
    FROM mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid]) rec
    LEFT JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[rec.release_mbid]) r ON true
    LEFT JOIN LATERAL mb_pruned.mb_artist_lookup(ARRAY[r.artist_mbid]) a ON true";

/// Resolve a target's display text from the mirror; `None` when unknown.
pub async fn resolve_target_on(
    mirror: &impl PgQuery,
    kind: TargetKind,
    mbid: &str,
) -> Result<Option<RequestTarget>, StoreError> {
    if !crate::catalogue::is_catalogue_mbid(mbid) {
        return Ok(None);
    }
    let sql = match kind {
        TargetKind::Recording => {
            mirror.mirror_statement(recording_target_sql(), COMPACT_RECORDING_TARGET_SQL)
        }
        TargetKind::Release => {
            mirror.mirror_statement(RELEASE_SQL, crate::catalogue_compact::RELEASE)
        }
    };
    let Some(row) = mirror
        .query_typed_opt(sql, &[(&mbid, Type::TEXT)])
        .await
        .map_err(|_| StoreError)?
    else {
        return Ok(None);
    };
    let title: String = get(&row, "title")?;
    let artist_name: Option<String> = get(&row, "artist_name")?;
    if title.is_empty() {
        return Ok(None);
    }
    Ok(Some(RequestTarget {
        kind,
        mbid: mbid.to_string(),
        title: bounded_text(title),
        artist_name: artist_name.map(bounded_text),
    }))
}

#[cfg(all(test, feature = "postgres-tests", not(target_arch = "wasm32")))]
#[path = "track_requests_postgres_tests.rs"]
mod postgres_tests;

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
        // Only -1 is unlimited.
        let mut unlimited = rows;
        unlimited[0].monthly_quota = Some(UNLIMITED_QUOTA);
        assert_eq!(
            allowance(false, &plan(PlanId::Plus, true), &unlimited),
            Some(Allowance::Monthly {
                plan_id: "plus",
                limit: UNLIMITED
            })
        );
        assert_eq!(
            [Some(-2), None, Some(0), Some(7)].map(limit_of),
            [0, 0, 0, 7]
        );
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
    fn quota_window_follows_the_billing_period_through_renewal_gaps() {
        let (now, day) = (1_796_212_800, 86_400);
        let month = month_window(now);
        let paid = (now - 5 * day, now + 25 * day);
        assert_eq!(quota_window(now, Some(paid), None, None), paid);
        // A proration billed on the renewal starts after the previous end.
        let merged = Some((now - 40 * day, now + 25 * day));
        let prev = Some(now - 5 * day);
        assert_eq!(quota_window(now, merged, prev, None), paid);
        // Renewal gap or grace: the ended period's end to the next end.
        let next = Some(now + 26 * day);
        assert_eq!(
            quota_window(now, None, prev, next),
            (now - 5 * day, now + 26 * day)
        );
        // No next period yet: the gap's end. A lapse or no paid period: the month.
        let gap_end = now - 5 * day + RENEWAL_GAP_SECS;
        assert_eq!(
            quota_window(now, None, prev, None),
            (now - 5 * day, gap_end)
        );
        assert_eq!(quota_window(now, None, Some(now - 8 * day), next), month);
        assert_eq!(quota_window(now, None, None, next), month);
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
}
