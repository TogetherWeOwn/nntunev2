use std::collections::HashMap;

use serde::Serialize;
use tokio_postgres::{error::SqlState, types::Type, Row};

use crate::billing::EffectivePlan;
use crate::catalogue::{
    display_title, display_title_join, recording_artist_join, track_title, Playable,
    ReleasePosition,
};
use crate::handlers::StoreError;
use crate::member_playlists::Place;
use crate::postgres::{MirrorQuery, PgConnect, PgQuery};
use crate::private_catalogue_playable::playable_tracks;
use crate::private_listening::PrivateListening;
use crate::private_playback::browser::BrowserScope;
use crate::request_fulfilment::{published, IMPORTS_PAUSED, RECHECKED};

pub const FEATURE_TRACK_REQUESTS: &str = "track_requests";
pub const MAX_MONTHLY_QUOTA: i32 = 10_000;
pub const UNLIMITED_QUOTA: i32 = -1;
pub const UNLIMITED: u32 = u32::MAX;

pub fn limit_of(quota: Option<i32>) -> u32 {
    match quota {
        Some(UNLIMITED_QUOTA) => UNLIMITED,
        Some(quota) => u32::try_from(quota).unwrap_or(0),
        None => 0,
    }
}
pub const SERVICE_DEFAULT_REQUESTS: u32 = 5_000;

pub fn service_limit(raw: Option<&str>) -> u32 {
    match raw.map(str::trim).map(str::parse::<i32>) {
        Some(Ok(quota)) if (UNLIMITED_QUOTA..=1_000_000).contains(&quota) => limit_of(Some(quota)),
        _ => SERVICE_DEFAULT_REQUESTS,
    }
}
pub const MEMBER_LIST_MAX: i64 = 100;
pub const ADMIN_LIST_MAX: i64 = 200;
pub const SEARCH_MAX: i64 = 20;
const SEARCH_BRANCH_MAX: i64 = 200;
pub const RELEASE_TRACKS_MAX: i64 = 500;
pub const QUERY_MIN_CHARS: usize = 3;
const SEARCH_TIMEOUT_MS: u64 = 2_000;
pub const QUERY_MAX_CHARS: usize = 100;
const TEXT_MAX_CHARS: usize = 1024;

pub const STATUS_CHANGED_AUDIT_ACTION: &str = "track_request.status_changed";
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanFeatureRow {
    pub plan_id: String,
    pub enabled: bool,
    pub monthly_quota: Option<i32>,
    pub updated_at: u64,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Allowance {
    Unlimited,
    OwnerOnly,
    Monthly { plan_id: String, limit: u32 },
    Service { limit: u32 },
}

pub fn allowance(
    is_admin: bool,
    effective: &EffectivePlan,
    features: &[PlanFeatureRow],
) -> Option<Allowance> {
    if is_admin {
        return Some(Allowance::Unlimited);
    }
    if !effective.entitled || effective.plan == crate::billing::FREE_PLAN_ID {
        return None;
    }
    let row = features.iter().find(|row| row.plan_id == effective.plan)?;
    row.enabled.then(|| Allowance::Monthly {
        plan_id: effective.plan.clone(),
        limit: limit_of(row.monthly_quota),
    })
}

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

pub const RENEWAL_GAP_SECS: u64 = 8 * 86_400;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestTarget {
    pub kind: TargetKind,
    pub mbid: String,
    /// The release a member picked this recording on; only a recording target carries one.
    pub release_mbid: Option<String>,
    pub place: Option<Place>,
    /// Resolve a release-only selection when the mirror lists the song once.
    pub(crate) unique_place: Option<Place>,
    pub title: String,
    pub artist_name: Option<String>,
}

/// What the listener must already play for a request to be refused, resolved from the mirror
/// before the request's transaction opens.
pub struct Playing<'a> {
    pub policy: &'a PrivateListening,
    pub(crate) needed: Needed<'a>,
}

pub(crate) enum Needed<'a> {
    Recording(&'a str),
    OnRelease(&'a str, &'a str),
    Positions(Vec<ReleasePosition<'a>>),
}

impl Playing<'_> {
    pub(crate) fn recordings(&self) -> Vec<&str> {
        // Deduplicate only the database lookup, never the positions being checked.
        let positions = match &self.needed {
            Needed::Recording(recording) | Needed::OnRelease(recording, _) => {
                return vec![recording]
            }
            Needed::Positions(positions) => positions,
        };
        let mut asked: Vec<_> = positions.iter().map(|p| p.recording).collect();
        asked.sort_unstable();
        asked.dedup();
        asked
    }

    pub(crate) fn plays(&self, playable: &Playable) -> bool {
        match &self.needed {
            Needed::Recording(recording) => playable.contains(recording),
            Needed::OnRelease(recording, release) => playable
                .copies(recording)
                .iter()
                .any(|copy| copy.release.as_deref() == Some(*release)),
            Needed::Positions(positions) => ReleasePosition::complete(positions, playable),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateOutcome {
    Created(String),
    Joined(String),
    AlreadySupporting(String),
    AlreadyAvailable,
    QuotaExhausted { used: u32, limit: u32 },
    SharedRequest,
    NotFindable,
    NotEligible,
    AccountDeleting,
}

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
    pub revision: u64,
}

/// A request as the owner's queue lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdminRequestRow {
    #[serde(flatten)]
    pub request: TrackRequestRow,
    /// Reopened by hand, so no publication closes it.
    pub reopened: bool,
    /// [`WantedChoice::start_unconfirmed`] for a release request someone still waits for.
    pub start_unconfirmed: bool,
    /// What an open song request still waits for. A release request names its own edition.
    pub wanted: Vec<WantedChoice>,
}

/// One edition and position still waited for. It never says who chose it, or how many did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WantedChoice {
    /// None when no edition was chosen, so any with the song will do.
    pub release_mbid: Option<String>,
    /// None when no position was stored with the choice.
    pub place: Option<Place>,
    /// Its music is already published, so nothing is left to upload for it.
    pub published: bool,
    /// The source never confirmed its one download, which is never asked for again. Only an
    /// owner's upload can bring it.
    pub start_unconfirmed: bool,
    /// None when no edition was chosen, or the mirror can't name it.
    pub edition: Option<EditionName>,
}

