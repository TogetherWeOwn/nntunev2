use super::*;
use crate::owner_plans::{self as plans, AssignOutcome, EndOutcome, PlanInput, PlanOutcome};

pub(super) const LIST_PATH: &str = "/v1/admin/plans";
pub(super) const ITEM_PREFIX: &str = "/v1/admin/plans/";
pub(super) const ASSIGN_PATH: &str = "/v1/admin/members/plan";
pub(super) const END_PATH: &str = "/v1/admin/members/plan/end";

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PlanBody {
    price_cents: u32,
    stream_hours_month: u32,
    max_concurrent_streams: u32,
    hidden: bool,
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AssignBody {
    email: String,
    plan_id: String,
    ends_at: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct EndBody {
    user_id: String,
}

fn object_body<T: for<'de> Deserialize<'de>>(req: &Request) -> Option<T> {
    if req.body.iter().copied().find(|b| !b.is_ascii_whitespace()) != Some(b'{') {
        return None;
    }
    parse_body::<T>(req)
}

async fn authenticate_owner<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    mutation: bool,
) -> Result<SessionClaims, Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let owner = ctx
        .cfg
        .track_requests_owner
        .as_deref()
        .ok_or_else(not_found)?;
    let claims = ctx.authenticate_admin(req, mutation).await?;
    if claims.user_id != owner {
        return Err(not_found());
    }
    Ok(claims)
}

pub(super) async fn list<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    if let Err(resp) = authenticate_owner(ctx, req, false).await {
        return resp;
    }
    match ctx.store.owner_plans(ctx.now).await {
        Ok(read) => json_response(200, serde_json::json!(read)),
        Err(_) => internal(),
    }
}

pub(super) async fn put_plan<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let claims = match authenticate_owner(ctx, req, true).await {
        Ok(claims) => claims,
        Err(resp) => return resp,
    };
    let Some(plan_id) = req
        .path
        .strip_prefix(ITEM_PREFIX)
        .filter(|id| !id.contains('/'))
    else {
        return not_found();
    };
    let Some(body) = object_body::<PlanBody>(req) else {
        return validation_failed("invalid request");
    };
    if !plans::valid_plan_id(plan_id) {
        return validation_failed("plan id must be 2 to 32 lowercase letters, digits or hyphens, starting with a letter, and not free");
    }
    let input = PlanInput {
        price_cents: body.price_cents,
        stream_hours_month: body.stream_hours_month,
        max_concurrent_streams: body.max_concurrent_streams,
        hidden: body.hidden,
        enabled: body.enabled,
    };
    if !input.in_range() {
        return validation_failed("plan limits out of range");
    }
    match ctx
        .store
        .owner_put_plan(&claims.user_id, plan_id, input, &ctx.source_ip, ctx.now)
        .await
    {
        Ok(PlanOutcome::Saved(plan)) => json_response(200, serde_json::json!(plan)),
        Ok(PlanOutcome::ActorNotAdmin) => not_found(),
        Err(_) => internal(),
    }
}

pub(super) async fn assign<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let claims = match authenticate_owner(ctx, req, true).await {
        Ok(claims) => claims,
        Err(resp) => return resp,
    };
    let Some(body) = object_body::<AssignBody>(req) else {
        return validation_failed("invalid request");
    };
    let Some(email) = normalize_email(&body.email) else {
        return validation_failed("invalid request");
    };
    let now = i64::try_from(ctx.now).unwrap_or(i64::MAX);
    if body.ends_at.is_some_and(|ends_at| ends_at <= now) {
        return validation_failed("endsAt must be in the future");
    }
    match ctx
        .store
        .owner_assign_plan(
            &claims.user_id,
            &email,
            &body.plan_id,
            body.ends_at,
            &ctx.source_ip,
            ctx.now,
        )
        .await
    {
        Ok(AssignOutcome::Assigned(assignment)) => {
            json_response(200, serde_json::json!(assignment))
        }
        Ok(AssignOutcome::MemberMissing | AssignOutcome::ActorNotAdmin) => not_found(),
        Ok(AssignOutcome::PlanNotAssignable) => {
            validation_failed("plan must be an enabled plan other than free")
        }
        Err(_) => internal(),
    }
}

pub(super) async fn end<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let claims = match authenticate_owner(ctx, req, true).await {
        Ok(claims) => claims,
        Err(resp) => return resp,
    };
    let Some(body) = object_body::<EndBody>(req) else {
        return validation_failed("invalid request");
    };
    match ctx
        .store
        .owner_end_assignment(&claims.user_id, &body.user_id, &ctx.source_ip, ctx.now)
        .await
    {
        Ok(EndOutcome::Ended(assignment)) => json_response(200, serde_json::json!(assignment)),
        Ok(EndOutcome::NoAssignment | EndOutcome::ActorNotAdmin) => not_found(),
        Err(_) => internal(),
    }
}
