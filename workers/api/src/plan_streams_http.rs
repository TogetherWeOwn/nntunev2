use super::*;
use crate::plan_streams::{SetOutcome, MAX_STREAMS};

pub(super) const ADMIN_PATH: &str = "/v1/admin/plan-streams";
pub(super) const ADMIN_ITEM_PREFIX: &str = "/v1/admin/plan-streams/";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetBody {
    max_concurrent_streams: u32,
    expected: u32,
}

pub(super) async fn list<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let claims = match ctx.authenticate_admin(req, false).await {
        Ok(claims) => claims,
        Err(resp) => return resp,
    };
    match ctx.store.admin_plan_streams(&claims.user_id).await {
        Ok(Some(plans)) => json_response(200, serde_json::json!({"plans": plans})),
        Ok(None) => not_found(),
        Err(_) => internal(),
    }
}

pub(super) async fn set<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let claims = match ctx.authenticate_admin(req, true).await {
        Ok(claims) => claims,
        Err(resp) => return resp,
    };
    let Some(plan_id) = req.path.strip_prefix(ADMIN_ITEM_PREFIX).filter(|id| {
        (1..=32).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    }) else {
        return not_found();
    };
    let Some(body) = track_requests_http::object_body::<SetBody>(req) else {
        return validation_failed("invalid request");
    };
    if plan_id == crate::plan_limits::PlanId::Free.as_str() {
        return validation_failed("the free plan cannot play");
    }
    let streams = body.max_concurrent_streams;
    if !(1..=MAX_STREAMS).contains(&streams) {
        return validation_failed("max_concurrent_streams must be 1 to 63");
    }
    match ctx
        .store
        .admin_set_plan_streams(
            &claims.user_id,
            plan_id,
            body.expected,
            streams,
            &ctx.source_ip,
            ctx.now,
        )
        .await
    {
        Ok(SetOutcome::Applied { previous }) => json_response(
            200,
            serde_json::json!({
                "plan_id": plan_id, "max_concurrent_streams": streams, "previous": previous,
            }),
        ),
        Ok(SetOutcome::PlanMissing | SetOutcome::ActorNotAdmin) => not_found(),
        Ok(SetOutcome::Stale) => {
            track_requests_http::coded("conflict", "this plan's limit changed")
        }
        Err(_) => internal(),
    }
}
