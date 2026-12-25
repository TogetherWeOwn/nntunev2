//! How many devices each plan may play on at once. The owner edits it here, and the next start reads it.

use serde::Serialize;
use tokio_postgres::types::Type;

use crate::handlers::StoreError;
use crate::plan_limits::PlanId;
use crate::postgres::{PgConnect, PgQuery};
use crate::track_requests::{actor_is_admin, audit};

/// Extra lease slots are numbered 1 to 63, and a service account's own limit ends there too.
pub const MAX_STREAMS: u32 = 63;

pub const CHANGED_AUDIT_ACTION: &str = "plan.max_concurrent_streams_changed";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanStreams {
    pub plan_id: String,
    pub max_concurrent_streams: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetOutcome {
    Applied {
        previous: u32,
    },
    /// The limit is no longer the one the owner was looking at.
    Stale,
    PlanMissing,
    ActorNotAdmin,
}

fn streams(row: &tokio_postgres::Row) -> Result<u32, StoreError> {
    let streams: i32 = row
        .try_get("max_concurrent_streams")
        .map_err(|_| StoreError)?;
    u32::try_from(streams).map_err(|_| StoreError)
}

/// Every plan that can play. `None` when the actor is no admin any more.
pub async fn list_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
) -> Result<Option<Vec<PlanStreams>>, StoreError> {
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    if !actor_is_admin(&tx, actor_user_id).await? {
        return Ok(None);
    }
    let rows = tx
        .query_typed(
            "SELECT id, max_concurrent_streams FROM plans WHERE id <> $1 \
             ORDER BY price_cents ASC, id ASC",
            &[(&PlanId::Free.as_str(), Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    let plans = rows
        .iter()
        .map(|row| {
            Ok(PlanStreams {
                plan_id: row.try_get("id").map_err(|_| StoreError)?,
                max_concurrent_streams: streams(row)?,
            })
        })
        .collect::<Result<_, StoreError>>()?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(Some(plans))
}

pub async fn set_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    plan_id: &str,
    expected: u32,
    max_concurrent_streams: u32,
    source_ip: &str,
    now: u64,
) -> Result<SetOutcome, StoreError> {
    let wanted = i32::try_from(max_concurrent_streams).map_err(|_| StoreError)?;
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    if !actor_is_admin(&tx, actor_user_id).await? {
        return Ok(SetOutcome::ActorNotAdmin);
    }
    let Some(row) = tx
        .query_typed_opt(
            "SELECT max_concurrent_streams FROM plans WHERE id = $1 FOR NO KEY UPDATE",
            &[(&plan_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?
    else {
        return Ok(SetOutcome::PlanMissing);
    };
    let previous = streams(&row)?;
    if previous != expected {
        return Ok(SetOutcome::Stale);
    }
    if previous == max_concurrent_streams {
        return Ok(SetOutcome::Applied { previous });
    }
    tx.execute_typed(
        "UPDATE plans SET max_concurrent_streams = $2 WHERE id = $1",
        &[(&plan_id, Type::TEXT), (&wanted, Type::INT4)],
    )
    .await
    .map_err(|_| StoreError)?;
    audit(
        &tx,
        actor_user_id,
        CHANGED_AUDIT_ACTION,
        source_ip,
        now,
        serde_json::json!({
            "plan_id": plan_id, "old": previous, "new": max_concurrent_streams,
        }),
    )
    .await?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(SetOutcome::Applied { previous })
}
