//! HTTP surface for missing-track requests (`crate::track_requests`).
//!
//! Dispatch reaches these handlers only while `Config::track_requests` is
//! on; off, every path below is the plain unknown-path 404. Member routes
//! are cookie-session only (a presented bearer is the plain 404, like the
//! listen-history controls), except create and the member list, which also
//! take a `requests:write` key. Admin routes reuse `authenticate_admin`, so
//! the admin namespace stays non-enumerable.

use super::*;
use crate::track_requests::{
    self as tr, Allowance, CreateOutcome, PlanFeatureOutcome, RequestStatus, StatusOutcome,
    TargetKind,
};

pub(super) const ME_PATH: &str = "/v1/me/track-requests";
pub(super) const SEED_PATH: &str = "/v1/internal/track-requests";
pub(super) const SEED_RETRY_PATH: &str = "/v1/internal/track-requests/retry";
pub(super) const CREATE_PATH: &str = "/v1/track-requests";
pub(super) const SEARCH_PATH: &str = "/v1/track-requests/search";
pub(super) const RETRY_PATH: &str = "/v1/track-requests/retry";
pub(super) const RELEASE_PATH: &str = "/v1/track-requests/release";
pub(super) const ADMIN_PATH: &str = "/v1/admin/track-requests";
pub(super) const ADMIN_ITEM_PREFIX: &str = "/v1/admin/track-requests/";
pub(super) const ADMIN_PLAN_FEATURES_PATH: &str = "/v1/admin/plan-features";
pub(super) const ADMIN_PLAN_FEATURE_PREFIX: &str = "/v1/admin/plan-features/";
pub(super) const ADMIN_USAGE_PREFIX: &str = "/v1/admin/track-request-usage/";

const SEARCHES_PER_MINUTE: u64 = 30;
const CREATES_PER_MINUTE: u64 = 20;
const SEEDS_PER_MINUTE: u64 = 30;
const SEED_KEY_MIN_LEN: usize = 32;
/// Member-read sweeps per member per minute (each scans the shared
/// ledger for that member's open requests).
const SWEEPS_PER_MINUTE: u64 = 4;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchBody {
    query: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseBody {
    mbid: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateBody {
    kind: String,
    mbid: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatusBody {
    status: String,
    expected_status: String,
    /// The request revision the page last saw.
    expected_revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanFeatureBody {
    enabled: bool,
    /// -1 is unlimited; null reads as 0.
    monthly_quota: Option<i32>,
    /// The plan feature revision the page last saw (0 for no row).
    expected_revision: u64,
}

pub(super) fn coded(code: &str, message: &str) -> Response {
    let error = crate::api_error::ApiError::by_code(code, message);
    json_response(error.status, serde_json::json!(error))
}

fn not_eligible() -> Response {
    coded("forbidden", "track requests need a paid plan")
}

/// A JSON object body only: serde structs also accept positional arrays.
fn object_body<T: for<'de> Deserialize<'de>>(req: &Request) -> Option<T> {
    if req.body.iter().copied().find(|b| !b.is_ascii_whitespace()) != Some(b'{') {
        return None;
    }
    parse_body::<T>(req)
}

fn owner_matches(config: &Config, user_id: &str, admin: bool) -> bool {
    // Paid mode opens requests to members only; admin routes stay owner-only.
    if config.track_requests_paid && !admin {
        return true;
    }
    // The native handler harness also exercises the dormant legacy policies.
    #[cfg(test)]
    if config.track_requests_owner.is_none() {
        return true;
    }
    admin && config.track_requests_owner.as_deref() == Some(user_id)
}

/// The caller's id, their session (`None` for a key) and their allowance
/// (`None` = not eligible). `bearer` is the user of a key the scope gate
/// already admitted. Every route checks the role first, then requires the
/// page's session binding of a cookie caller. A service account files as
/// itself under `SERVICE_ACCOUNT_MONTHLY_REQUESTS`: its internal plan has no
/// plan feature row.
async fn member<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    mutation: bool,
    expected: Option<&str>,
    bearer: Option<&str>,
) -> Result<(String, Option<SessionClaims>, Option<Allowance>), Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let (user_id, claims) = match bearer {
        Some(user_id) => (user_id.to_owned(), None),
        None if req.authorization.is_some() => return Err(not_found()),
        None => {
            let (claims, _) = ctx.authenticate(req, mutation).await?;
            (claims.user_id.clone(), Some(claims))
        }
    };
    let role = ctx.store.user_role(&user_id).await;
    let admin = crate::admin::is_admin_role(role.map_err(|_| internal())?.as_deref());
    let service = bearer.is_some()
        && ctx
            .store
            .is_service_account(&user_id)
            .await
            .map_err(|_| internal())?;
    if !service && !owner_matches(ctx.cfg, &user_id, admin) {
        return Err(not_found());
    }
    if let Some(claims) = &claims {
        require_session_binding(claims, expected)?;
    }
    if admin {
        return Ok((user_id, claims, Some(Allowance::Unlimited)));
    }
    if service {
        let limit = ctx.cfg.service_account_requests;
        return Ok((user_id, claims, Some(Allowance::Service { limit })));
    }
    let allowance = paid_allowance(ctx, &user_id).await?;
    Ok((user_id, claims, allowance))
}

/// A member's allowance (`None` = not eligible): an entitled paid plan
/// whose feature row is enabled.
async fn paid_allowance<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    user_id: &str,
) -> Result<Option<Allowance>, Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let subscription = ctx.store.live_subscription(user_id).await;
    let subscription = subscription.map_err(|_| internal())?;
    let effective = crate::billing::resolve_effective_plan(
        subscription.as_ref().map(|row| row.as_view()),
        i64::try_from(ctx.now).unwrap_or(i64::MAX),
    );
    if !effective.entitled {
        return Ok(None);
    }
    let features = ctx.store.track_request_plan_features().await;
    let features = features.map_err(|_| internal())?;
    Ok(tr::allowance(false, &effective, &features))
}