/// What tells an edition from the album's others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EditionName {
    pub title: String,
    pub disambiguation: Option<String>,
    pub year: Option<i16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusOutcome {
    Applied { previous: RequestStatus },
    NotFound,
    OpenConflict,
    Stale { current: RequestStatus },
    ActorNotAdmin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanFeatureOutcome {
    Applied {
        previous: Option<(bool, Option<i32>)>,
    },
    PlanMissing,
    Stale,
    ActorNotAdmin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TargetState {
    pub mbid: String,
    pub kind: String,
    pub available: bool,
    pub request_id: Option<String>,
    pub request_status: Option<String>,
    pub supporting: bool,
    #[serde(skip)]
    pub(crate) requested_release: Option<String>,
    #[serde(skip)]
    pub(crate) requested_place: Option<Place>,
    pub open_request: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseHit {
    pub mbid: String,
    pub title: String,
    pub disambiguation: Option<String>,
    pub artist_name: Option<String>,
    pub year: Option<i16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseTrackHit {
    /// A bounded picker may show a prefix, which cannot establish album availability.
    #[serde(skip)]
    pub(crate) complete_listing: bool,
    pub recording_mbid: String,
    pub title: String,
    pub duration_ms: Option<i32>,
    pub medium_no: i16,
    pub track_no: i16,
}

impl ReleaseTrackHit {
    pub(crate) fn positions<'a>(release: &'a str, tracks: &'a [Self]) -> Vec<ReleasePosition<'a>> {
        if tracks.iter().any(|t| !t.complete_listing) {
            return Vec::new();
        }
        tracks.iter().map(|t| t.position(release)).collect()
    }

    pub(crate) fn position<'a>(&'a self, release: &'a str) -> ReleasePosition<'a> {
        ReleasePosition {
            release,
            recording: &self.recording_mbid,
            medium_no: self.medium_no,
            track_no: self.track_no,
        }
    }
}

pub(crate) fn u64_of(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| StoreError)
}

pub(crate) fn i64_of(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| StoreError)
}

pub(crate) fn get<'a, T: tokio_postgres::types::FromSql<'a>>(
    row: &'a Row,
    name: &str,
) -> Result<T, StoreError> {
    row.try_get(name).map_err(|_| StoreError)
}

const PLAN_FEATURES_SQL: &str = "SELECT p.id AS plan_id, COALESCE(f.enabled, FALSE) AS enabled, \
     f.monthly_quota, COALESCE(f.updated_at, 0) AS updated_at, \
     COALESCE(f.revision, 0) AS revision \
     FROM plans p LEFT JOIN plan_features f ON f.plan_id = p.id AND f.feature = 'track_requests' \
     ORDER BY p.price_cents ASC, p.id COLLATE \"C\" ASC";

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

/// What counts against a member's quota: each request they made or joined in
/// the window, unless it was declined, which gives the unit back.
const USAGE_SQL: &str = "SELECT count(*) AS used FROM track_request_supporters s \
     JOIN track_requests r ON r.id = s.request_id \
     WHERE s.user_id = $1 AND s.requested_at >= $2 AND s.requested_at < $3 \
       AND r.status <> 'declined'";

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
     CASE WHEN n.user_id IS NOT NULL THEN 'fulfilled' ELSE r.status END AS status,
     r.created_at, coalesce(n.created_at, r.resolved_at) AS resolved_at, r.revision,
     (SELECT count(*) FROM track_request_supporters c WHERE c.request_id = r.id) AS supporters
     FROM track_request_supporters s JOIN track_requests r ON r.id = s.request_id
     LEFT JOIN track_request_notices n ON n.request_id = r.id AND n.user_id = s.user_id
       AND r.resolved_by IS NULL
     WHERE s.user_id = $1 ORDER BY s.requested_at DESC, r.id COLLATE \"C\" ASC LIMIT $2";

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

// A job the cron asks the source about again (`$2`, the reasons in
// `RECHECKED`) is not stuck: another member can still join it and is notified
// when the album arrives.
const STUCK_JOB_SQL: &str = "SELECT EXISTS (SELECT FROM fulfilment_job_requests m \
     JOIN fulfilment_jobs j ON j.request_id = m.job_id \
     WHERE m.request_id = $1 AND j.state IN ('failed', 'needs_review') \
       AND (j.job->'state'->>'reason' = ANY($2::text[])) IS NOT TRUE) AS stuck";

// A scheduled retry (`$3`) or paused pull (`$4`) stays queued.
// A manually reopened delivery follows its own status until an owner resolves it.
const MEMBER_JOB_STATES_SQL: &str = "SELECT r.id,
       CASE WHEN j.job->'state'->>'reason' = ANY($3::text[]) OR j.job->>'last_error' = $4
              OR (s.release_mbid IS NOT NULL AND j.state = 'playable')
            THEN 'waiting' ELSE j.state END
     FROM (SELECT * FROM track_request_supporters WHERE user_id = $1
           ORDER BY requested_at DESC, request_id COLLATE \"C\" ASC LIMIT $2) s
     JOIN track_requests r ON r.id = s.request_id
     JOIN fulfilment_job_requests m ON m.request_id = coalesce(r.id || '.' || s.release_mbid, r.id)
     JOIN fulfilment_jobs j ON j.request_id = m.job_id
     WHERE NOT (r.status = 'open' AND r.resolved_by IS NOT NULL)";

pub async fn member_job_states_on(
    client: &impl PgQuery,
    user_id: &str,
) -> Result<std::collections::HashMap<String, String>, StoreError> {
    let rechecked: &[&str] = &RECHECKED;
    let params = [
        (&user_id as _, Type::TEXT),
        (&MEMBER_LIST_MAX as _, Type::INT8),
        (&rechecked as _, Type::TEXT_ARRAY),
        (&IMPORTS_PAUSED as _, Type::TEXT),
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

pub fn member_stage(status: &str, job_state: Option<&str>) -> &'static str {
    match (status, job_state) {
        ("fulfilled", _) | (_, Some("playable")) => "ready",
        ("declined", _) | (_, Some("failed" | "needs_review")) => "not_found",
        (_, Some("fetching" | "pulling" | "ingesting")) => "fetching",
        (_, Some("waiting")) => "queued",
        _ => "queued",
    }
}

/// Fulfilment gave up on the work at `$key` because its start was never confirmed. A request
/// reopened by hand waits for an admin instead.
macro_rules! start_unconfirmed {
    ($key:literal) => {
        concat!(
            "(r.status = 'open' AND r.resolved_by IS NULL AND EXISTS (\
               SELECT FROM fulfilment_job_requests m JOIN fulfilment_jobs j ON j.request_id = m.job_id \
               WHERE m.request_id = ",
            $key,
            " AND j.state = 'failed' \
                 AND j.job->'state'->>'reason' = 'source_start_unconfirmed'))"
        )
    };
}

const ADMIN_LIST_SQL: &str = concat!(
    "SELECT r.id, r.target_kind, r.target_mbid, r.title, r.artist_name, \
     r.status, r.created_at, r.resolved_at, r.revision, count(s.user_id) AS supporters, \
     (r.status = 'open' AND r.resolved_by IS NOT NULL) AS reopened, \
     (r.target_kind = 'release' AND count(s.user_id) > 0 AND ",
    start_unconfirmed!("r.id"),
    ") AS start_unconfirmed \
     FROM track_requests r LEFT JOIN track_request_supporters s ON s.request_id = r.id \
     GROUP BY r.id \
     ORDER BY CASE WHEN r.status = 'open' THEN 0 ELSE 1 END ASC, \
       count(s.user_id) DESC, r.created_at ASC, r.id COLLATE \"C\" ASC LIMIT $1"
);

macro_rules! wanted_published {
    () => {
        concat!(
            "CASE WHEN s.release_mbid IS NOT NULL THEN ",
            published!(),
            " ELSE EXISTS (\
               SELECT FROM public.tracks t JOIN public.catalogue_s3_sources src ON src.track_id = t.id \
               WHERE src.accepted_seq > 0 AND t.mbid = r.target_mbid::uuid) END"
        )
    };
}

// A supporter's notice is their choice's receipt, except on a request reopened by hand.
// Fulfilment and the member's own list read it the same way.
const WANTED_SQL: &str = concat!(
    "SELECT r.id AS request_id, s.release_mbid, s.medium_no, s.track_no, ",
    wanted_published!(),
    " AS published, ",
    start_unconfirmed!("coalesce(r.id || '.' || s.release_mbid, r.id)"),
    " AS start_unconfirmed \
         FROM (SELECT s.request_id, s.release_mbid, s.medium_no, s.track_no, \
                 count(*) AS supporters, min(s.requested_at) AS first_asked \
               FROM track_requests r JOIN track_request_supporters s ON s.request_id = r.id \
               JOIN users u ON u.id = s.user_id AND u.deleting_at IS NULL \
               WHERE r.id = ANY($1) AND r.status = 'open' AND r.target_kind = 'recording' \
                 AND (r.resolved_by IS NOT NULL OR NOT EXISTS (SELECT FROM track_request_notices n \
                   WHERE n.request_id = s.request_id AND n.user_id = s.user_id)) \
               GROUP BY s.request_id, s.release_mbid, s.medium_no, s.track_no) s \
         JOIN track_requests r ON r.id = s.request_id \
         ORDER BY s.supporters DESC, s.first_asked, s.release_mbid, s.medium_no, s.track_no"
);

pub async fn admin_requests_on(client: &impl PgQuery) -> Result<Vec<AdminRequestRow>, StoreError> {
    let rows = client
        .query_typed(ADMIN_LIST_SQL, &[(&ADMIN_LIST_MAX, Type::INT8)])
        .await
        .map_err(|_| StoreError)?;
    let mut queue = rows
        .iter()
        .map(|row| {
            Ok(AdminRequestRow {
                request: request_row(row)?,
                reopened: get(row, "reopened")?,
                start_unconfirmed: get(row, "start_unconfirmed")?,
                wanted: Vec::new(),
            })
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
    // The publication overlay is absent in installations without imports.
    let overlay = client
        .query_typed_one(
            "SELECT to_regclass('public.catalogue_s3_sources') IS NOT NULL AS present",
            &[],
        )
        .await
        .map_err(|_| StoreError)?;
    let ids: Vec<&str> = queue.iter().map(|row| row.request.id.as_str()).collect();
    let wanted = if get(&overlay, "present")? {
        WANTED_SQL.into()
    } else {
        WANTED_SQL.replace(wanted_published!(), "FALSE")
    };
    let choices = client
        .query_typed(&wanted, &[(&ids, Type::TEXT_ARRAY)])
        .await
        .map_err(|_| StoreError)?;
    for choice in &choices {
        let id: String = get(choice, "request_id")?;
        let row = queue.iter_mut().find(|row| row.request.id == id);
        row.ok_or(StoreError)?.wanted.push(WantedChoice {
            release_mbid: get(choice, "release_mbid")?,
            place: supporter_place(choice)?,
            published: get(choice, "published")?,
            start_unconfirmed: get(choice, "start_unconfirmed")?,
            edition: None,
        });
    }
    Ok(queue)
}

/// The exact target a request names is complete and playable: fulfilment made that target playable.
/// A release gets there only complete; another edition is another target.
macro_rules! playable_exact {
    ($kind:literal, $mbid:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM fulfilment_jobs j WHERE j.state = 'playable' \
               AND j.target_kind = ",
            $kind,
            " AND lower(j.target_mbid) = ",
            $mbid,
            ")"
        )
    };
}

/// The target's audio is in the shared library.
macro_rules! in_library {
    ($kind:literal, $mbid:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM library l WHERE l.user_id IS NULL AND ((",
            $kind,
            " = 'release' AND lower(l.release_mbid) = ",
            $mbid,
            ") OR (",
            $kind,
            " = 'recording' AND EXISTS (SELECT 1 FROM unnest(l.recording_mbids) AS m \
              WHERE lower(m) = ",
            $mbid,
            "))))"
        )
    };
}

/// The target's audio is here: in the shared library, or made playable by fulfilment.
macro_rules! delivered {
    ($kind:literal, $mbid:literal) => {
        concat!(
            "(",
            in_library!($kind, $mbid),
            " OR ",
            playable_exact!($kind, $mbid),
            ")"
        )
    };
}

// Only an owner can resolve a reopened delivery (`resolved_by` on an open row).
// Fulfilment completes playable jobs and notifies each listener once.
// A read must never complete one silently.
const SWEEP_SQL: &str = concat!(
    "UPDATE track_requests r SET status = 'fulfilled', resolved_at = $1, \
     resolved_by = NULL, revision = r.revision + 1 \
     WHERE r.status = 'open' AND r.target_kind = 'recording' AND r.resolved_by IS NULL AND ",
    in_library!("r.target_kind", "r.target_mbid"),
    "
           AND NOT EXISTS (SELECT FROM track_request_supporters s
             WHERE s.request_id = r.id AND s.release_mbid IS NOT NULL)"
);

const REOPEN_SQL: &str = concat!(
    "UPDATE track_requests r SET status = 'open', resolved_at = NULL, \
     resolved_by = CASE WHEN ",
    delivered!("$2", "$3"),
    " THEN $4 END, revision = r.revision + 1 \
     WHERE r.id = $1 AND NOT EXISTS (SELECT 1 FROM track_requests o \
       WHERE o.target_kind = $2 AND o.target_mbid = $3 AND o.status = 'open')"
);

pub async fn member_sweep_on(
    client: &mut impl PgConnect,
    user_id: &str,
    now: u64,
) -> Result<u64, StoreError> {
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
        _ => return Ok(0),
    }
    let fulfilled = sweep_fulfilled_on(&tx, now, Some(user_id)).await?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(fulfilled)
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

const AVAILABLE_SQL: &str = concat!(
    "SELECT EXISTS (SELECT 1 FROM library l \
     WHERE (l.user_id IS NULL OR l.user_id = $1) AND \
       (($3 = 'release' AND lower(l.release_mbid) = $2) OR ($3 = 'recording' AND \
         EXISTS (SELECT 1 FROM unnest(l.recording_mbids) AS m WHERE lower(m) = $2)))) \
     OR ",
    playable_exact!("$3", "$2"),
    " AS available"
);

/// Held while a request for this kind and mbid is created, from before `playing` is read until
/// the request commits. An owner album waits on it before reading the requests it completes.
pub(crate) const TARGET_LOCK_SQL: &str =
    "SELECT pg_advisory_xact_lock(hashtext('track_request:' || $1 || ':' || $2))";

/// `playing` is checked on this transaction. While requests hold their connections, a read on
/// another one could wait for the pool until every one of them times out.
#[allow(
    clippy::too_many_arguments,
    reason = "The SQL operation takes its transaction and write inputs explicitly"
)]
pub(crate) async fn create_on(
    client: &mut impl PgConnect,
    user_id: &str,
    target: &RequestTarget,
    allowance: Allowance,
    _month: (u64, u64),
    now: u64,
    new_id: &str,
    playing: Option<(&Playing<'_>, BrowserScope<'_>)>,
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
    let role: String = get(&user, "role")?;
    if !matches!(allowance, Allowance::Monthly { .. }) && !crate::admin::is_admin_role(Some(&role))
    {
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
            let supporters = tx
                .query_typed(
                    "SELECT user_id, release_mbid, medium_no, track_no FROM track_request_supporters WHERE request_id = $1 \
                     FOR KEY SHARE",
                    &[(&id, Type::TEXT)],
                )
                .await
                .map_err(|_| StoreError)?;
            if supporters.is_empty() {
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
                    if get::<String>(row, "user_id")? != user_id {
                        continue;
                    }
                    // One supporter per recording. A different edition cannot be
                    // acknowledged as the existing choice or silently replace it.
                    if target.release_mbid.is_some()
                        && get::<Option<String>>(row, "release_mbid")? != target.release_mbid
                    {
                        return Ok(CreateOutcome::SharedRequest);
                    }
                    // A request without a position can only match the sole occurrence.
                    if target.release_mbid.is_some()
                        && supporter_place(row)?.or(target.unique_place)
                            != target.place.or(target.unique_place)
                    {
                        return Ok(CreateOutcome::SharedRequest);
                    }
                    supporting = true;
                }
                Some((id, supporting, supporters.len()))
            }
        }
    };
    // The recording-level library and job rows say nothing about a particular position.
    if target.kind == TargetKind::Recording && target.release_mbid.is_none() {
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
    }
    if let Some((playing, scope)) = playing {
        let (policy, asked) = (playing.policy, playing.recordings());
        let found = playable_tracks(&tx, user_id, policy, scope, &asked, &[]).await?;
        if playing.plays(&found.into_iter().collect()) {
            return Ok(CreateOutcome::AlreadyAvailable);
        }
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
        let rechecked: &[&str] = &RECHECKED;
        let params = [(id as _, Type::TEXT), (&rechecked as _, Type::TEXT_ARRAY)];
        let stuck = tx
            .query_typed_one(STUCK_JOB_SQL, &params)
            .await
            .map_err(|_| StoreError)?;
        if get::<bool>(&stuck, "stuck")? {
            return Ok(CreateOutcome::NotFindable);
        }
    }
    if let Allowance::Monthly { .. } = allowance {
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
        if !effective.entitled || effective.plan == crate::billing::FREE_PLAN_ID {
            return Ok(CreateOutcome::NotEligible);
        }
        let plan_id = effective.plan.as_str();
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
        "INSERT INTO track_request_supporters (request_id, user_id, requested_at, release_mbid, medium_no, track_no) \
         VALUES ($1, $2, $3, $4, $5, $6)",
        &[
            (&id, Type::TEXT),
            (&user_id, Type::TEXT),
            (&at, Type::INT8),
            (&target.release_mbid, Type::TEXT),
            (&target.place.map(|p| p.medium_no), Type::INT2),
            (&target.place.map(|p| p.track_no), Type::INT2),
        ],
    )
    .await
    .map_err(|_| StoreError)?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(outcome)
}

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

fn supporter_place(row: &Row) -> Result<Option<Place>, StoreError> {
    match (get(row, "medium_no")?, get(row, "track_no")?) {
        (Some(medium_no), Some(track_no)) => Ok(Some(Place {
            medium_no,
            track_no,
        })),
        (None, None) => Ok(None),
        _ => Err(StoreError),
    }
}

const TARGET_STATES_SQL: &str = concat!(
    "WITH wanted AS (\
       SELECT mbid, kind, ord FROM unnest($2::text[], $3::text[]) WITH ORDINALITY AS w (mbid, kind, ord)), \
     lib AS MATERIALIZED (\
       SELECT lower(l.release_mbid) AS release_mbid, \
         ARRAY(SELECT lower(m) FROM unnest(l.recording_mbids) AS m) AS recording_mbids \
       FROM library l WHERE (l.user_id IS NULL OR l.user_id = $1) \
         AND (lower(l.release_mbid) = ANY ($2::text[]) OR EXISTS (SELECT 1 FROM \
           unnest(l.recording_mbids) AS m WHERE lower(m) = ANY ($2::text[])))) \
     SELECT w.mbid, w.kind, \
       EXISTS (SELECT 1 FROM lib WHERE (w.kind = 'release' AND lib.release_mbid = w.mbid) \
         OR (w.kind = 'recording' AND w.mbid = ANY (lib.recording_mbids))) OR ",
    playable_exact!("w.kind", "w.mbid"),
    " AS available, \
       r.id AS request_id, r.status AS request_status, r.release_mbid, r.medium_no, r.track_no, \
       COALESCE(r.status = 'open', FALSE) AS supporting, \
       EXISTS (SELECT 1 FROM track_requests o JOIN track_request_supporters os \
         ON os.request_id = o.id WHERE o.target_kind = w.kind AND o.target_mbid = w.mbid \
           AND o.status = 'open') AS open_request \
     FROM wanted w LEFT JOIN LATERAL (\
       SELECT t.id, CASE WHEN n.user_id IS NOT NULL THEN 'fulfilled' ELSE t.status END AS status,
              s.release_mbid, s.medium_no, s.track_no
       FROM track_requests t
       JOIN track_request_supporters s ON s.request_id = t.id AND s.user_id = $1 \
       LEFT JOIN track_request_notices n ON n.request_id = t.id AND n.user_id = s.user_id
         AND t.resolved_by IS NULL
       WHERE t.target_kind = w.kind AND t.target_mbid = w.mbid \
       ORDER BY CASE WHEN t.status = 'open' THEN 0 ELSE 1 END ASC, t.created_at DESC, t.id COLLATE \"C\" ASC \
       LIMIT 1) r ON TRUE \
     ORDER BY w.ord ASC"
);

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
                requested_release: get(row, "release_mbid")?,
                requested_place: supporter_place(row)?,
                open_request: get(row, "open_request")?,
            })
        })
        .collect()
}

