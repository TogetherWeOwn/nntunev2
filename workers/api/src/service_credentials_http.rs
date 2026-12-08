use super::track_requests_http::seed_owner;
use super::*;
use crate::native_rest::{Scope, MAX_CREDENTIAL_TTL_SECS};

pub(super) const PATH: &str = "/v1/internal/service-credentials";
pub(super) const REVOKE_PATH: &str = "/v1/internal/service-credentials/revoke";
pub(super) const SUBSONIC_PATH: &str = "/v1/internal/subsonic-credentials";
pub(super) const SUBSONIC_REVOKE_PATH: &str = "/v1/internal/subsonic-credentials/revoke";

/// What a music bot needs: search and browse, stream, and file requests.
const SCOPES: [Scope; 3] = [Scope::LibraryRead, Scope::StreamRead, Scope::RequestsWrite];
const ISSUES_PER_MINUTE: u64 = 6;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IssueBody {
    user_id: String,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RevokeBody {
    user_id: String,
    id: String,
}

fn object_body<T: for<'de> Deserialize<'de>>(req: &Request) -> Option<T> {
    if req.body.iter().copied().find(|b| !b.is_ascii_whitespace()) != Some(b'{') {
        return None;
    }
    parse_body::<T>(req)
}

/// `GET /v1/internal/service-credentials` — each service account with its
/// credentials' routing facts (never a secret), so the operator can pick
/// the account and tell the old key from the new one.
pub(super) async fn list<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    if let Err(resp) = seed_owner(ctx, req).await {
        return resp;
    }
    let Ok(ids) = ctx.store.service_account_ids().await else {
        return internal();
    };
    let mut accounts = Vec::with_capacity(ids.len());
    for user_id in ids {
        let Ok(rows) = ctx.store.native_credentials_for_user(&user_id).await else {
            return internal();
        };
        let credentials: Vec<_> = rows.iter().map(listed_credential).collect();
        accounts.push(serde_json::json!({ "user_id": user_id, "credentials": credentials }));
    }
    json_response(200, serde_json::json!({ "accounts": accounts }))
}

/// `POST /v1/internal/service-credentials` — mint a key for an existing
/// service account with the fixed bot scopes and the longest lifetime. The
/// secret is in this 201 body only.
pub(super) async fn issue<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let owner = match seed_owner(ctx, req).await {
        Ok(owner) => owner,
        Err(resp) => return resp,
    };
    let Some(body) = object_body::<IssueBody>(req) else {
        return validation_failed("invalid request");
    };
    let Some(label) = normalize_credential_label(body.label.as_deref()) else {
        return validation_failed("invalid label");
    };
    match ctx
        .store
        .reserve_member_rate_limit(
            owner,
            "service_credentials.issue",
            ISSUES_PER_MINUTE,
            ctx.now,
            60,
        )
        .await
    {
        Ok(Some(true)) => {}
        Ok(Some(false)) => return throttled(60),
        Ok(None) => return not_found(),
        Err(_) => return internal(),
    }
    match ctx.store.is_service_account(&body.user_id).await {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(_) => return internal(),
    }
    let peppers = ctx.cfg.native_rest_peppers();
    let Some(pepper) = peppers.first() else {
        return internal();
    };
    let Ok(issued) = crate::native_rest::issue_credential(
        &body.user_id,
        &SCOPES,
        MAX_CREDENTIAL_TTL_SECS,
        ctx.now,
        pepper,
    ) else {
        return unavailable();
    };
    let id = issued.record.id.clone();
    let row = NativeCredentialRow {
        record: issued.record,
        label,
        created_from_ip: ctx.source_ip.clone(),
        last_used_at: None,
    };
    if ctx.store.insert_service_credential(&row).await.is_err() {
        return internal();
    }
    ctx.audit(owner, &format!("service_credential_created:{id}"), true)
        .await;
    json_response(
        201,
        serde_json::json!({
            "id": id,
            "user_id": body.user_id,
            "secret": issued.display_once,
            "key_prefix": row.record.key_prefix,
            "scopes": SCOPES.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            "expires_at": row.record.expires_at,
        }),
    )
}