/// Spent units, the spendable limit (`None`: unlimited) and the quota
/// window `[start, end)` for a caller with `allowance`.
async fn spend_state<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    user_id: &str,
    allowance: Allowance,
) -> Result<(u32, Option<u32>, (u64, u64)), Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let window = ctx.store.track_request_window(user_id, ctx.now);
    let window = window.await.map_err(|_| internal())?;
    let used = ctx.store.track_request_usage(user_id, window);
    let used = used.await.map_err(|_| internal())?;
    let limit = match allowance {
        Allowance::Monthly { limit, .. } | Allowance::Service { limit }
            if limit != tr::UNLIMITED =>
        {
            Some(limit)
        }
        _ => None,
    };
    Ok((used, limit, window))
}

/// Eligible member with a parsed JSON object body and a rate slot claimed
/// under the deletion fence (a fenced account claims none).
pub(super) async fn eligible_post<S, M, D, N, T>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    scope: &str,
    per_minute: u64,
    expected: Option<&str>,
    bearer: Option<&str>,
) -> Result<(String, Allowance, T), Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
    T: for<'de> Deserialize<'de>,
{
    let (user_id, _, allowance) = member(ctx, req, true, expected, bearer).await?;
    let deleting = ctx.store.account_deleting(&user_id).await;
    if deleting.map_err(|_| internal())? {
        return Err(account_deleting_response());
    }
    let allowance = allowance.ok_or_else(not_eligible)?;
    let body = object_body::<T>(req).ok_or_else(|| validation_failed("invalid request"))?;
    match ctx
        .store
        .reserve_member_rate_limit(&user_id, scope, per_minute, ctx.now, 60)
        .await
    {
        Ok(Some(true)) => Ok((user_id, allowance, body)),
        Ok(Some(false)) => Err(throttled(60)),
        Ok(None) => Err(account_deleting_response()),
        Err(_) => Err(internal()),
    }
}