pub(crate) async fn actor_is_admin(
    tx: &impl PgQuery,
    actor_user_id: &str,
) -> Result<bool, StoreError> {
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
    let role: String = get(&actor, "role")?;
    Ok(crate::admin::is_admin_role(Some(&role)) && !get::<bool>(&actor, "deleting")?)
}

pub(crate) async fn audit(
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

pub async fn admin_queue_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    now: u64,
) -> Result<Option<Vec<AdminRequestRow>>, StoreError> {
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    if !actor_is_admin(&tx, actor_user_id).await? {
        return Ok(None);
    }
    sweep_fulfilled_on(&tx, now, None).await?;
    let queue = admin_requests_on(&tx).await?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(Some(queue))
}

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

#[allow(
    clippy::too_many_arguments,
    reason = "The SQL operation takes its transaction and write inputs explicitly"
)]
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
                REOPEN_SQL,
                &[
                    (&request_id, Type::TEXT),
                    (&kind, Type::TEXT),
                    (&mbid, Type::TEXT),
                    (&actor_user_id, Type::TEXT),
                ],
            )
            .await
        }
        RequestStatus::Fulfilled | RequestStatus::Declined => {
            tx.execute_typed(
                "UPDATE track_requests SET status = $2, resolved_at = $3, resolved_by = $4, \
                 revision = revision + 1 WHERE id = $1
                 AND ($2 <> 'fulfilled' OR NOT EXISTS (
                     SELECT FROM track_request_supporters s WHERE s.request_id = $1
                       AND s.release_mbid IS NOT NULL AND NOT EXISTS (
                         SELECT FROM track_request_notices n
                         WHERE n.request_id = s.request_id AND n.user_id = s.user_id)))",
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

#[allow(
    clippy::too_many_arguments,
    reason = "The SQL operation takes its transaction and write inputs explicitly"
)]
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

