//! `GET /v1/me/mixes`: the member's personalised mixes, computed on read from
//! their own history. Cookie session only, answered `no-store`. Reads nothing
//! while `tailored_recommendations` is off; plays of taste-excluded tracks and
//! playlists never count.

use super::*;

pub(super) const PATH: &str = crate::native_rest::MEMBER_MIXES_PATH;
const MAX_FOLLOW: usize = 50;

/// `follow=<mbid>,<mbid>`: the saved artists the web app holds, lowercase
/// MBIDs, at most 50. Any other key, a repeat or a bad MBID is refused.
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
    // Without browser playback nothing here can be played, so there is nothing
    // to mix, and nothing to read.
    if browser_playback_policy(ctx.store, ctx.cfg).is_none() {
        return no_store(catalogue_response(&crate::mixes::Mixes::empty(ctx.now)));
    }
    let candidates = match ctx
        .store
        .member_mix_candidates(&claims.user_id, ctx.now, &follow)
        .await
    {
        Ok(candidates) => candidates,
        Err(_) => return unavailable(),
    };
    // The lookup is limited to the candidates, never the whole catalogue (about
    // 9 s on production).
    let recordings = candidates.recordings();
    let mixes = match browser_playable(ctx.store, ctx.cfg, &claims.user_id, Some(&recordings)).await
    {
        Ok(Some(found)) => {
            let playable = found
                .recordings()
                .filter_map(|mbid| Some((mbid.clone(), found.track_id(mbid, None)?)))
                .collect();
            crate::mixes::build(&claims.user_id, ctx.now, &candidates, &playable)
        }
        Ok(None) => crate::mixes::Mixes::empty(ctx.now),
        Err(_) => return unavailable(),
    };
    no_store(catalogue_response(&mixes))
}

fn no_store(mut response: Response) -> Response {
    response
        .extra_headers
        .push(("cache-control".into(), "no-store".into()));
    response
}
