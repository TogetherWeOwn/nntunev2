//! Owner-made plans and per-member plan terms (migration 0105).
//!
//! The owner creates and prices plans, then assigns one to a member with no
//! checkout. A term keeps the price it was assigned at; editing a plan never
//! rewrites it. Ending a term sets `ends_at` and keeps the row.

use serde::Serialize;
use tokio_postgres::types::Type;

use crate::handlers::StoreError;
use crate::postgres::{PgConnect, PgQuery};
use crate::track_requests::{actor_is_admin, audit, get, i64_of, month_window, u64_of};

pub const PLAN_CHANGED_AUDIT_ACTION: &str = "plan.changed";
pub const ASSIGNMENT_CHANGED_AUDIT_ACTION: &str = "plan_assignment.changed";
pub const ASSIGNMENT_ENDED_AUDIT_ACTION: &str = "plan_assignment.ended";

/// The list is bounded; newest terms first.
pub const MAX_LISTED_ASSIGNMENTS: i64 = 500;
pub const MAX_PRICE_CENTS: u32 = 1_000_000;
pub const MAX_STREAM_HOURS: u32 = 1_000_000;
pub const MAX_CONCURRENT_STREAMS: u32 = 16;

/// `^[a-z][a-z0-9-]{1,31}$`, and never the reserved free plan.
pub fn valid_plan_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (2..=32).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        && id != crate::billing::FREE_PLAN_ID
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanInput {
    pub price_cents: u32,
    pub stream_hours_month: u32,
    pub max_concurrent_streams: u32,
    pub hidden: bool,
    pub enabled: bool,
}

