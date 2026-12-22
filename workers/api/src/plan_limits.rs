pub const UPGRADE_URL: &str = "/pricing";
pub const UPGRADE_KEY: &str = "upgrade_url";
pub const LIMIT_HEADER: &str = "x-plan-limit";
pub const RESET_HEADER: &str = "x-plan-reset";
pub const RETRY_AFTER_HEADER: &str = "retry-after";

pub const CONCURRENT_RETRY_AFTER_SECS: u64 = 30;

pub const DAILY_INGEST_LIMIT: u32 = 5;

pub const PLAN_LIMIT_MESSAGE: &str = "plan limit reached";
pub const RATE_LIMIT_MESSAGE: &str = "too many requests";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanId {
    Free,
    Plus,
    Pro,
    Max,
}

impl PlanId {
    pub fn all() -> [PlanId; 4] {
        [PlanId::Free, PlanId::Plus, PlanId::Pro, PlanId::Max]
    }

    pub fn as_str(self) -> &'static str {
        match self {
            PlanId::Free => "free",
            PlanId::Plus => "plus",
            PlanId::Pro => "pro",
            PlanId::Max => "max",
        }
    }

    pub fn parse_id(id: &str) -> Option<PlanId> {
        match id {
            "free" => Some(PlanId::Free),
            "plus" => Some(PlanId::Plus),
            "pro" => Some(PlanId::Pro),
            "max" => Some(PlanId::Max),
            _ => None,
        }
    }

    pub fn caps(self) -> PlanCaps {
        match self {
            PlanId::Free => PlanCaps {
                stream_seconds_month: 0,
                max_concurrent_streams: 1,
            },
            PlanId::Plus => PlanCaps {
                stream_seconds_month: 100 * 3600,
                max_concurrent_streams: 1,
            },
            PlanId::Pro => PlanCaps {
                stream_seconds_month: 300 * 3600,
                max_concurrent_streams: 1,
            },
            PlanId::Max => PlanCaps {
                stream_seconds_month: 750 * 3600,
                max_concurrent_streams: 1,
            },
        }
    }
}

