//! `POST /v1/me/export`: the member's data as a ZIP (format v1,
//! `docs/account-export-format.md`). Cookie session only, exact Origin.
//! The Worker entry turns the archive into the binary response.

use super::*;

pub(crate) const PATH: &str = crate::native_rest::MEMBER_EXPORT_PATH;
const EXPORTS_PER_HOUR: u64 = 3;
const WINDOW_SECS: u64 = 3600;

pub(crate) struct Archive {
    pub bytes: Vec<u8>,
    pub filename: String,
}

pub(crate) async fn build<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
) -> Result<Archive, Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let (claims, _) = preference_authenticate(ctx, req, true).await?;
    match ctx
        .store
        .reserve_rate_limit(
            &claims.user_id,
            "account.export",
            EXPORTS_PER_HOUR,
            ctx.now,
            WINDOW_SECS,
        )
        .await
    {
        Ok(true) => {}
        Ok(false) => return Err(throttled(WINDOW_SECS)),
        Err(_) => return Err(unavailable()),
    }
    let data = match ctx.store.account_export_data(&claims.user_id).await {
        Ok(Some(data)) => data,
        Ok(None) => return Err(not_found()),
        Err(_) => return Err(unavailable()),
    };
    let Ok(bytes) = crate::export_archive::build(&data, ctx.now) else {
        let error = crate::api_error::ApiError::payload_too_large("account export is too large");
        return Err(Response {
            status: error.status,
            body: error.body_json(),
            set_cookie: None,
            retry_after: None,
            extra_headers: Vec::new(),
        });
    };
    Ok(Archive {
        bytes,
        filename: format!(
            "nntune-data-{}.zip",
            crate::export_archive::utc_date(ctx.now)
        ),
    })
}
