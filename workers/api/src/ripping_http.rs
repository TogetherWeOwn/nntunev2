//! `GET /v1/admin/ripping-suspects`: the log-only detector's findings. It
//! reads only; no route here changes an account.

use super::*;

pub(super) const ADMIN_PATH: &str = "/v1/admin/ripping-suspects";

/// The setting, the window, and the members whose last week of plays shows a
/// pattern, each with the patterns named.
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
    let overview = match ctx
        .store
        .ripping_overview(ctx.now.saturating_mul(1000))
        .await
    {
        Ok(overview) => overview,
        Err(_) => return internal(),
    };
    match serde_json::to_string(&overview) {
        Ok(body) => serialized_json_response(200, body),
        Err(_) => internal(),
    }
}
