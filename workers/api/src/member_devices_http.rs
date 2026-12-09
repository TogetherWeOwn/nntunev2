//! `POST /v1/me/devices/sync`, `POST /v1/me/devices/{id}/commands` and
//! `DELETE /v1/me/devices/{id}`: Connect to a device. Cookie session and exact
//! Origin only, scoped to the caller's own account. The model, limits and SQL
//! are in `crate::member_devices`.

use super::*;
use crate::member_devices::{Command, Sync, SyncOutcome};

/// Commands are user taps, so a minute's worth is generous. Sync polls skip the
/// slot store: one slot write per 2 s poll would double the cost of the
/// heartbeat. The upsert floors a known device at 4 syncs a second; a fresh
/// device id is not floored, the same per-account posture as the lease heartbeat.
const COMMANDS_PER_MIN: u64 = 60;
const COMMAND_WINDOW_SECS: u64 = 60;

async fn store_failed<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, user_id: &str) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    match ctx.store.account_deleting(user_id).await {
        Ok(true) => account_deleting_response(),
        _ => unavailable(),
    }
}

pub(super) async fn sync<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    claims: &SessionClaims,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let Some(sync) = Sync::parse(&req.body) else {
        return invalid_request();
    };
    match ctx.store.device_sync(&claims.user_id, &sync).await {
        Ok(SyncOutcome::Synced(reply)) => json_response(
            200,
            serde_json::json!({
                "devices": reply.devices,
                "commands": reply.commands,
                "poll_hint_ms": reply.poll_hint_ms(),
            }),
        ),
        Ok(SyncOutcome::Throttled) => throttled(1),
        Err(_) => store_failed(ctx, &claims.user_id).await,
    }
}

pub(super) async fn command<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    claims: &SessionClaims,
    target: &str,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let Some(command) = Command::parse(&req.body) else {
        return invalid_request();
    };
    match ctx
        .store
        .reserve_rate_limit(
            &claims.user_id,
            "me.devices_command_min",
            COMMANDS_PER_MIN,
            ctx.now,
            COMMAND_WINDOW_SECS,
        )
        .await
    {
        Ok(true) => {}
        Ok(false) => return throttled(COMMAND_WINDOW_SECS),
        Err(_) => return unavailable(),
    }
    match ctx
        .store
        .device_command(&claims.user_id, target, &command)
        .await
    {
        Ok(true) => json_response(202, serde_json::json!({})),
        Ok(false) => not_found(),
        Err(_) => store_failed(ctx, &claims.user_id).await,
    }
}

pub(super) async fn remove<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    claims: &SessionClaims,
    device_id: &str,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    match ctx.store.device_remove(&claims.user_id, device_id).await {
        Ok(()) => serialized_json_response(204, String::new()),
        Err(_) => unavailable(),
    }
}