pub fn resolve_or_free(id: &str) -> PlanId {
    PlanId::parse_id(id).unwrap_or(PlanId::Free)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanCaps {
    pub stream_seconds_month: u64,
    pub max_concurrent_streams: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitDimension {
    IngestDay,
    StreamHours,
    Concurrent,
    TrackRequestsMonth,
}

impl LimitDimension {
    pub fn name(self) -> &'static str {
        match self {
            LimitDimension::IngestDay => "ingest_today",
            LimitDimension::StreamHours => "stream_hours_month",
            LimitDimension::Concurrent => "concurrent_streams",
            LimitDimension::TrackRequestsMonth => "track_requests_month",
        }
    }

    pub fn reset_hint(self) -> &'static str {
        match self {
            LimitDimension::IngestDay => "next-utc-day",
            LimitDimension::StreamHours => "next-utc-month",
            LimitDimension::Concurrent => "on-release",
            LimitDimension::TrackRequestsMonth => "billing-period",
        }
    }

    fn cap_value(self, caps: &PlanCaps) -> u64 {
        match self {
            LimitDimension::IngestDay => u64::from(DAILY_INGEST_LIMIT),
            LimitDimension::StreamHours => caps.stream_seconds_month / 3600,
            LimitDimension::Concurrent => u64::from(caps.max_concurrent_streams),
            LimitDimension::TrackRequestsMonth => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Denial {
    pub dimension: LimitDimension,
    pub status: u16,
    pub code: &'static str,
    pub message: &'static str,
    pub retryable: bool,
    pub limit_value: u64,
    pub reset_hint: &'static str,
    pub retry_after_secs: Option<u64>,
}

impl Denial {
    fn plan_limited(dimension: LimitDimension, limit_value: u64, reset_hint: &'static str) -> Self {
        Self {
            dimension,
            status: 402,
            code: "plan_limit_exceeded",
            message: PLAN_LIMIT_MESSAGE,
            retryable: false,
            limit_value,
            reset_hint,
            retry_after_secs: None,
        }
    }

    fn rate_limited(
        dimension: LimitDimension,
        limit_value: u64,
        reset_hint: &'static str,
        retry_after_secs: u64,
    ) -> Self {
        Self {
            dimension,
            status: 429,
            code: "rate_limited",
            message: RATE_LIMIT_MESSAGE,
            retryable: true,
            limit_value,
            reset_hint,
            retry_after_secs: Some(retry_after_secs),
        }
    }

    pub fn body_json(&self) -> String {
        format!(
            "{{\"code\":\"{}\",\"message\":\"{}\",\"retryable\":{},\"{}\":\"{}\"}}",
            self.code,
            self.message,
            if self.retryable { "true" } else { "false" },
            UPGRADE_KEY,
            UPGRADE_URL,
        )
    }

    pub fn headers(&self) -> Vec<(String, String)> {
        let mut out = vec![
            (
                LIMIT_HEADER.to_string(),
                format!("{}={}", self.dimension.name(), self.limit_value),
            ),
            (RESET_HEADER.to_string(), self.reset_hint.to_string()),
        ];
        if let Some(secs) = self.retry_after_secs {
            out.push((RETRY_AFTER_HEADER.to_string(), secs.to_string()));
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny(Denial),
}

impl Decision {
    pub fn is_allow(self) -> bool {
        matches!(self, Decision::Allow)
    }

    pub fn denial(self) -> Option<Denial> {
        match self {
            Decision::Allow => None,
            Decision::Deny(d) => Some(d),
        }
    }
}

fn deny_plan(dimension: LimitDimension, caps: &PlanCaps) -> Decision {
    Decision::Deny(Denial::plan_limited(
        dimension,
        dimension.cap_value(caps),
        dimension.reset_hint(),
    ))
}

pub fn check_ingest_write(ingest_today: u32) -> Decision {
    if ingest_today >= DAILY_INGEST_LIMIT {
        deny_plan(LimitDimension::IngestDay, &PlanId::Free.caps())
    } else {
        Decision::Allow
    }
}

pub fn check_stream_hours(plan: PlanId, stream_seconds_month: u64) -> Decision {
    check_stream_hours_with_caps(&plan.caps(), stream_seconds_month)
}

pub fn check_stream_hours_with_caps(caps: &PlanCaps, stream_seconds_month: u64) -> Decision {
    if stream_seconds_month >= caps.stream_seconds_month {
        deny_plan(LimitDimension::StreamHours, caps)
    } else {
        Decision::Allow
    }
}

pub fn caps_from_plan_row(stream_hours_month: u64, max_concurrent_streams: u32) -> PlanCaps {
    PlanCaps {
        stream_seconds_month: stream_hours_month.checked_mul(3600).unwrap_or(0),
        max_concurrent_streams,
    }
}

pub fn plan_caps_select_statement() -> &'static str {
    "SELECT stream_hours_month, max_concurrent_streams FROM plans WHERE id = $1"
}

pub fn deny_concurrent_lease(caps: &PlanCaps, retry_after_secs: u64) -> Denial {
    Denial::rate_limited(
        LimitDimension::Concurrent,
        LimitDimension::Concurrent.cap_value(caps),
        LimitDimension::Concurrent.reset_hint(),
        retry_after_secs.max(1),
    )
}

pub fn deny_track_requests_month(monthly_quota: u32) -> Denial {
    Denial::plan_limited(
        LimitDimension::TrackRequestsMonth,
        u64::from(monthly_quota),
        LimitDimension::TrackRequestsMonth.reset_hint(),
    )
}

pub fn check_concurrent(plan: PlanId, concurrent_now: u32) -> Decision {
    let caps = plan.caps();
    if concurrent_now >= caps.max_concurrent_streams {
        Decision::Deny(Denial::rate_limited(
            LimitDimension::Concurrent,
            LimitDimension::Concurrent.cap_value(&caps),
            LimitDimension::Concurrent.reset_hint(),
            CONCURRENT_RETRY_AFTER_SECS,
        ))
    } else {
        Decision::Allow
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn caps_match_adr_0004_decision_table() {
        let doc = include_str!("../../../docs/adr/0004-plan-matrix.md");
        for plan in PlanId::all() {
            assert_eq!(PlanId::parse_id(plan.as_str()), Some(plan));
        }
        let mut seen = HashSet::new();
        for line in doc.lines().filter(|l| l.starts_with('|')) {
            let cells: Vec<&str> = line.split('|').map(str::trim).collect();
            if cells.len() < 5 || !cells[2].starts_with('$') {
                continue;
            }
            let plan = match cells[1] {
                p if p.starts_with("Free") => PlanId::Free,
                "Plus" => PlanId::Plus,
                "Pro" => PlanId::Pro,
                "Max" => PlanId::Max,
                _ => continue,
            };
            let stream_hrs: u64 = cells[3]
                .replace(',', "")
                .parse()
                .expect("ADR stream hrs parses");
            let concurrent: u32 = cells[4].parse().expect("ADR concurrent parses");
            let caps = plan.caps();
            assert_eq!(
                caps.stream_seconds_month,
                stream_hrs * 3600,
                "{plan:?} stream"
            );
            assert_eq!(
                caps.max_concurrent_streams, concurrent,
                "{plan:?} concurrent"
            );
            seen.insert(plan);
        }
        assert_eq!(seen.len(), 4, "ADR table must pin all four rows");
    }

    #[test]
    fn unknown_plan_ids_fail_closed_to_free() {
        for unknown in [
            "",
            "FREE",
            "pro-5x",
            "pro-20x",
            "pro-20",
            "enterprise",
            "free ",
        ] {
            assert_eq!(PlanId::parse_id(unknown), None, "{unknown:?}");
            assert_eq!(resolve_or_free(unknown), PlanId::Free, "{unknown:?}");
        }
        let free = PlanId::Free.caps();
        assert_eq!(free.stream_seconds_month, 0);
        for plan in PlanId::all() {
            let caps = plan.caps();
            assert!(caps.stream_seconds_month >= free.stream_seconds_month);
            assert!(caps.max_concurrent_streams >= free.max_concurrent_streams);
        }
        assert!(!check_stream_hours(PlanId::Free, 0).is_allow());
    }

    #[test]
    fn caps_matrix_under_at_over_per_dimension() {
        for plan in PlanId::all() {
            let caps = plan.caps();
            if caps.stream_seconds_month > 0 {
                assert!(check_stream_hours(plan, 0).is_allow());
                assert!(check_stream_hours(plan, caps.stream_seconds_month - 1).is_allow());
            }
            assert!(!check_stream_hours(plan, caps.stream_seconds_month).is_allow());
            assert!(
                !check_stream_hours(plan, caps.stream_seconds_month.saturating_add(1)).is_allow()
            );
            assert!(!check_stream_hours(plan, u64::MAX).is_allow());
            assert!(check_concurrent(plan, 0).is_allow());
            if caps.max_concurrent_streams > 1 {
                assert!(check_concurrent(plan, caps.max_concurrent_streams - 1).is_allow());
            }
            assert!(!check_concurrent(plan, caps.max_concurrent_streams).is_allow());
            assert!(
                !check_concurrent(plan, caps.max_concurrent_streams.saturating_add(1)).is_allow()
            );
            assert!(!check_concurrent(plan, u32::MAX).is_allow());
        }
        assert!(check_ingest_write(0).is_allow());
        assert!(check_ingest_write(DAILY_INGEST_LIMIT - 1).is_allow());
        assert!(!check_ingest_write(DAILY_INGEST_LIMIT).is_allow());
        assert!(!check_ingest_write(u32::MAX).is_allow());
        let denial = check_ingest_write(DAILY_INGEST_LIMIT)
            .denial()
            .expect("at-cap ingest must deny");
        assert_eq!(denial.dimension, LimitDimension::IngestDay);
        assert_eq!(denial.limit_value, u64::from(DAILY_INGEST_LIMIT));
    }

    #[test]
    fn stream_month_hard_stops_at_cap() {
        let denial = check_stream_hours(PlanId::Plus, 100 * 3600)
            .denial()
            .expect("at-cap stream hours must deny");
        assert_eq!((denial.status, denial.code), (402, "plan_limit_exceeded"));
        assert_eq!(denial.dimension, LimitDimension::StreamHours);
        assert_eq!(denial.limit_value, 100);
        assert_eq!(denial.reset_hint, "next-utc-month");
        assert!(check_stream_hours(PlanId::Plus, 100 * 3600 - 1).is_allow());
    }

    #[test]
    fn db_row_caps_drive_the_same_stream_guard() {
        let caps = caps_from_plan_row(2, 1);
        assert_eq!(caps.stream_seconds_month, 2 * 3600);
        assert!(check_stream_hours_with_caps(&caps, 2 * 3600 - 1).is_allow());
        let denial = check_stream_hours_with_caps(&caps, 2 * 3600)
            .denial()
            .expect("at-cap denies");
        assert_eq!(denial.limit_value, 2, "wire names the row's hours");
        assert_eq!(caps_from_plan_row(u64::MAX, 1).stream_seconds_month, 0);
        assert_eq!(
            plan_caps_select_statement(),
            "SELECT stream_hours_month, max_concurrent_streams FROM plans WHERE id = $1"
        );
    }

    #[test]
    fn lease_denial_carries_the_live_retry_after() {
        let caps = PlanId::Plus.caps();
        let denial = deny_concurrent_lease(&caps, 37);
        assert_eq!((denial.status, denial.code), (429, "rate_limited"));
        assert_eq!(denial.dimension, LimitDimension::Concurrent);
        assert_eq!(denial.retry_after_secs, Some(37));
        assert!(denial
            .headers()
            .contains(&(RETRY_AFTER_HEADER.to_string(), "37".to_string())));
        assert_eq!(deny_concurrent_lease(&caps, 0).retry_after_secs, Some(1));
    }

    #[test]
    fn refusal_headers_name_limit_and_reset_with_retry_after_on_429() {
        let d402 = check_ingest_write(DAILY_INGEST_LIMIT).denial().unwrap();
        assert_plan_headers(&d402, 402);
        for plan in PlanId::all() {
            let caps = plan.caps();
            let d429 = check_concurrent(plan, caps.max_concurrent_streams)
                .denial()
                .unwrap();
            assert_plan_headers(&d429, 429);
        }
    }

    fn assert_plan_headers(d: &Denial, status: u16) {
        let headers = d.headers();
        let names: Vec<String> = headers.iter().map(|(k, _)| k.to_lowercase()).collect();
        let limit = names.iter().find(|n| n.contains("limit"));
        let reset = names
            .iter()
            .find(|n| n.contains("reset") || n.contains("retry-after"));
        assert!(limit.is_some(), "missing limit header, got {names:?}");
        assert!(reset.is_some(), "missing reset/retry header, got {names:?}");
        for (k, v) in &headers {
            assert!(!v.trim().is_empty(), "header {k} must carry a value");
        }
        if status == 429 {
            let retry = names.iter().find(|n| *n == "retry-after");
            assert!(retry.is_some(), "429 requires retry-after, got {names:?}");
            assert_eq!(d.retry_after_secs, Some(CONCURRENT_RETRY_AFTER_SECS));
        } else {
            assert_eq!(d.retry_after_secs, None);
        }
        assert!(names.iter().any(|n| n == LIMIT_HEADER));
        assert!(names.iter().any(|n| n == RESET_HEADER));
    }

    #[test]
    fn refusal_body_is_envelope_plus_pricing_cta() {
        let d402 = check_ingest_write(DAILY_INGEST_LIMIT).denial().unwrap();
        let v402: serde_json::Value = serde_json::from_str(&d402.body_json()).unwrap();
        assert_eq!(v402["code"], "plan_limit_exceeded");
        assert_eq!(v402["message"], PLAN_LIMIT_MESSAGE);
        assert_eq!(v402["retryable"], false);
        assert_eq!(v402[UPGRADE_KEY], UPGRADE_URL);
        let d429 = check_concurrent(PlanId::Free, 1).denial().unwrap();
        let v429: serde_json::Value = serde_json::from_str(&d429.body_json()).unwrap();
        assert_eq!(v429["code"], "rate_limited");
        assert_eq!(v429["message"], RATE_LIMIT_MESSAGE);
        assert_eq!(v429["retryable"], true);
        assert_eq!(v429[UPGRADE_KEY], UPGRADE_URL);
        for v in [&v402, &v429] {
            let keys: HashSet<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
            assert_eq!(
                keys,
                HashSet::from(["code", "message", "retryable", UPGRADE_KEY])
            );
        }
    }
}
