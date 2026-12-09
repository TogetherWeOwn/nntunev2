//! Per-member approval for API-key playback (migration 0101).
//!
//! While the `api_playback_approval_required` setting is on, a member's
//! `stream:read` key may start a play only when an admin approved that member.
//! A service account is never gated. Heartbeat and end are never gated, so a
//! play in flight finishes.

use serde::Serialize;
use tokio_postgres::types::Type;

use crate::admin::SettingKey;
use crate::handlers::{AdminWriteOutcome, StoreError};
use crate::postgres::{PgConnect, PgQuery};

/// Most holders one overview lists; the totals still count every holder.
const LIST_LIMIT: i64 = 200;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Holder {
    pub user_id: String,
    pub approved: bool,
    pub last_used_at: Option<u64>,
    pub keys: u64,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Overview {
    pub switch: bool,
    pub holders: Vec<Holder>,
    pub approved_total: u64,
    pub holders_total: u64,
    pub would_lose_total: u64,
}

fn count(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| StoreError)
}

/// Whether `user_id` may start a play with an API key now: always while the
/// switch is off, and for a service account or an approved member while on.
/// One query, and the CASE keeps the lookups off the path while it is off.
pub(crate) async fn allowed_on(client: &impl PgQuery, user_id: &str) -> Result<bool, StoreError> {
    let key = SettingKey::ApiPlaybackApprovalRequired.as_str();
    let row = client
        .query_typed_one(
            "SELECT CASE WHEN COALESCE((SELECT value = '1' FROM public.app_settings WHERE key = $2), false)
                    THEN EXISTS (SELECT 1 FROM public.service_accounts WHERE user_id = $1)
                      OR EXISTS (SELECT 1 FROM public.api_playback_approvals WHERE user_id = $1)
                    ELSE true END",
            &[(&user_id, Type::TEXT), (&key, Type::TEXT)],
        )
        .await?;
    Ok(row.try_get::<_, bool>(0)?)
}

/// The switch, the members whose keys the switch would gate, and the approved
/// members, at `now`. A holder is a non-service member with an active
/// `stream:read` key, or any approved member. No key material is read.
pub(crate) async fn overview_on(client: &impl PgQuery, now: u64) -> Result<Overview, StoreError> {
    let key = SettingKey::ApiPlaybackApprovalRequired.as_str();
    let now = i64::try_from(now).map_err(|_| StoreError)?;
    let rows = client
        .query_typed(
            r#"WITH keys AS (
                   SELECT c.user_id, count(*) AS keys, max(c.last_used_at) AS last_used_at
                   FROM public.native_rest_credentials c
                   WHERE 'stream:read' = ANY (c.scopes) AND c.revoked_at IS NULL AND c.expires_at > $1
                     AND NOT EXISTS (SELECT 1 FROM public.service_accounts s WHERE s.user_id = c.user_id)
                   GROUP BY c.user_id
               ), holders AS (
                   SELECT COALESCE(k.user_id, a.user_id) AS user_id, COALESCE(k.keys, 0) AS keys,
                          k.last_used_at, a.user_id IS NOT NULL AS approved
                   FROM keys k FULL JOIN public.api_playback_approvals a ON a.user_id = k.user_id
               ), totals AS (
                   SELECT count(*) AS holders_total,
                          count(*) FILTER (WHERE approved) AS approved_total,
                          count(*) FILTER (WHERE NOT approved) AS would_lose_total
                   FROM holders
               )
               SELECT COALESCE((SELECT value = '1' FROM public.app_settings WHERE key = $2), false) AS switch,
                      t.holders_total, t.approved_total, t.would_lose_total,
                      h.user_id, h.keys, h.last_used_at, h.approved
               FROM totals t
               LEFT JOIN (SELECT * FROM holders
                          ORDER BY approved, last_used_at DESC NULLS LAST, user_id COLLATE "C"
                          LIMIT $3) h ON TRUE
               ORDER BY h.approved, h.last_used_at DESC NULLS LAST, h.user_id COLLATE "C""#,
            &[
                (&now, Type::INT8),
                (&key, Type::TEXT),
                (&LIST_LIMIT, Type::INT8),
            ],
        )
        .await?;
    let first = rows.first().ok_or(StoreError)?;
    let mut holders = Vec::with_capacity(rows.len());
    for row in &rows {
        // The totals row has no holder when nothing is listed.
        let Some(user_id) = row.try_get::<_, Option<String>>("user_id")? else {
            continue;
        };
        holders.push(Holder {
            user_id,
            approved: row.try_get("approved")?,
            last_used_at: row
                .try_get::<_, Option<i64>>("last_used_at")?
                .map(count)
                .transpose()?,
            keys: count(row.try_get("keys")?)?,
        });
    }
    Ok(Overview {
        switch: first.try_get("switch")?,
        holders,
        approved_total: count(first.try_get("approved_total")?)?,
        holders_total: count(first.try_get("holders_total")?)?,
        would_lose_total: count(first.try_get("would_lose_total")?)?,
    })
}