async fn sweep_owner<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, user_id: &str)
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    // Best effort and throttled per member: a skipped or failed sweep
    // leaves requests open until a later read or the admin queue sweeps;
    // it never hides the caller's list.
    if let Ok(Some(true)) = ctx
        .store
        .reserve_member_rate_limit(
            user_id,
            "track_requests.sweep",
            SWEEPS_PER_MINUTE,
            ctx.now,
            60,
        )
        .await
    {
        let _ = ctx.store.sweep_track_requests(ctx.now, Some(user_id)).await;
    }
}

/// The user's newest requests with their member-visible stage and fulfilment.
async fn request_list<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    user_id: &str,
) -> Result<serde_json::Value, Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let Ok(rows) = ctx.store.member_track_requests(user_id).await else {
        return Err(internal());
    };
    // Members never see `revision`: its count would reveal moderation
    // history. Only the admin queue carries it.
    let mut requests = serde_json::json!(rows);
    let mut progress = match ctx.store.owner_request_progress(user_id).await {
        Ok(progress) => progress,
        Err(_) => return Err(internal()),
    };
    let Ok(jobs) = ctx.store.member_request_job_states(user_id).await else {
        return Err(internal());
    };
    for row in requests.as_array_mut().into_iter().flatten() {
        row.as_object_mut().and_then(|row| row.remove("revision"));
        let id = row["id"].as_str().unwrap_or_default();
        let stage = tr::member_stage(
            row["status"].as_str().unwrap_or_default(),
            jobs.get(id).map(String::as_str),
        );
        row["progress"] = serde_json::json!(stage);
        if let Some(item) = row["id"].as_str().and_then(|id| progress.remove(id)) {
            row["fulfilment"] = item;
        }
    }
    Ok(requests)
}

/// `GET /v1/me/track-requests` — eligibility, this month's quota, the
/// caller's requests and the session binding the page's writes must echo.
/// Ineligible callers still see their past requests.
pub(super) async fn me<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    expected: Option<&str>,
    bearer: Option<&str>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let (user_id, claims, allowance) = match member(ctx, req, false, expected, bearer).await {
        Ok(parts) => parts,
        Err(resp) => return resp,
    };
    sweep_owner(ctx, &user_id).await;
    let quota = match allowance {
        None => serde_json::Value::Null,
        Some(allowance) => {
            let (used, limit, (_, resets_at)) = match spend_state(ctx, &user_id, allowance).await {
                Ok(state) => state,
                Err(resp) => return resp,
            };
            serde_json::json!({
                "limit": limit, "used": used,
                "remaining": limit.map(|limit| limit.saturating_sub(used)), "resets_at": resets_at,
            })
        }
    };
    let requests = match request_list(ctx, &user_id).await {
        Ok(requests) => requests,
        Err(resp) => return resp,
    };
    json_response(
        200,
        serde_json::json!({
            "eligible": allowance.is_some(),
            "quota": quota,
            "requests": requests,
            "session_binding": claims.as_ref().map(session_binding),
        }),
    )
}

/// `POST /v1/track-requests/search` — mirror releases by title or artist.
pub(super) async fn search<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    expected: Option<&str>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let body: SearchBody = match eligible_post(
        ctx,
        req,
        "track_requests.search",
        SEARCHES_PER_MINUTE,
        expected,
        None,
    )
    .await
    {
        Ok((_, _, body)) => body,
        Err(resp) => return resp,
    };
    let Some(query) = tr::normalize_query(&body.query) else {
        return validation_failed("query must be 3 to 100 characters with a 3-letter word");
    };
    match ctx.store.track_request_search(&query).await {
        Ok(releases) => json_response(200, serde_json::json!({"releases": releases})),
        Err(_) => internal(),
    }
}

