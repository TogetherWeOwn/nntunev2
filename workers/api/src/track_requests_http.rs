use super::*;
use crate::catalogue::ReleasePosition;
use crate::track_requests::{
    self as tr, AdminRequestRow, Allowance, CreateOutcome, PlanFeatureOutcome, RequestStatus,
    StatusOutcome, TargetKind,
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
    #[serde(default)]
    release_mbid: Option<String>,
    place: Option<crate::member_playlists::Place>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatusBody {
    status: String,
    expected_status: String,
    expected_revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanFeatureBody {
    enabled: bool,
    monthly_quota: Option<i32>,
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
pub(super) fn object_body<T: for<'de> Deserialize<'de>>(req: &Request) -> Option<T> {
    if req.body.iter().copied().find(|b| !b.is_ascii_whitespace()) != Some(b'{') {
        return None;
    }
    parse_body::<T>(req)
}

fn owner_matches(config: &Config, user_id: &str, admin: bool) -> bool {
    if config.track_requests_paid && !admin {
        return true;
    }
    #[cfg(test)]
    if config.track_requests_owner.is_none() {
        return true;
    }
    admin && config.track_requests_owner.as_deref() == Some(user_id)
}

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

const INCOMPLETE: &str = "incomplete";

/// How the list shows a ready album that the member can't play in full.
struct Held {
    progress: &'static str,
    /// Whether the member can play a song of it, on this edition or another.
    playable: bool,
}

/// The ready `releases` that the member can't play in full.
async fn held_albums(
    store: &impl Store,
    cfg: &Config,
    user_id: &str,
    releases: &[&str],
) -> Result<std::collections::HashMap<String, Held>, StoreError> {
    let mut held = std::collections::HashMap::new();
    if releases.is_empty() {
        return Ok(held);
    }
    let pages = store.group_editions(releases).await?;
    let recordings: Vec<_> = pages.iter().flat_map(|page| page.recordings()).collect();
    let mine = available_recordings(store, cfg, user_id, None, &recordings).await?;
    let mut short = Vec::new();
    for &release in releases {
        let gaps = |page| {
            let page: &crate::catalogue_detail::AlbumPage = page;
            Some((page, page.unplayable(release, &mine)?.is_empty()))
        };
        match pages.iter().find_map(gaps) {
            Some((_, true)) => continue,
            Some((page, false)) => short.push((release, page)),
            None => {}
        }
        // An edition without a track list says nothing of what plays, so its link stays.
        let progress = INCOMPLETE;
        let playable = true;
        held.insert(release.to_owned(), Held { progress, playable });
    }
    if short.is_empty() {
        return Ok(held);
    }
    let coming = coming(store, cfg, user_id, &short, &mine).await;
    let coming = coming.unwrap_or_default();
    let groups: Vec<&str> = (short.iter())
        .filter(|(_, page)| !page.plays(&mine))
        .map(|(_, page)| page.album.hit.mbid.as_str())
        .collect();
    // Another edition has copies of its own. If that can't be read, keep the link.
    let siblings = playable_groups(store, cfg, user_id, &groups).await.ok();
    for (release, page) in &short {
        let Some(album) = held.get_mut(*release) else {
            continue;
        };
        album.progress = coming.get(*release).copied().unwrap_or(INCOMPLETE);
        album.playable = page.plays(&mine)
            || (siblings.as_ref()).is_none_or(|groups| groups.contains(&page.album.hit.mbid));
    }
    Ok(held)
}

async fn playable_groups(
    store: &impl Store,
    cfg: &Config,
    user_id: &str,
    groups: &[&str],
) -> Result<std::collections::HashSet<String>, StoreError> {
    if groups.is_empty() {
        return Ok(Default::default());
    }
    let pages = store.group_editions(groups).await?;
    let recordings: Vec<_> = pages.iter().flat_map(|page| page.recordings()).collect();
    let mine = available_recordings(store, cfg, user_id, None, &recordings).await?;
    Ok((pages.iter())
        .filter(|page| page.plays(&mine))
        .map(|page| page.album.hit.mbid.clone())
        .collect())
}

/// The stage of each release that still gets songs. The hourly check decides that from
/// what the owner can play, so this does too: it never fetches what only this member lacks.
async fn coming<'a>(
    store: &impl Store,
    cfg: &Config,
    user_id: &str,
    short: &[(&'a str, &crate::catalogue_detail::AlbumPage)],
    mine: &crate::catalogue::Playable,
) -> Result<std::collections::HashMap<&'a str, &'static str>, StoreError> {
    use crate::request_fulfilment::TargetKind::{Recording, Release};
    let owner = browser_playback_policy(store, cfg).map(|policy| policy.owner_user_id.as_str());
    let owners;
    let library = match owner.filter(|owner| *owner != user_id) {
        Some(owner) => {
            let recordings: Vec<_> = short
                .iter()
                .flat_map(|(_, page)| page.recordings())
                .collect();
            owners = available_recordings(store, cfg, owner, None, &recordings).await?;
            &owners
        }
        None => mine,
    };
    let (mut albums, mut songs) = (Vec::new(), Vec::new());
    for &(release, page) in short {
        for track in page.unplayable(release, library).unwrap_or_default() {
            match library.contains(&track.mbid) {
                true => albums.push((release, release)),
                false => songs.push((release, track.mbid.as_str())),
            }
        }
    }
    let mut coming = std::collections::HashMap::new();
    for (kind, gaps) in [(Release, albums), (Recording, songs)] {
        if gaps.is_empty() {
            continue;
        }
        let targets: Vec<&str> = gaps.iter().map(|(_, target)| *target).collect();
        let stages = store.follow_up_stages(kind, &targets).await?;
        for (release, target) in gaps {
            match stages.get(target).map(Option::as_deref) {
                Some(Some("fetching")) => {
                    coming.insert(release, "fetching");
                }
                Some(Some(_)) => {
                    coming.entry(release).or_insert("queued");
                }
                None if cfg.request_follow_ups => {
                    coming.entry(release).or_insert("queued");
                }
                _ => {}
            }
        }
    }
    Ok(coming)
}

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
    let mut requests = serde_json::json!(rows);
    let mut progress = match ctx.store.owner_request_progress(user_id).await {
        Ok(progress) => progress,
        Err(_) => return Err(internal()),
    };
    let Ok(jobs) = ctx.store.member_request_job_states(user_id).await else {
        return Err(internal());
    };
    let stage = |row: &tr::TrackRequestRow| {
        tr::member_stage(&row.status, jobs.get(&row.id).map(String::as_str))
    };
    let ready_album = |row: &tr::TrackRequestRow| row.kind == "release" && stage(row) == "ready";
    let releases: Vec<_> = rows
        .iter()
        .filter(|r| ready_album(r))
        .map(|r| r.mbid.as_str())
        .collect();
    // Older sweeps could fulfil a release after just one track. Keep that history,
    // but only promise playback once the member can play the whole edition.
    let held = held_albums(ctx.store, ctx.cfg, user_id, &releases).await;
    for (row, item) in rows
        .iter()
        .zip(requests.as_array_mut().into_iter().flatten())
    {
        item.as_object_mut().and_then(|row| row.remove("revision"));
        let album = match &held {
            Ok(held) => held.get(&row.mbid),
            Err(_) => Some(&Held {
                progress: INCOMPLETE,
                playable: true,
            }),
        };
        if let Some(album) = album.filter(|_| ready_album(row)) {
            item["progress"] = album.progress.into();
            item["playable"] = album.playable.into();
            continue;
        }
        item["progress"] = stage(row).into();
        if let Some(detail) = progress.remove(&row.id) {
            item["fulfilment"] = detail;
        }
    }
    Ok(requests)
}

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
    let eligible = allowance.is_some();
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
            "eligible": eligible,
            "quota": quota,
            "requests": requests,
            "session_binding": claims.as_ref().map(session_binding),
        }),
    )
}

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
    let recordings: Vec<&str> = targets[1..].iter().map(|(_, mbid)| mbid.as_str()).collect();
    let playable = match available_recordings(ctx.store, ctx.cfg, &user_id, None, &recordings).await
    {
        Ok(playable) => playable,
        Err(_) => return internal(),
    };
    let positions = tr::ReleaseTrackHit::positions(&release.mbid, &tracks);
    let all_playable = ReleasePosition::complete(&positions, &playable);
    let state_of = |kind: TargetKind, mbid: &str, track: Option<&tr::ReleaseTrackHit>| {
        states
            .iter()
            .find(|state| state.kind == kind.as_str() && state.mbid == mbid)
            .map(|state| {
                let available = track.map_or(all_playable, |t| {
                    t.position(&release.mbid).audio(&playable).is_some()
                });
                // The queue groups recordings. An unplaced choice covers every occurrence on its release.
                let matches = track.is_none_or(|t| {
                    state.requested_release.as_deref() == Some(release.mbid.as_str())
                        && state
                            .requested_place
                            .is_none_or(|p| (p.medium_no, p.track_no) == (t.medium_no, t.track_no))
                });
                serde_json::json!({
                    "available": available,
                    "request_id": matches.then_some(&state.request_id),
                    "request_status": matches.then_some(&state.request_status),
                    "supporting": matches && state.supporting,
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
                state_of(TargetKind::Recording, &track.recording_mbid, Some(track)),
            ) {
                object.extend(state);
            }
            value
        })
        .collect();
    let mut release_value = serde_json::json!(release);
    if let (Some(object), serde_json::Value::Object(state)) = (
        release_value.as_object_mut(),
        state_of(TargetKind::Release, &release.mbid, None),
    ) {
        object.extend(state);
    }
    json_response(
        200,
        serde_json::json!({"release": release_value, "tracks": tracks}),
    )
}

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
    let mbid = body.mbid.to_ascii_lowercase();
    let release = body.release_mbid.as_deref().map(str::to_ascii_lowercase);
    if let Some(release) = &release {
        if kind != TargetKind::Recording || !crate::catalogue::is_catalogue_mbid(release) {
            return validation_failed(
                "release_mbid must be a MusicBrainz id on a recording request",
            );
        }
    }
    if body
        .place
        .is_some_and(|p| release.is_none() || p.medium_no < 0 || p.track_no < 0)
    {
        return validation_failed("invalid track position");
    }
    let target = match ctx
        .store
        .track_request_target(kind, &mbid, release.as_deref(), body.place)
        .await
    {
        Ok(Some(target)) => target,
        Ok(None) => return not_found(),
        Err(_) => return internal(),
    };
    let Ok(new_id) = random_id::<16>() else {
        return internal();
    };
    let month = tr::month_window(ctx.now);
    let tracks;
    let playing = if let Some(policy) = browser_playback_policy(ctx.store, ctx.cfg) {
        let needed = match (target.kind, target.release_mbid.as_deref()) {
            (TargetKind::Recording, None) => tr::Needed::Recording(&target.mbid),
            (TargetKind::Recording, Some(release)) => {
                if let Some(place) = target.place.or(target.unique_place) {
                    tr::Needed::Positions(vec![ReleasePosition {
                        release,
                        recording: &target.mbid,
                        medium_no: place.medium_no,
                        track_no: place.track_no,
                    }])
                } else {
                    tr::Needed::OnRelease(&target.mbid, release)
                }
            }
            (TargetKind::Release, _) => {
                tracks = match ctx.store.track_request_release(&target.mbid).await {
                    Ok(Some((_, tracks))) => tracks,
                    Ok(None) => return not_found(),
                    Err(_) => return internal(),
                };
                tr::Needed::Positions(tr::ReleaseTrackHit::positions(&target.mbid, &tracks))
            }
        };
        Some(tr::Playing { policy, needed })
    } else {
        None
    };
    let outcome = match ctx
        .store
        .create_track_request(
            user_id,
            &target,
            allowance,
            month,
            ctx.now,
            &new_id,
            playing.as_ref(),
        )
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
            "release_mbid": target.release_mbid,
            "place": target.place,
            "title": target.title,
            "artist_name": target.artist_name,
        }),
    )
}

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
    match ctx
        .store
        .admin_track_requests(&claims.user_id, ctx.now)
        .await
    {
        Ok(Some(mut requests)) => {
            name_editions(ctx.store, &mut requests).await;
            json_response(
                200,
                serde_json::json!({"requests": requests, "session_binding": session_binding(&claims)}),
            )
        }
        Ok(None) | Err(_) => not_found(),
    }
}

