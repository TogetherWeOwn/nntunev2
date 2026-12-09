//! `GET` and `PUT /v1/me/settings`: the member's saved choices. Cookie session
//! only. A member who never saved anything reads every default.

use super::*;

pub(super) const PATH: &str = crate::native_rest::MEMBER_SETTINGS_PATH;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    show_unavailable: bool,
}

fn answer(show_unavailable: bool) -> Response {
    json_response(
        200,
        serde_json::json!({"show_unavailable": show_unavailable}),
    )
}

pub(super) async fn get<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let (claims, _) = match preference_authenticate(ctx, req, false).await {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    match ctx.store.show_unavailable(&claims.user_id).await {
        Ok(show) => answer(show),
        Err(_) => unavailable(),
    }
}

pub(super) async fn put<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let (claims, _) = match preference_authenticate(ctx, req, true).await {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    // Serde structs also accept positional arrays without this object check.
    if req.body.iter().copied().find(|b| !b.is_ascii_whitespace()) != Some(b'{') {
        return validation_failed("invalid settings");
    }
    let Some(body) = parse_body::<Body>(req) else {
        return validation_failed("invalid settings");
    };
    match ctx
        .store
        .put_show_unavailable(&claims.user_id, body.show_unavailable, ctx.now)
        .await
    {
        Ok(()) => answer(body.show_unavailable),
        Err(_) => unavailable(),
    }
}