/// `POST /v1/track-requests/release` — one mirror release with each
/// track's availability and request state for the caller.
pub(super) async fn release<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    expected: Option<&str>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let (user_id, _, body): (_, _, ReleaseBody) = match eligible_post(
        ctx,
        req,
        "track_requests.search",
        SEARCHES_PER_MINUTE,
        expected,
        None,
    )
    .await
    {
        Ok(parts) => parts,
        Err(resp) => return resp,
    };
    if !crate::catalogue::is_catalogue_mbid(&body.mbid) {
        return not_found();
    }
    let (release, tracks) = match ctx.store.track_request_release(&body.mbid).await {
        Ok(Some(found)) => found,
        Ok(None) => return not_found(),
        Err(_) => return internal(),
    };
    let mut targets = vec![(TargetKind::Release, release.mbid.clone())];
    for track in &tracks {
        let target = (TargetKind::Recording, track.recording_mbid.clone());
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    let states = match ctx.store.track_request_states(&user_id, &targets).await {
        Ok(states) => states,
        Err(_) => return internal(),
    };
    // Playable on this edition, not merely held: the album page and this list must agree.
    let recordings: Vec<&str> = targets[1..].iter().map(|(_, mbid)| mbid.as_str()).collect();
    let playable = match available_recordings(ctx.store, ctx.cfg, &user_id, None, &recordings).await
    {
        Ok(playable) => playable,
        Err(_) => return internal(),
    };
    let kind = crate::catalogue_detail::Kind::ReleaseGroup;
    let page = ctx.store.catalogue_page(kind, &release.mbid, None).await;
    let playable: std::collections::HashSet<String> = match page {
        Ok(Some(crate::catalogue_detail::Page::Album(page))) => page.playable_tracks(&playable),
        _ => recordings
            .iter()
            .filter(|m| playable.contains(m))
            .map(|m| m.to_string())
            .collect(),
    };
    let all_playable =
        !recordings.is_empty() && recordings.iter().all(|mbid| playable.contains(*mbid));
    let state_of = |kind: TargetKind, mbid: &str| {
        states
            .iter()
            .find(|state| state.kind == kind.as_str() && state.mbid == mbid)
            .map(|state| {
                let available = match kind {
                    TargetKind::Recording => playable.contains(mbid),
                    TargetKind::Release => state.available || all_playable,
                };
                serde_json::json!({
                    "available": available,
                    "request_id": state.request_id,
                    "request_status": state.request_status,
                    "supporting": state.supporting,
                    "open_request": state.open_request,
                })
            })
            .unwrap_or_else(|| serde_json::json!({"available": false}))
    };
    let tracks: Vec<serde_json::Value> = tracks
        .iter()
        .map(|track| {
            let mut value = serde_json::json!(track);
            if let (Some(object), serde_json::Value::Object(state)) = (
                value.as_object_mut(),
                state_of(TargetKind::Recording, &track.recording_mbid),
            ) {
                object.extend(state);
            }
            value
        })
        .collect();
    let mut release_value = serde_json::json!(release);
    if let (Some(object), serde_json::Value::Object(state)) = (
        release_value.as_object_mut(),
        state_of(TargetKind::Release, &release.mbid),
    ) {
        object.extend(state);
    }
    json_response(
        200,
        serde_json::json!({"release": release_value, "tracks": tracks}),
    )
}

/// `POST /v1/track-requests` — request a recording or release, or join
/// its open request. Quota is enforced in the store transaction. A cookie
/// caller needs the session binding the summary read returned; a
/// `requests:write` key needs none.
pub(super) async fn create<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    expected: Option<&str>,
    bearer: Option<&str>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let (user_id, allowance, body): (_, _, CreateBody) = match eligible_post(
        ctx,
        req,
        "track_requests.create",
        CREATES_PER_MINUTE,
        expected,
        bearer,
    )
    .await
    {
        Ok(parts) => parts,
        Err(resp) => return resp,
    };
    let allowance = if ctx.cfg.track_requests_owner.as_deref() == Some(user_id.as_str()) {
        Allowance::OwnerOnly
    } else {
        allowance
    };
    queue_request(ctx, &user_id, allowance, &body).await
}