impl PlanInput {
    pub fn in_range(&self) -> bool {
        self.price_cents <= MAX_PRICE_CENTS
            && self.stream_hours_month <= MAX_STREAM_HOURS
            && (1..=MAX_CONCURRENT_STREAMS).contains(&self.max_concurrent_streams)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerPlan {
    pub id: String,
    pub price_cents: u32,
    pub stream_hours_month: u32,
    pub max_concurrent_streams: u32,
    pub hidden: bool,
    pub enabled: bool,
    pub members: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerAssignment {
    pub user_id: String,
    pub email: String,
    pub plan_id: String,
    pub price_cents: u32,
    pub assigned_at: i64,
    pub ends_at: Option<i64>,
    pub active: bool,
    pub stream_seconds_month: u64,
    pub requests_month: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnerPlans {
    pub plans: Vec<OwnerPlan>,
    pub assignments: Vec<OwnerAssignment>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PlanOutcome {
    Saved(OwnerPlan),
    ActorNotAdmin,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AssignOutcome {
    Assigned(OwnerAssignment),
    MemberMissing,
    /// Unknown, free or disabled.
    PlanNotAssignable,
    ActorNotAdmin,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EndOutcome {
    Ended(OwnerAssignment),
    NoAssignment,
    ActorNotAdmin,
}

const PLAN_SQL: &str =
    "SELECT p.id, p.price_cents, p.stream_hours_month, p.max_concurrent_streams, \
       p.hidden, p.enabled, \
       (SELECT count(*) FROM plan_assignments a WHERE a.plan_id = p.id \
          AND (a.ends_at IS NULL OR a.ends_at > $1)) AS members \
     FROM plans p WHERE p.id <> 'free' AND ($2::text IS NULL OR p.id = $2) \
     ORDER BY p.price_cents ASC, p.id ASC";

const ASSIGNMENT_SQL: &str = "SELECT a.user_id, u.email, a.plan_id, a.price_cents, a.assigned_at, \
       a.ends_at, (a.ends_at IS NULL OR a.ends_at > $1) AS active, \
       (SELECT COALESCE(SUM(l.stream_seconds), 0)::BIGINT FROM stream_play_ledger l \
          WHERE l.user_id = a.user_id AND l.period_month = $2) AS stream_seconds_month, \
       (SELECT count(*) FROM track_request_supporters s \
          WHERE s.user_id = a.user_id AND s.requested_at >= $3 AND s.requested_at < $4) \
          AS requests_month \
     FROM plan_assignments a JOIN users u ON u.id = a.user_id \
     WHERE ($5::text IS NULL OR a.user_id = $5) \
     ORDER BY a.assigned_at DESC, a.user_id ASC LIMIT $6";

fn plan_of(row: &tokio_postgres::Row) -> Result<OwnerPlan, StoreError> {
    let narrow = |name: &str| -> Result<u32, StoreError> {
        u32::try_from(get::<i32>(row, name)?).map_err(|_| StoreError)
    };
    Ok(OwnerPlan {
        id: get(row, "id")?,
        price_cents: narrow("price_cents")?,
        stream_hours_month: narrow("stream_hours_month")?,
        max_concurrent_streams: narrow("max_concurrent_streams")?,
        hidden: get(row, "hidden")?,
        enabled: get(row, "enabled")?,
        members: u64_of(get(row, "members")?)?,
    })
}

fn assignment_of(row: &tokio_postgres::Row) -> Result<OwnerAssignment, StoreError> {
    Ok(OwnerAssignment {
        user_id: get(row, "user_id")?,
        email: get(row, "email")?,
        plan_id: get(row, "plan_id")?,
        price_cents: u32::try_from(get::<i32>(row, "price_cents")?).map_err(|_| StoreError)?,
        assigned_at: get(row, "assigned_at")?,
        ends_at: get(row, "ends_at")?,
        active: get(row, "active")?,
        stream_seconds_month: u64_of(get(row, "stream_seconds_month")?)?,
        requests_month: u64_of(get(row, "requests_month")?)?,
    })
}

async fn plans_on(
    client: &impl PgQuery,
    now: u64,
    only: Option<&str>,
) -> Result<Vec<OwnerPlan>, StoreError> {
    let rows = client
        .query_typed(
            PLAN_SQL,
            &[(&i64_of(now)?, Type::INT8), (&only, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    rows.iter().map(plan_of).collect()
}

async fn assignments_on(
    client: &impl PgQuery,
    now: u64,
    only: Option<&str>,
    limit: i64,
) -> Result<Vec<OwnerAssignment>, StoreError> {
    let (start, end) = month_window(now);
    let month = crate::ledger::period_month_for_timestamp(now);
    let rows = client
        .query_typed(
            ASSIGNMENT_SQL,
            &[
                (&i64_of(now)?, Type::INT8),
                (&month, Type::TEXT),
                (&i64_of(start)?, Type::INT8),
                (&i64_of(end)?, Type::INT8),
                (&only, Type::TEXT),
                (&limit, Type::INT8),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    rows.iter().map(assignment_of).collect()
}

pub async fn owner_plans_on(client: &impl PgQuery, now: u64) -> Result<OwnerPlans, StoreError> {
    Ok(OwnerPlans {
        plans: plans_on(client, now, None).await?,
        assignments: assignments_on(client, now, None, MAX_LISTED_ASSIGNMENTS).await?,
    })
}

pub async fn put_plan_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    plan_id: &str,
    input: PlanInput,
    source_ip: &str,
    now: u64,
) -> Result<PlanOutcome, StoreError> {
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    if !actor_is_admin(&tx, actor_user_id).await? {
        return Ok(PlanOutcome::ActorNotAdmin);
    }
    let previous = plans_on(&tx, now, Some(plan_id)).await?.pop();
    let (price, hours, concurrent) = (
        i32::try_from(input.price_cents).map_err(|_| StoreError)?,
        i32::try_from(input.stream_hours_month).map_err(|_| StoreError)?,
        i32::try_from(input.max_concurrent_streams).map_err(|_| StoreError)?,
    );
    tx.execute_typed(
        "INSERT INTO plans (id, price_cents, stream_hours_month, max_concurrent_streams, hidden, enabled) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (id) DO UPDATE SET price_cents = EXCLUDED.price_cents, \
           stream_hours_month = EXCLUDED.stream_hours_month, \
           max_concurrent_streams = EXCLUDED.max_concurrent_streams, \
           hidden = EXCLUDED.hidden, enabled = EXCLUDED.enabled",
        &[
            (&plan_id, Type::TEXT),
            (&price, Type::INT4),
            (&hours, Type::INT4),
            (&concurrent, Type::INT4),
            (&input.hidden, Type::BOOL),
            (&input.enabled, Type::BOOL),
        ],
    )
    .await
    .map_err(|_| StoreError)?;
    let saved = plans_on(&tx, now, Some(plan_id))
        .await?
        .pop()
        .ok_or(StoreError)?;
    audit(
        &tx,
        actor_user_id,
        PLAN_CHANGED_AUDIT_ACTION,
        source_ip,
        now,
        serde_json::json!({"plan_id": plan_id, "old": previous, "new": saved}),
    )
    .await?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(PlanOutcome::Saved(saved))
}

#[allow(clippy::too_many_arguments)]
pub async fn assign_plan_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    email: &str,
    plan_id: &str,
    ends_at: Option<i64>,
    source_ip: &str,
    now: u64,
) -> Result<AssignOutcome, StoreError> {
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    if !actor_is_admin(&tx, actor_user_id).await? {
        return Ok(AssignOutcome::ActorNotAdmin);
    }
    let member = tx
        .query_typed_opt(
            "SELECT id FROM users WHERE email = $1 AND deleting_at IS NULL FOR SHARE",
            &[(&email, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    let Some(member) = member else {
        return Ok(AssignOutcome::MemberMissing);
    };
    let user_id: String = get(&member, "id")?;
    // Share-lock the plan so a concurrent price edit cannot slip between the
    // price read and the snapshot below.
    let plan = tx
        .query_typed_opt(
            "SELECT price_cents FROM plans WHERE id = $1 AND id <> 'free' AND enabled FOR SHARE",
            &[(&plan_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    let Some(plan) = plan else {
        return Ok(AssignOutcome::PlanNotAssignable);
    };
    let price: i32 = get(&plan, "price_cents")?;
    tx.execute_typed(
        "INSERT INTO plan_assignments (user_id, plan_id, price_cents, assigned_by, assigned_at, ends_at) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (user_id) DO UPDATE SET plan_id = EXCLUDED.plan_id, \
           price_cents = EXCLUDED.price_cents, assigned_by = EXCLUDED.assigned_by, \
           assigned_at = EXCLUDED.assigned_at, ends_at = EXCLUDED.ends_at",
        &[
            (&user_id, Type::TEXT),
            (&plan_id, Type::TEXT),
            (&price, Type::INT4),
            (&actor_user_id, Type::TEXT),
            (&i64_of(now)?, Type::INT8),
            (&ends_at, Type::INT8),
        ],
    )
    .await
    .map_err(|_| StoreError)?;
    let saved = assignments_on(&tx, now, Some(&user_id), 1)
        .await?
        .pop()
        .ok_or(StoreError)?;
    audit(
        &tx,
        actor_user_id,
        ASSIGNMENT_CHANGED_AUDIT_ACTION,
        source_ip,
        now,
        serde_json::json!({
            "subject_user_id": user_id, "plan_id": plan_id,
            "price_cents": price, "ends_at": ends_at,
        }),
    )
    .await?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(AssignOutcome::Assigned(saved))
}

pub async fn end_assignment_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    user_id: &str,
    source_ip: &str,
    now: u64,
) -> Result<EndOutcome, StoreError> {
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    if !actor_is_admin(&tx, actor_user_id).await? {
        return Ok(EndOutcome::ActorNotAdmin);
    }
    let current = tx
        .query_typed_opt(
            "SELECT ends_at FROM plan_assignments WHERE user_id = $1 FOR UPDATE",
            &[(&user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    let Some(current) = current else {
        return Ok(EndOutcome::NoAssignment);
    };
    let at = i64_of(now)?;
    let ends_at: Option<i64> = get(&current, "ends_at")?;
    if ends_at.is_none_or(|ends| ends > at) {
        tx.execute_typed(
            "UPDATE plan_assignments SET ends_at = $2 WHERE user_id = $1",
            &[(&user_id, Type::TEXT), (&at, Type::INT8)],
        )
        .await
        .map_err(|_| StoreError)?;
        audit(
            &tx,
            actor_user_id,
            ASSIGNMENT_ENDED_AUDIT_ACTION,
            source_ip,
            now,
            serde_json::json!({"subject_user_id": user_id, "old_ends_at": ends_at}),
        )
        .await?;
    }
    let ended = assignments_on(&tx, now, Some(user_id), 1)
        .await?
        .pop()
        .ok_or(StoreError)?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(EndOutcome::Ended(ended))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_ids_follow_the_owner_pattern_and_never_free() {
        for ok in ["vip", "tester", "a1", "friends-and-family", &"a".repeat(32)] {
            assert!(valid_plan_id(ok), "{ok}");
        }
        for bad in [
            "",
            "a",
            "free",
            "Vip",
            "1vip",
            "-vip",
            "vip_x",
            "vip ",
            "vip/x",
            "é1",
            &"a".repeat(33),
        ] {
            assert!(!valid_plan_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn plan_limits_are_range_checked() {
        let base = PlanInput {
            price_cents: 0,
            stream_hours_month: 0,
            max_concurrent_streams: 1,
            hidden: true,
            enabled: true,
        };
        assert!(base.in_range());
        let edge = PlanInput {
            price_cents: MAX_PRICE_CENTS,
            stream_hours_month: MAX_STREAM_HOURS,
            max_concurrent_streams: MAX_CONCURRENT_STREAMS,
            ..base
        };
        assert!(edge.in_range());
        for bad in [
            PlanInput {
                price_cents: MAX_PRICE_CENTS + 1,
                ..base
            },
            PlanInput {
                stream_hours_month: MAX_STREAM_HOURS + 1,
                ..base
            },
            PlanInput {
                max_concurrent_streams: 0,
                ..base
            },
            PlanInput {
                max_concurrent_streams: MAX_CONCURRENT_STREAMS + 1,
                ..base
            },
        ] {
            assert!(!bad.in_range());
        }
    }
}