/// Approve or revoke one member in one transaction, like the role and
/// settings writes: serialize admin writes, re-read the actor's role, fence
/// a missing or deleting subject, then write and audit. Asking for the state
/// the member already has writes and audits nothing.
pub(crate) async fn set_approval_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    subject_user_id: &str,
    approved: bool,
    source_ip: &str,
    now: u64,
) -> Result<AdminWriteOutcome, StoreError> {
    let at = i64::try_from(now).map_err(|_| StoreError)?;
    let transaction = client.transaction().await.map_err(|_| StoreError)?;
    transaction
        .query_typed(
            "SELECT pg_advisory_xact_lock(hashtext('admin_writes'))",
            &[],
        )
        .await?;
    let actor = transaction
        .query_typed(
            "SELECT role FROM users WHERE id = $1 FOR UPDATE",
            &[(&actor_user_id, Type::TEXT)],
        )
        .await?;
    let actor_role = actor
        .first()
        .map(|row| row.try_get::<_, String>("role"))
        .transpose()?;
    if !crate::admin::is_admin_role(actor_role.as_deref()) {
        return Ok(AdminWriteOutcome::ActorNotAdmin);
    }
    let subject = transaction
        .query_typed(
            "SELECT deleting_at IS NOT NULL AS deleting FROM users WHERE id = $1 FOR UPDATE",
            &[(&subject_user_id, Type::TEXT)],
        )
        .await?;
    let Some(row) = subject.first() else {
        return Ok(AdminWriteOutcome::SubjectMissing);
    };
    if row.try_get::<_, bool>("deleting")? {
        return Ok(AdminWriteOutcome::AccountDeleting);
    }
    let (changed, action) = if approved {
        let inserted = transaction
            .query_typed(
                "INSERT INTO public.api_playback_approvals (user_id, approved_by, approved_at)
                 VALUES ($1, $2, $3) ON CONFLICT (user_id) DO NOTHING RETURNING user_id",
                &[
                    (&subject_user_id, Type::TEXT),
                    (&actor_user_id, Type::TEXT),
                    (&at, Type::INT8),
                ],
            )
            .await?;
        (inserted, crate::admin::API_PLAYBACK_APPROVED_AUDIT_ACTION)
    } else {
        let deleted = transaction
            .query_typed(
                "DELETE FROM public.api_playback_approvals WHERE user_id = $1 RETURNING user_id",
                &[(&subject_user_id, Type::TEXT)],
            )
            .await?;
        (deleted, crate::admin::API_PLAYBACK_REVOKED_AUDIT_ACTION)
    };
    if !changed.is_empty() {
        transaction
            .query_typed(
                "INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id)
                 VALUES ($1, $2, TRUE, $3, $4, $5)",
                &[
                    (&actor_user_id, Type::TEXT),
                    (&action, Type::TEXT),
                    (
                        &crate::vault::sanitize_source_ip(Some(source_ip)),
                        Type::TEXT,
                    ),
                    (&at, Type::INT8),
                    (&subject_user_id, Type::TEXT),
                ],
            )
            .await?;
    }
    transaction.commit().await.map_err(|_| StoreError)?;
    Ok(AdminWriteOutcome::Applied(None))
}