/// Resolves the target in the mirror and files `user_id`'s request, or
/// joins the open one. Shared by the member route and the seed route.
async fn queue_request<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    user_id: &str,
    allowance: Allowance,
    body: &CreateBody,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let Some(kind) = TargetKind::parse(&body.kind) else {
        return validation_failed("kind must be recording or release");
    };
    if !crate::catalogue::is_catalogue_mbid(&body.mbid) {
        return validation_failed("mbid must be a MusicBrainz id");
    }
    // Lowercase canonical form: the queue dedupes on the exact text.
    let mbid = body.mbid.to_ascii_lowercase();
    let target = match ctx.store.track_request_target(kind, &mbid).await {
        Ok(Some(target)) => target,
        Ok(None) => return not_found(),
        Err(_) => return internal(),
    };
    let Ok(new_id) = random_id::<16>() else {
        return internal();
    };
    let month = tr::month_window(ctx.now);
    let outcome = match ctx
        .store
        .create_track_request(user_id, &target, allowance, month, ctx.now, &new_id)
        .await
    {
        Ok(outcome) => outcome,
        Err(_) => return internal(),
    };
    let (status, id, label) = match outcome {
        CreateOutcome::Created(id) => (201, id, "created"),
        CreateOutcome::Joined(id) => (200, id, "joined"),
        CreateOutcome::AlreadySupporting(id) => (200, id, "already_requested"),
        CreateOutcome::AlreadyAvailable => return coded("conflict", "already available"),
        CreateOutcome::SharedRequest => {
            return coded("conflict", "an earlier shared request is still open")
        }
        CreateOutcome::NotFindable => return coded("conflict", "could not find this one"),
        CreateOutcome::QuotaExhausted { limit, .. } => {
            return plan_limit_refusal(crate::plan_limits::deny_track_requests_month(limit));
        }
        CreateOutcome::NotEligible => return not_eligible(),
        CreateOutcome::AccountDeleting => return account_deleting_response(),
    };
    json_response(
        status,
        serde_json::json!({
            "id": id,
            "outcome": label,
            "kind": kind.as_str(),
            "mbid": mbid,
            "title": target.title,
            "artist_name": target.artist_name,
        }),
    )
}

/// True when the presented bearer is the seed key. Both sides are hashed
/// first so neither the compare nor the length leaks through timing.
pub(crate) fn seed_key_matches(configured: &str, authorization: Option<&str>) -> bool {
    use sha2::{Digest, Sha256};
    use subtle::ConstantTimeEq;
    let presented = authorization
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    let (a, b) = (
        Sha256::digest(configured.as_bytes()),
        Sha256::digest(presented.as_bytes()),
    );
    configured.len() >= SEED_KEY_MIN_LEN && bool::from(a.ct_eq(&b))
}

/// The configured owner when the request carries the seed key. Anything
/// else (no key setting, a wrong bearer, a non-admin or deleting owner) is
/// the plain unknown-path 404.
pub(super) async fn seed_owner<'a, S, M, D, N>(
    ctx: &'a Ctx<'_, S, M, D, N>,
    req: &Request,
) -> Result<&'a str, Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let (Some(key), Some(owner)) = (
        ctx.cfg.track_requests_seed_key.as_deref(),
        ctx.cfg.track_requests_owner.as_deref(),
    ) else {
        return Err(not_found());
    };
    if !seed_key_matches(key, req.authorization.as_deref()) {
        return Err(not_found());
    }
    let admin = match ctx.store.user_role(owner).await {
        Ok(role) => crate::admin::is_admin_role(role.as_deref()),
        Err(_) => return Err(internal()),
    };
    match ctx.store.account_deleting(owner).await {
        Ok(false) if admin => Ok(owner),
        Ok(_) => Err(not_found()),
        Err(_) => Err(internal()),
    }
}

