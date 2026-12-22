use super::*;

pub(super) const PATH: &str = crate::native_rest::MEMBER_MIXES_PATH;
const MAX_FOLLOW: usize = 50;

fn follow(query: &str) -> Option<Vec<String>> {
    let mut found: Option<Vec<String>> = None;
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if name != "follow" || found.is_some() {
            return None;
        }
        found = Some(
            value
                .split(',')
                .filter(|mbid| !mbid.is_empty())
                .map(str::to_owned)
                .collect(),
        );
    }
    let mut artists = found.unwrap_or_default();
    artists.sort_unstable();
    artists.dedup();
    let lowercase = |mbid: &String| {
        crate::catalogue::is_catalogue_mbid(mbid) && *mbid == mbid.to_ascii_lowercase()
    };
    (artists.len() <= MAX_FOLLOW && artists.iter().all(lowercase)).then_some(artists)
}

pub(super) async fn get<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    query: &str,
) -> Response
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
    let Some(follow) = follow(query) else {
        return validation_failed("invalid query");
    };
    let Ok(settings) = ctx.store.member_settings(&claims.user_id).await else {
        return unavailable();
    };
    if !settings.tailored_recommendations {
        let mut off = crate::mixes::Mixes::empty(ctx.now);
        off.reason = Some("tailored_off");
        return no_store(catalogue_response(&off));
    }
    if browser_playback_policy(ctx.store, ctx.cfg).is_none() {
        return no_store(catalogue_response(&crate::mixes::Mixes::empty(ctx.now)));
    }
    let mut candidates = match ctx
        .store
        .member_mix_candidates(&claims.user_id, ctx.now, &follow)
        .await
    {
        Ok(candidates) => candidates,
        Err(_) => return unavailable(),
    };
    let user = &claims.user_id;
    let Ok(mut playable) = resolve_playable(ctx, user, &mut candidates).await else {
        return unavailable();
    };
    let mut mixes = crate::mixes::build(user, ctx.now, &candidates, &playable);
    if candidates.need_starters(&mixes) {
        let Ok(mut starters) = ctx.store.mix_starters().await else {
            return unavailable();
        };
        let Ok(found) = resolve_playable(ctx, user, &mut starters).await else {
            return unavailable();
        };
        playable.extend(found);
        candidates.add_starters(starters);
        mixes = crate::mixes::build(user, ctx.now, &candidates, &playable);
    }
    no_store(catalogue_response(&mixes))
}

/// Which of these the member can play, each song told as the copy that plays.
async fn resolve_playable<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    user: &str,
    candidates: &mut crate::mixes::Candidates,
) -> Result<crate::mixes::Playable, StoreError>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let recordings = candidates.recordings();
    if recordings.is_empty() {
        return Ok(Default::default());
    }
    let Some(found) = browser_playable(ctx.store, ctx.cfg, user, Some(&recordings)).await? else {
        return Ok(Default::default());
    };
    let wanted = candidates.editions(&found);
    let editions = if wanted.is_empty() {
        Default::default()
    } else {
        ctx.store.member_mix_editions(&wanted).await?
    };
    Ok(candidates.resolve(&found, editions))
}

fn no_store(mut response: Response) -> Response {
    response
        .extra_headers
        .push(("cache-control".into(), "no-store".into()));
    response
}