const SEARCH_SQL: &str = "WITH hits AS (\
       (SELECT r.mbid FROM mb_release r WHERE r.title ILIKE $1 LIMIT $3) \
       UNION \
       (SELECT r.mbid FROM mb_artist a JOIN mb_release r ON r.artist_mbid = a.mbid \
        WHERE a.name ILIKE $1 LIMIT $3)) \
     SELECT r.mbid::text AS mbid, r.title, to_jsonb(r) ->> 'disambiguation' AS disambiguation, \
       a.name AS artist_name, r.year \
     FROM hits h JOIN mb_release r ON r.mbid = h.mbid \
     LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid \
     ORDER BY length(r.title) ASC, r.title ASC, r.mbid ASC LIMIT $2";
// Ranks every match, so it needs no $3.
const COMPACT_SEARCH_SQL: &str = "
    SELECT r.mbid::text, r.title, to_jsonb(details) ->> 'disambiguation' AS disambiguation,
           r.artist_name, r.year
    FROM mb_pruned.mb_release_first($1, $2) r
    LEFT JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[r.mbid]) details ON true
    ORDER BY length(r.title), r.title, r.mbid";

fn release_hit(row: &Row) -> Result<ReleaseHit, StoreError> {
    Ok(ReleaseHit {
        mbid: get(row, "mbid")?,
        title: get(row, "title")?,
        disambiguation: get(row, "disambiguation")?,
        artist_name: get(row, "artist_name")?,
        year: get(row, "year")?,
    })
}