/// `POST /v1/internal/track-requests` — the seed feeder files a request
/// as the configured owner, through the same queue the owner's page uses.
/// Authenticated by the `REQUEST_SEED_KEY` Worker secret alone. Repeats
/// join the open request, so the call is idempotent.
pub(super) async fn seed<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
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
    let Some(body) = object_body::<CreateBody>(req) else {
        return validation_failed("invalid request");
    };
    match ctx
        .store
        .reserve_member_rate_limit(owner, "track_requests.seed", SEEDS_PER_MINUTE, ctx.now, 60)
        .await
    {
        Ok(Some(true)) => queue_request(ctx, owner, Allowance::OwnerOnly, &body).await,
        Ok(Some(false)) => throttled(60),
        Ok(None) => not_found(),
        Err(_) => internal(),
    }
}

/// `GET /v1/internal/track-requests` — the owner's newest requests with
/// their stage and fulfilment, so the feeder can see which albums failed.
pub(super) async fn seed_status<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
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
    sweep_owner(ctx, owner).await;
    match request_list(ctx, owner).await {
        Ok(requests) => json_response(200, serde_json::json!({ "requests": requests })),
        Err(resp) => resp,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetryBody {
    id: String,
    expected_version: u64,
}

/// `POST /v1/internal/track-requests/retry` — the seed key requeues one of
/// the owner's failed or parked requests, with the `retry_version` the
/// seed status listed. Same effect as the owner's retry button.
pub(super) async fn seed_retry<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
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
    let Some(body) = parse_body::<RetryBody>(req) else {
        return validation_failed("invalid request or version");
    };
    if !valid_request_id(&body.id) || i64::try_from(body.expected_version).is_err() {
        return validation_failed("invalid request or version");
    }
    match ctx
        .store
        .retry_owner_request(owner, &body.id, body.expected_version, ctx.now)
        .await
    {
        Ok(true) => json_response(200, serde_json::json!({"state": "queued"})),
        Ok(false) => coded("conflict", "this request has changed or cannot be retried"),
        Err(_) => internal(),
    }
}

pub(super) async fn retry<S: Store + SingleUseStore, M: Mailer, D: Dialer, N: AsyncDns>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    expected: Option<&str>,
) -> Response {
    if ctx.cfg.track_requests_owner.is_none() {
        return not_found();
    }
    let (user_id, _, body): (_, _, RetryBody) = match eligible_post(
        ctx,
        req,
        "track_requests.retry",
        CREATES_PER_MINUTE,
        expected,
        None,
    )
    .await
    {
        Ok(parts) => parts,
        Err(resp) => return resp,
    };
    // Paid members pass the owner gate; retry stays the owner's alone.
    if ctx.cfg.track_requests_owner.as_deref() != Some(user_id.as_str()) {
        return not_found();
    }
    if !valid_request_id(&body.id) || i64::try_from(body.expected_version).is_err() {
        return validation_failed("invalid request or version");
    }
    match ctx
        .store
        .retry_owner_request(&user_id, &body.id, body.expected_version, ctx.now)
        .await
    {
        Ok(true) => json_response(200, serde_json::json!({"state": "queued"})),
        Ok(false) => coded("conflict", "this request has changed or cannot be retried"),
        Err(_) => internal(),
    }
}

/// `GET /v1/admin/track-requests` — the queue, open first, with the
/// session binding the page's admin writes must echo. The custom binding
/// header keeps its sweep out of reach of a cross-site navigation.
pub(super) async fn admin_list<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    expected: Option<&str>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let claims = match ctx.authenticate_admin(req, false).await {
        Ok(claims) if owner_matches(ctx.cfg, &claims.user_id, true) => claims,
        Ok(_) => return not_found(),
        Err(resp) => return resp,
    };
    if let Err(resp) = require_session_binding(&claims, expected) {
        return resp;
    }
    // Gated like the admin writes, with the sweep and the queue read in
    // that one transaction: a deletion-fenced or demoted admin gets the
    // plain 404 and sweeps nothing, and a failed check fails closed.
    match ctx
        .store
        .admin_track_requests(&claims.user_id, ctx.now)
        .await
    {
        Ok(Some(requests)) => json_response(
            200,
            serde_json::json!({"requests": requests, "session_binding": session_binding(&claims)}),
        ),
        Ok(None) | Err(_) => not_found(),
    }
}

