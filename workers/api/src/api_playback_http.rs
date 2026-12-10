//! HTTP surface for per-member API-key playback approval
//! (`crate::api_playback`). The gate runs on `POST /v1/plays` with a member
//! API key; the admin routes reuse `authenticate_admin`, so the admin
//! namespace stays non-enumerable.

use super::*;

pub(super) const ADMIN_PATH: &str = "/v1/admin/api-playback";
pub(super) const ADMIN_ITEM_PREFIX: &str = "/v1/admin/api-playback/";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalBody {
    approved: bool,
}

/// The refusal for an API-key play start the switch does not allow, or
/// `None` to go on. Heartbeat and end never come here. A renewal naming a
/// play (`play_id`) goes on too: it can only extend that live play, and a
/// long track needs one to finish. A store error fails closed, whatever the
/// switch says, because the switch is read in the same query.
pub(super) async fn refusal<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    user_id: &str,
) -> Option<Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    if parse_body::<PlayIssueBody>(req).is_some_and(|body| body.play_id.is_some()) {
        return None;
    }
    match ctx.store.api_playback_allowed(user_id).await {
        Ok(true) => None,
        Ok(false) => {
            let error = crate::api_error::ApiError::api_playback_not_approved(
                "API playback needs approval for this account",
            );
            Some(json_response(error.status, serde_json::json!(error)))
        }
        Err(_) => Some(unavailable()),
    }
}

/// `GET /v1/admin/api-playback` — the switch, the members it would gate and
/// the approved members.
pub(super) async fn overview<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    if let Err(resp) = ctx.authenticate_admin(req, false).await {
        return resp;
    }
    let overview = match ctx.store.api_playback_overview(ctx.now).await {
        Ok(overview) => overview,
        Err(_) => return internal(),
    };
    match serde_json::to_string(&overview) {
        Ok(body) => serialized_json_response(200, body),
        Err(_) => internal(),
    }
}

/// `PUT /v1/admin/api-playback/{user_id}` `{"approved": bool}` — approve or
/// revoke one member. Idempotent. An unknown member is 422, not 404, because
/// the admin pages read 404 as a lost session.
pub(super) async fn approve<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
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
    let Some(subject) = req
        .path
        .strip_prefix(ADMIN_ITEM_PREFIX)
        .filter(|id| crate::ledger::is_valid_key_field(id, crate::ledger::MAX_USER_ID_LEN))
    else {
        return not_found();
    };
    let Some(body) = parse_body::<ApprovalBody>(req) else {
        return validation_failed("invalid request");
    };
    match ctx
        .store
        .admin_set_api_playback_approval(
            &claims.user_id,
            subject,
            body.approved,
            &ctx.source_ip,
            ctx.now,
        )
        .await
    {
        Ok(AdminWriteOutcome::Applied(_)) => json_response(
            200,
            serde_json::json!({"user_id": subject, "approved": body.approved}),
        ),
        Ok(AdminWriteOutcome::ActorNotAdmin) => not_found(),
        Ok(AdminWriteOutcome::SubjectMissing) => validation_failed("no member has that id"),
        Ok(AdminWriteOutcome::AccountDeleting) => account_deleting_response(),
        Err(_) => internal(),
    }
}