pub async fn search_releases_on(
    mirror: &mut impl PgConnect,
    query: &str,
) -> Result<Vec<ReleaseHit>, StoreError> {
    let pattern = like_pattern(query);
    // A failed statement aborts its snapshot. End it before probing or retrying.
    let mut packed = mirror.compact_mirror();
    loop {
        let tx = mirror.read_only_snapshot().await.map_err(|_| StoreError)?;
        tx.set_local_statement_timeout(SEARCH_TIMEOUT_MS)
            .await
            .map_err(|_| StoreError)?;
        let params = [
            (&pattern as _, Type::TEXT),
            (&SEARCH_MAX as _, Type::INT8),
            (&SEARCH_BRANCH_MAX as _, Type::INT8),
        ];
        let result = if packed {
            tx.query_typed(COMPACT_SEARCH_SQL, &params[..2]).await
        } else {
            tx.query_typed(SEARCH_SQL, &params).await
        };
        tx.rollback().await.map_err(|_| StoreError)?;
        match result {
            Err(ref error) if packed && mirror.rolled_back(error).await => packed = false,
            Err(_) => return Err(StoreError),
            Ok(rows) => return rows.iter().map(release_hit).collect(),
        }
    }
}

const RELEASE_SQL: &str = "SELECT r.mbid::text AS mbid, r.title, \
     to_jsonb(r) ->> 'disambiguation' AS disambiguation, a.name AS artist_name, r.year \
     FROM mb_release r LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid \
     WHERE r.mbid = $1::text::uuid";