fn valid_request_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `PUT /v1/admin/track-requests/{id}` — decline, fulfil or reopen, only
/// from `expected_status` at `expected_revision` and under the page's session binding.
pub(super) async fn admin_set_status<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    expected: Option<&str>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let claims = match ctx.authenticate_admin(req, true).await {
        Ok(claims) if owner_matches(ctx.cfg, &claims.user_id, true) => claims,
        Ok(_) => return not_found(),
        Err(resp) => return resp,
    };
    if let Err(resp) = require_session_binding(&claims, expected) {
        return resp;
    }
    let Some(id) = req
        .path
        .strip_prefix(ADMIN_ITEM_PREFIX)
        .filter(|id| valid_request_id(id))
    else {
        return not_found();
    };
    let Some(body) = object_body::<StatusBody>(req) else {
        return validation_failed("invalid request");
    };
    let (Some(status), Some(prior)) = (
        RequestStatus::parse(&body.status),
        RequestStatus::parse(&body.expected_status),
    ) else {
        return validation_failed("status must be open, fulfilled or declined");
    };
    match ctx
        .store
        .admin_set_track_request_status(
            &claims.user_id,
            id,
            prior,
            body.expected_revision,
            status,
            &ctx.source_ip,
            ctx.now,
        )
        .await
    {
        Ok(StatusOutcome::Applied { previous }) => json_response(
            200,
            serde_json::json!({
                "id": id, "status": status.as_str(), "previous_status": previous.as_str(),
            }),
        ),
        Ok(StatusOutcome::NotFound | StatusOutcome::ActorNotAdmin) => not_found(),
        Ok(StatusOutcome::OpenConflict) => {
            coded("conflict", "another request for this item is open")
        }
        Ok(StatusOutcome::Stale { .. }) => coded("conflict", "this request's status changed"),
        Err(_) => internal(),
    }
}

/// `GET /v1/admin/plan-features` — every plan's track-request settings,
/// with the session binding the page's writes must echo.
pub(super) async fn admin_plan_features<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    expected: Option<&str>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let claims = match ctx.authenticate_admin(req, false).await {
        Ok(claims) if owner_matches(ctx.cfg, &claims.user_id, true) => claims,
        Ok(_) => return not_found(),
        Err(resp) => return resp,
    };
    if let Err(resp) = require_session_binding(&claims, expected) {
        return resp;
    }
    // The role check and the read share one transaction, like the queue.
    match ctx
        .store
        .admin_track_request_plan_features(&claims.user_id)
        .await
    {
        Ok(Some(rows)) => {
            let plans: Vec<serde_json::Value> = rows
                .iter()
                .map(|row| {
                    serde_json::json!({
                        "plan_id": row.plan_id,
                        "features": {
                            tr::FEATURE_TRACK_REQUESTS: {
                                "enabled": row.enabled,
                                "monthly_quota": row.monthly_quota,
                                "updated_at": row.updated_at,
                                "revision": row.revision,
                            },
                        },
                    })
                })
                .collect();
            json_response(
                200,
                serde_json::json!({"plans": plans, "session_binding": session_binding(&claims)}),
            )
        }
        Ok(None) | Err(_) => not_found(),
    }
}