/// Names each wanted edition the mirror knows. The queue still answers without the mirror.
async fn name_editions(store: &impl Store, requests: &mut [AdminRequestRow]) {
    let mut chosen: Vec<_> = requests
        .iter_mut()
        .flat_map(|row| &mut row.wanted)
        .collect();
    let mut releases: Vec<_> = chosen
        .iter()
        .filter_map(|c| c.release_mbid.clone())
        .collect();
    releases.sort_unstable();
    releases.dedup();
    if releases.is_empty() {
        return;
    }
    let names = store
        .track_request_edition_names(&releases)
        .await
        .unwrap_or_default();
    for choice in &mut chosen {
        choice.edition = (choice.release_mbid.as_ref()).and_then(|id| names.get(id).cloned());
    }
}

fn valid_request_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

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
    if plan_id == crate::billing::FREE_PLAN_ID {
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
    if !matches!(ctx.store.account_deleting(&claims.user_id).await, Ok(false)) {
        return not_found();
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
        Ok(None) => return validation_failed("no member has that id"),
        Err(_) => return internal(),
    };
    let allowance = if crate::admin::is_admin_role(Some(&role)) {
        Ok(Some(Allowance::Unlimited))
    } else {
        match ctx.store.is_service_account(subject).await {
            Ok(true) => Ok(Some(Allowance::Service {
                limit: ctx.cfg.service_account_requests,
            })),
            Ok(false) => paid_allowance(ctx, subject).await,
            Err(_) => return internal(),
        }
    };
    let allowance = match allowance {
        Ok(allowance) => allowance.unwrap_or(Allowance::Monthly {
            plan_id: crate::billing::FREE_PLAN_ID.to_string(),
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