const EDITION_NAMES_SQL: &str = "SELECT r.mbid::text AS mbid, r.title, \
     to_jsonb(r) ->> 'disambiguation' AS disambiguation, r.year \
     FROM mb_release r WHERE r.mbid = ANY($1::text[]::uuid[])";

/// The editions among these releases that the mirror can name.
pub async fn edition_names_on(
    mirror: &impl PgQuery,
    releases: &[String],
) -> Result<HashMap<String, EditionName>, StoreError> {
    let known: Vec<&str> = releases
        .iter()
        .map(String::as_str)
        .filter(|id| crate::catalogue::is_catalogue_mbid(id))
        .collect();
    let rows = mirror
        .query_typed(EDITION_NAMES_SQL, &[(&known, Type::TEXT_ARRAY)])
        .await
        .map_err(|_| StoreError)?;
    rows.iter()
        .map(|row| {
            let name = EditionName {
                title: get(row, "title")?,
                disambiguation: get(row, "disambiguation")?,
                year: get(row, "year")?,
            };
            Ok((get(row, "mbid")?, name))
        })
        .collect()
}

/// A release's tracks as a member picks among them: each with the title this release prints.
const RELEASE_TRACKS_SQL: &str = concat!(
    "SELECT t.recording_mbid::text AS recording_mbid, ",
    track_title!(),
    " AS title, \
     rec.duration_ms, t.medium_no, t.track_no, count(*) OVER () <= $2 AS complete_listing \
     FROM mb_track t JOIN mb_recording rec ON rec.mbid = t.recording_mbid",
    display_title_join!(),
    " WHERE t.release_mbid = $1::text::uuid \
     ORDER BY t.medium_no ASC, t.track_no ASC, rec.mbid ASC LIMIT $2"
);