/// `POST /v1/internal/service-credentials/revoke` — revoke one credential
/// of a service account, for retiring the old key once the new one works.
pub(super) async fn revoke<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let owner = match seed_owner(ctx, req).await {
        Ok(owner) => owner,
        Err(resp) => return resp,
    };
    let Some(body) = object_body::<RevokeBody>(req) else {
        return validation_failed("invalid request");
    };
    match ctx.store.is_service_account(&body.user_id).await {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(_) => return internal(),
    }
    match ctx
        .store
        .revoke_native_credential(&body.id, &body.user_id, ctx.now)
        .await
    {
        Ok(true) => {
            ctx.audit(
                owner,
                &format!("service_credential_revoked:{}", body.id),
                true,
            )
            .await;
            json_response(200, serde_json::json!({ "id": body.id, "revoked": true }))
        }
        Ok(false) => not_found(),
        Err(_) => internal(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubsonicIssueBody {
    label: String,
    user_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubsonicRevokeBody {
    id: String,
    user_id: Option<String>,
}

/// The account a Subsonic key belongs to: the owner, or a named service
/// account. The owner never plays through Subsonic, so a service account
/// is the only way to check `stream` live.
async fn subsonic_target<'a, S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    owner: &'a str,
    user_id: Option<&'a str>,
) -> Result<&'a str, Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let Some(user_id) = user_id else {
        return Ok(owner);
    };
    match ctx.store.is_service_account(user_id).await {
        Ok(true) => Ok(user_id),
        Ok(false) => Err(not_found()),
        Err(_) => Err(internal()),
    }
}

/// `POST /v1/internal/subsonic-credentials` — an apiKey for the configured
/// owner, who passes the private-listening gate by role. It is for the
/// operator's live Subsonic checks, and the key is in this 201 body only.
pub(super) async fn subsonic_issue<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let owner = match seed_owner(ctx, req).await {
        Ok(owner) => owner,
        Err(resp) => return resp,
    };
    let Some(body) = object_body::<SubsonicIssueBody>(req) else {
        return validation_failed("invalid request");
    };
    let Some(index) = ctx.cfg.subsonic_index.as_ref() else {
        return unavailable();
    };
    let target = match subsonic_target(ctx, owner, body.user_id.as_deref()).await {
        Ok(target) => target,
        Err(resp) => return resp,
    };
    let issued = match crate::subsonic_lifecycle::issue(
        target,
        &body.label,
        crate::subsonic_auth::AuthMode::ApiKey,
        ctx.now,
        &index.current_pepper(),
        ctx.cfg.kek_version,
        &ctx.cfg.kek,
    ) {
        Ok(issued) => issued,
        Err(crate::subsonic_lifecycle::LifecycleError::Invalid) => {
            return validation_failed("invalid request")
        }
        Err(_) => return unavailable(),
    };
    match ctx
        .store
        .insert_subsonic_credential(&issued.prepared, None)
        .await
    {
        Ok(true) => {}
        Ok(false) => return validation_failed("credential limit reached"),
        Err(_) => return internal(),
    }
    let record = &issued.prepared.record;
    ctx.audit(
        owner,
        &format!("subsonic_credential_created:{}", record.id),
        true,
    )
    .await;
    json_response(
        201,
        serde_json::json!({
            "id": record.id,
            "username": record.username,
            "api_key": issued.api_key.as_ref().map(|s| s.as_str()),
        }),
    )
}

/// `POST /v1/internal/subsonic-credentials/revoke` — retire one of the owner's keys.
pub(super) async fn subsonic_revoke<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let owner = match seed_owner(ctx, req).await {
        Ok(owner) => owner,
        Err(resp) => return resp,
    };
    let Some(body) = object_body::<SubsonicRevokeBody>(req) else {
        return validation_failed("invalid request");
    };
    let target = match subsonic_target(ctx, owner, body.user_id.as_deref()).await {
        Ok(target) => target,
        Err(resp) => return resp,
    };
    match ctx
        .store
        .revoke_subsonic_credential(&body.id, target, ctx.now)
        .await
    {
        Ok(true) => {
            ctx.audit(
                owner,
                &format!("subsonic_credential_revoked:{}", body.id),
                true,
            )
            .await;
            json_response(200, serde_json::json!({ "id": body.id, "revoked": true }))
        }
        Ok(false) => not_found(),
        Err(_) => internal(),
    }
}