/// `PUT /v1/admin/plan-features/{plan}/track_requests` — switch the
/// feature for one paid plan and set its monthly quota, only from
/// `expected_revision` and under the page's session binding.
pub(super) async fn admin_set_plan_feature<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    expected: Option<&str>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let claims = match ctx.authenticate_admin(req, true).await {
        Ok(claims) if owner_matches(ctx.cfg, &claims.user_id, true) => claims,
        Ok(_) => return not_found(),
        Err(resp) => return resp,
    };
    if let Err(resp) = require_session_binding(&claims, expected) {
        return resp;
    }
    let Some((plan_id, feature)) = req
        .path
        .strip_prefix(ADMIN_PLAN_FEATURE_PREFIX)
        .and_then(|rest| rest.split_once('/'))
    else {
        return not_found();
    };
    if feature != tr::FEATURE_TRACK_REQUESTS
        || plan_id.is_empty()
        || plan_id.len() > 32
        || !plan_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return not_found();
    }
    let Some(body) = object_body::<PlanFeatureBody>(req) else {
        return validation_failed("invalid request");
    };
    if plan_id == crate::plan_limits::PlanId::Free.as_str() {
        return validation_failed("the reserved free plan carries no features");
    }
    if ctx.cfg.track_requests_owner.is_some() && !ctx.cfg.track_requests_paid && body.enabled {
        return coded("forbidden", "paid track requests are disabled");
    }
    if body
        .monthly_quota
        .is_some_and(|quota| !(tr::UNLIMITED_QUOTA..=tr::MAX_MONTHLY_QUOTA).contains(&quota))
    {
        return validation_failed("monthly_quota must be -1 (unlimited) or 0 to 10000");
    }
    match ctx
        .store
        .admin_set_track_request_plan_feature(
            &claims.user_id,
            plan_id,
            body.expected_revision,
            body.enabled,
            body.monthly_quota,
            &ctx.source_ip,
            ctx.now,
        )
        .await
    {
        Ok(PlanFeatureOutcome::Applied { previous }) => json_response(
            200,
            serde_json::json!({
                "plan_id": plan_id,
                "feature": tr::FEATURE_TRACK_REQUESTS,
                "enabled": body.enabled,
                "monthly_quota": body.monthly_quota,
                "previous": previous.map(|(enabled, quota)| serde_json::json!({
                    "enabled": enabled, "monthly_quota": quota,
                })),
            }),
        ),
        Ok(PlanFeatureOutcome::PlanMissing | PlanFeatureOutcome::ActorNotAdmin) => not_found(),
        Ok(PlanFeatureOutcome::Stale) => coded("conflict", "this plan's settings changed"),
        Err(_) => internal(),
    }
}

/// `GET /v1/admin/track-request-usage/{user_id}` — what one member has
/// spent in their current quota window, read-only. Admins and the owner
/// read unlimited (`limit: null`).
pub(super) async fn admin_usage<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    expected: Option<&str>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let claims = match ctx.authenticate_admin(req, false).await {
        Ok(claims) if owner_matches(ctx.cfg, &claims.user_id, true) => claims,
        Ok(_) => return not_found(),
        Err(resp) => return resp,
    };
    if let Err(resp) = require_session_binding(&claims, expected) {
        return resp;
    }
    let Some(subject) = req
        .path
        .strip_prefix(ADMIN_USAGE_PREFIX)
        .filter(|id| !id.is_empty() && id.len() <= 128 && !id.contains('/'))
    else {
        return not_found();
    };
    let role = match ctx.store.user_role(subject).await {
        Ok(Some(role)) => role,
        // 422, not 404: the admin page reads 404 as a lost session.
        Ok(None) => return validation_failed("no member has that id"),
        Err(_) => return internal(),
    };
    let allowance = if crate::admin::is_admin_role(Some(&role)) {
        Ok(Some(Allowance::Unlimited))
    } else {
        paid_allowance(ctx, subject).await
    };
    // A member with no allowance (free plan, lapsed, feature off) has a limit of 0.
    let allowance = match allowance {
        Ok(allowance) => allowance.unwrap_or(Allowance::Monthly {
            plan_id: "free",
            limit: 0,
        }),
        Err(resp) => return resp,
    };
    match spend_state(ctx, subject, allowance).await {
        Ok((used, limit, (start, end))) => json_response(
            200,
            serde_json::json!({
                "user_id": subject, "used": used, "limit": limit,
                "period_start": start, "period_end": end,
            }),
        ),
        Err(resp) => resp,
    }
}