pub async fn release_on(
    mirror: &impl PgQuery,
    mbid: &str,
) -> Result<Option<(ReleaseHit, Vec<ReleaseTrackHit>)>, StoreError> {
    if !crate::catalogue::is_catalogue_mbid(mbid) {
        return Ok(None);
    }
    let Some(release) = mirror
        .query_mirror_opt(
            RELEASE_SQL,
            crate::catalogue_compact::RELEASE,
            &[(&mbid, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?
    else {
        return Ok(None);
    };
    static RECORDED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let titles = crate::catalogue::track_titles(mirror).await;
    let tracks = mirror
        .query_mirror(
            titles.shown(&RECORDED, RELEASE_TRACKS_SQL),
            crate::catalogue_compact::release_tracks(titles),
            &[(&mbid, Type::TEXT), (&RELEASE_TRACKS_MAX, Type::INT8)],
        )
        .await
        .map_err(|_| StoreError)?;
    let tracks = tracks
        .iter()
        .map(|row| {
            Ok(ReleaseTrackHit {
                complete_listing: get(row, "complete_listing")?,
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
    concat!(
        "SELECT ",
        display_title!(),
        " AS title, a.name AS artist_name FROM mb_recording rec \
             LEFT JOIN mb_release r ON r.mbid = rec.release_mbid",
        display_title_join!(),
        recording_artist_join!(),
        "WHERE rec.mbid = $1::text::uuid"
    )
}

const COMPACT_RECORDING_TARGET_SQL: &str = concat!(
    "
    WITH ",
    crate::catalogue_compact::performers!(
        "t.mbid",
        "mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid]) t
              LEFT JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[t.release_mbid]) r ON true"
    ),
    "
    SELECT ",
    display_title!(),
    " AS title, a.name AS artist_name
    FROM mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid]) rec",
    crate::catalogue_compact::packed_display_title_join!(),
    "
    LEFT JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[rec.release_mbid]) r ON true",
    crate::catalogue_compact::performer_join!("rec.mbid"),
);

// Count before filtering by place. An unplaced choice covers any occurrence on that release.
const ON_RELEASE_SQL: &str = "SELECT medium_no, track_no, appearances = 1 AS unique_place \
     FROM (SELECT medium_no, track_no, count(*) OVER () AS appearances FROM mb_track \
           WHERE release_mbid = $1::text::uuid AND recording_mbid = $2::text::uuid) occurrences \
     WHERE $3::smallint IS NULL OR (medium_no = $3 AND track_no = $4) LIMIT 1";

const COMPACT_ON_RELEASE_SQL: &str = "
    SELECT medium_no, track_no, appearances = 1 AS unique_place
    FROM (SELECT medium_no, track_no, count(*) OVER () AS appearances
          FROM mb_pruned.mb_tracks_for_release($1::text::uuid)
          WHERE recording_mbid = $2::text::uuid) occurrences
    WHERE $3::smallint IS NULL OR (medium_no = $3 AND track_no = $4) LIMIT 1";

/// A recording asked for on a release must be one of that release's tracks. An id MusicBrainz
/// merged away is asked for as the one it merged into, while the mirror vouches for its
/// redirects; otherwise, and when the survivor is gone, it finds nothing.
pub async fn resolve_target_on(
    mirror: &impl PgQuery,
    kind: TargetKind,
    mbid: &str,
    release_mbid: Option<&str>,
) -> Result<Option<RequestTarget>, StoreError> {
    resolve_selection_on(mirror, kind, mbid, release_mbid, None).await
}

pub async fn resolve_selection_on(
    mirror: &impl PgQuery,
    kind: TargetKind,
    mbid: &str,
    release_mbid: Option<&str>,
    place: Option<Place>,
) -> Result<Option<RequestTarget>, StoreError> {
    let selected = (mbid, release_mbid);
    if place.is_some_and(|p| release_mbid.is_none() || p.medium_no < 0 || p.track_no < 0) {
        return Ok(None);
    }
    use crate::catalogue::{current, Entity};
    if !crate::catalogue::is_catalogue_mbid(mbid) {
        return Ok(None);
    }
    if release_mbid.is_some_and(|release| {
        kind != TargetKind::Recording || !crate::catalogue::is_catalogue_mbid(release)
    }) {
        return Ok(None);
    }
    let entity = match kind {
        TargetKind::Recording => Entity::Recording,
        TargetKind::Release => Entity::Release,
    };
    let current_mbid = current(mirror, entity, mbid).await;
    let Some(mbid) = current_mbid.map_err(|_| StoreError)? else {
        return Ok(None);
    };
    let release_mbid = match release_mbid {
        Some(release) => {
            let current_release = current(mirror, Entity::Release, release).await;
            let Some(release) = current_release.map_err(|_| StoreError)? else {
                return Ok(None);
            };
            Some(release)
        }
        None => None,
    };
    // A placed request identifies the original tuple. A redirect is a stale link.
    if place.is_some() && selected != (mbid.as_str(), release_mbid.as_deref()) {
        return Ok(None);
    }
    let mut unique_place = None;
    if let Some(release) = &release_mbid {
        let Some(row) = mirror
            .query_mirror_opt(
                ON_RELEASE_SQL,
                COMPACT_ON_RELEASE_SQL,
                &[
                    (&release, Type::TEXT),
                    (&mbid, Type::TEXT),
                    (&place.map(|p| p.medium_no), Type::INT2),
                    (&place.map(|p| p.track_no), Type::INT2),
                ],
            )
            .await
            .map_err(|_| StoreError)?
        else {
            return Ok(None);
        };
        if get::<bool>(&row, "unique_place")? {
            unique_place = Some(Place {
                medium_no: get(&row, "medium_no")?,
                track_no: get(&row, "track_no")?,
            });
        }
    }
    let (ordinary, packed) = match kind {
        TargetKind::Recording => (recording_target_sql(), COMPACT_RECORDING_TARGET_SQL),
        TargetKind::Release => (RELEASE_SQL, crate::catalogue_compact::RELEASE),
    };
    let Some(row) = mirror
        .query_mirror_opt(ordinary, packed, &[(&mbid, Type::TEXT)])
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
        mbid,
        release_mbid,
        place,
        unique_place,
        title: bounded_text(title),
        artist_name: artist_name.map(bounded_text),
    }))
}

#[cfg(test)]
pub(crate) fn top_member_request_ids<'a>(
    supporters: &'a [(String, String, u64)],
    user_id: &str,
) -> Vec<&'a str> {
    let mut mine: Vec<_> = supporters
        .iter()
        .filter(|(_, user, _)| user == user_id)
        .collect();
    mine.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    mine.into_iter()
        .take(MEMBER_LIST_MAX as usize)
        .map(|(id, _, _)| id.as_str())
        .collect()
}

