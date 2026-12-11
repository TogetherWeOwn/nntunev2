use super::*;
use crate::member_devices::{Command, Sync, SyncOutcome};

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
