//! `GET`, `PUT` and `DELETE /v1/me/taste-exclusions`: tracks and playlists a
//! member keeps out of their taste profile. Cookie session only. An exclusion
//! never deletes history. Anything that builds a taste profile must skip these
//! rows and honour `tailored_recommendations`; today that is the Daylist
//! (`play_counts::history` skips the rows, `daylist::get` the flag).

use super::*;
use crate::preference_rows::{ExclusionKind, ExclusionRow};

pub(super) const PATH: &str = crate::native_rest::MEMBER_TASTE_EXCLUSIONS_PATH;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    kind: String,
    target_id: String,
}

fn parse(req: &Request) -> Option<(ExclusionKind, String)> {
    // Serde structs also accept positional arrays without this object check.
    if req.body.iter().copied().find(|b| !b.is_ascii_whitespace()) != Some(b'{') {
        return None;
    }
    let body: Body = serde_json::from_slice(&req.body).ok()?;
    let kind = ExclusionKind::parse(&body.kind)?;
    let length = body.target_id.chars().count();
    ((1..=512).contains(&length) && !body.target_id.chars().any(char::is_control))
        .then_some((kind, body.target_id))
}

fn row_json(row: &ExclusionRow) -> serde_json::Value {
    serde_json::json!({"kind": row.kind, "target_id": row.target_id, "created_at": row.created_at})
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
    match ctx.store.taste_exclusions_list(&claims.user_id).await {
        Ok(rows) => json_response(
            200,
            serde_json::json!({"items": rows.iter().map(row_json).collect::<Vec<_>>()}),
        ),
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
    let Some((kind, target_id)) = parse(req) else {
        return validation_failed("invalid taste exclusion");
    };
    match ctx
        .store
        .taste_exclusion_put(&claims.user_id, kind, &target_id, ctx.now)
        .await
    {
        Ok(Some(row)) => json_response(200, row_json(&row)),
        Ok(None) => validation_failed("too many taste exclusions"),
        Err(_) => unavailable(),
    }
}

pub(super) async fn delete<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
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
    let Some((kind, target_id)) = parse(req) else {
        return validation_failed("invalid taste exclusion");
    };
    match ctx
        .store
        .taste_exclusion_delete(&claims.user_id, kind, &target_id)
        .await
    {
        Ok(cleared) => json_response(200, serde_json::json!({"cleared": cleared})),
        Err(_) => unavailable(),
    }
}