#[cfg(test)]
#[path = "track_requests_store_contract.rs"]
pub(crate) mod store_contract;

#[cfg(all(test, feature = "postgres-tests", not(target_arch = "wasm32")))]
#[path = "track_requests_postgres_tests.rs"]
mod postgres_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(plan: &str, entitled: bool) -> EffectivePlan {
        EffectivePlan {
            plan: plan.to_string(),
            entitled,
        }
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
    fn owner_plan_members_spend_that_plans_request_quota() {
        let mut rows = features();
        rows.push(PlanFeatureRow {
            plan_id: "vip".into(),
            enabled: true,
            monthly_quota: Some(3),
            updated_at: 0,
            revision: 0,
        });
        assert_eq!(
            allowance(false, &plan("vip", true), &rows),
            Some(Allowance::Monthly {
                plan_id: "vip".into(),
                limit: 3
            })
        );
        assert_eq!(allowance(false, &plan("vip", false), &rows), None);
        rows[4].enabled = false;
        assert_eq!(allowance(false, &plan("vip", true), &rows), None);
    }

    #[test]
    fn allowance_follows_role_entitlement_and_plan_features() {
        let rows = features();
        assert_eq!(
            allowance(true, &plan("free", false), &rows),
            Some(Allowance::Unlimited)
        );
        assert_eq!(
            allowance(false, &plan("plus", true), &rows),
            Some(Allowance::Monthly {
                plan_id: "plus".into(),
                limit: 5
            })
        );
        assert_eq!(allowance(false, &plan("pro", true), &rows), None);
        assert_eq!(allowance(false, &plan("plus", false), &rows), None);
        assert_eq!(allowance(false, &plan("free", true), &rows), None);
        assert_eq!(
            allowance(false, &plan("max", true), &rows),
            Some(Allowance::Monthly {
                plan_id: "max".into(),
                limit: 0
            })
        );
        assert_eq!(allowance(false, &plan("plus", true), &[]), None);
        let mut unlimited = rows;
        unlimited[0].monthly_quota = Some(UNLIMITED_QUOTA);
        assert_eq!(
            allowance(false, &plan("plus", true), &unlimited),
            Some(Allowance::Monthly {
                plan_id: "plus".into(),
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
        let now = 1_796_212_800;
        assert_eq!(month_window(now), (1_796_083_200, 1_798_761_600));
        assert_eq!(month_window(1_798_761_600).0, 1_798_761_600);
        let (start, next) = month_window(1_834_185_600);
        assert_eq!(next - start, 29 * 86_400);
        assert_eq!(month_window(0), (0, 31 * 86_400));
    }

    #[test]
    fn mirror_statements_read_only_cc0_core_tables() {
        const CC0_CORE: [&str; 5] = [
            "mb_release",
            "mb_recording",
            "mb_track",
            "mb_artist",
            "mb_recording_display_title",
        ];
        for sql in [
            SEARCH_SQL,
            RELEASE_SQL,
            RELEASE_TRACKS_SQL,
            EDITION_NAMES_SQL,
            recording_target_sql(),
        ] {
            for (at, _) in sql.match_indices("mb_") {
                let table: String = sql[at..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                assert!(
                    CC0_CORE.contains(&table.as_str()),
                    "{table} is not a CC0 MusicBrainz core table; supplementary data is NC and must not ship"
                );
            }
        }
    }

    #[test]
    fn quota_window_follows_the_billing_period_through_renewal_gaps() {
        let (now, day) = (1_796_212_800, 86_400);
        let month = month_window(now);
        let paid = (now - 5 * day, now + 25 * day);
        assert_eq!(quota_window(now, Some(paid), None, None), paid);
        let merged = Some((now - 40 * day, now + 25 * day));
        let prev = Some(now - 5 * day);
        assert_eq!(quota_window(now, merged, prev, None), paid);
        let next = Some(now + 26 * day);
        assert_eq!(
            quota_window(now, None, prev, next),
            (now - 5 * day, now + 26 * day)
        );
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
        assert_eq!(normalize_query("a b c d"), None);
        assert_eq!(normalize_query("%%%_"), None);
        assert_eq!(normalize_query("Ölé x"), Some("Ölé x".to_string()));
        assert_eq!(normalize_query(&"x".repeat(101)), None);
        assert_eq!(normalize_query("a\u{0}b"), None);
        assert_eq!(like_pattern(r"50%_a\b"), r"%50\%\_a\\b%");
    }

    #[test]
    fn request_list_sql_pins_c_collation_for_id_tie_breaks() {
        for (name, sql, clause) in [
            (
                "PLAN_FEATURES_SQL",
                PLAN_FEATURES_SQL,
                "p.id COLLATE \"C\" ASC",
            ),
            (
                "MEMBER_LIST_SQL",
                MEMBER_LIST_SQL,
                "r.id COLLATE \"C\" ASC LIMIT $2",
            ),
            (
                "MEMBER_JOB_STATES_SQL",
                MEMBER_JOB_STATES_SQL,
                "request_id COLLATE \"C\" ASC LIMIT $2",
            ),
            (
                "ADMIN_LIST_SQL",
                ADMIN_LIST_SQL,
                "r.id COLLATE \"C\" ASC LIMIT $1",
            ),
            (
                "TARGET_STATES_SQL",
                TARGET_STATES_SQL,
                "t.id COLLATE \"C\" ASC LIMIT 1",
            ),
            ("TARGET_STATES_SQL", TARGET_STATES_SQL, "ORDER BY w.ord ASC"),
        ] {
            assert!(
                sql.contains(clause),
                "{name} must include `{clause}` so Postgres and Rust byte-order tie-breaking agree across database locales"
            );
        }
    }
}
