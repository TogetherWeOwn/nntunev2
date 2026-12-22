use super::*;
use crate::daylist_plan::{self as plan, Slot};

pub(super) const PATH: &str = crate::native_rest::DAYLIST_PATH;

fn utc_offset(query: &str) -> Option<i32> {
    let value = query.strip_prefix("utc_offset=")?;
    let digits = value.strip_prefix('-').unwrap_or(value);
    if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let minutes: i32 = value.parse().ok()?;
    (minutes.abs() <= plan::MAX_OFFSET_MINUTES).then_some(minutes)
}

fn answer(
    slot: &Slot,
    tracks: &[crate::catalogue::TrackResponse],
    reason: Option<&str>,
) -> Response {
    let names: Vec<&str> = tracks.iter().filter_map(|t| t.artist.as_deref()).collect();
    let mut response = json_response(
        200,
        serde_json::json!({
            "slot": slot.key(),
            "part": slot.part.as_str(),
            "title": slot.title(),
            "subtitle": plan::subtitle(&names),
            "tracks": tracks,
            "reason": reason,
        }),
    );
    response
        .extra_headers
        .push(("cache-control".into(), "private, no-store".into()));
    response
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
    let Some(offset) = utc_offset(query) else {
        return validation_failed("invalid utc_offset");
    };
    let Ok(now) = i64::try_from(ctx.now) else {
        return unavailable();
    };
    let slot = Slot::at(now, offset);
    let Ok(settings) = ctx.store.member_settings(&claims.user_id).await else {
        return unavailable();
    };
    if !settings.tailored_recommendations {
        return answer(&slot, &[], Some("tailored_off"));
    }
    let from = slot.start - (plan::HISTORY_DAYS * 86_400) as i64;
    let Ok(history) = ctx
        .store
        .daylist_history(&claims.user_id, from, slot.start)
        .await
    else {
        return unavailable();
    };
    if history.is_empty() {
        return answer(&slot, &[], Some("no_history"));
    }
    let mut ranked = plan::rank(&slot, offset, &history);
    ranked.truncate(plan::LOOKUP);
    let mbids: Vec<&str> = ranked.iter().map(|r| r.mbid.as_str()).collect();
    let Ok(available) =
        available_recordings(ctx.store, ctx.cfg, &claims.user_id, None, &mbids).await
    else {
        return unavailable();
    };
    let playable: Vec<(String, String)> = ranked
        .into_iter()
        .filter_map(|r| {
            let track_id = available.track_id(&r.mbid, None)?;
            Some((r.mbid, track_id))
        })
        .take(plan::CANDIDATES)
        .collect();
    let wanted: Vec<String> = playable.iter().map(|(mbid, _)| mbid.clone()).collect();
    let Ok(rows) = ctx.store.mirror_tracks(&wanted).await else {
        return unavailable();
    };
    let mut found: Vec<_> = playable
        .into_iter()
        .filter_map(|(mbid, track_id)| {
            let row = rows.iter().find(|row| row.recording_mbid == mbid)?;
            let mut track = crate::catalogue::track_response(row, true);
            // The mirror's recording row may describe a different occurrence than
            // the copy in the daylist. Share only the place of the selected audio.
            let audio = available.audio(&mbid, None)?;
            if let Some(release) = &audio.release {
                if track.release_mbid.as_ref() != Some(release) {
                    track.release_mbid = Some(release.clone());
                    track.release = None;
                    track.art_url = crate::catalogue::release_art_path(release);
                }
                (track.medium_no, track.track_no) = audio.position.unzip();
            }
            track.track_id = Some(track_id);
            Some(track)
        })
        .collect();
    let moved: Vec<String> = found
        .iter()
        .filter(|t| t.release.is_none())
        .filter_map(|t| Some(format!("{} {}", t.mbid, t.release_mbid.as_ref()?)))
        .collect();
    if !moved.is_empty() {
        let Ok(titles) = ctx.store.catalogue_titles(&moved).await else {
            return unavailable();
        };
        for track in &mut found {
            if let Some((title, _, release)) = titles.get(&track.mbid) {
                track.title.clone_from(title);
                track.release.clone_from(release);
                if release.is_none() {
                    // The copy still plays, so the song shows without an album, cover or place.
                    (track.release_mbid, track.art_url) = (None, None);
                    (track.medium_no, track.track_no) = (None, None);
                }
            }
        }
    }
    let artists: Vec<String> = found
        .iter()
        .map(|t| {
            t.artist_mbid
                .clone()
                .or_else(|| t.artist.clone())
                .unwrap_or_else(|| t.mbid.clone())
        })
        .collect();
    let kept = plan::keep(&artists);
    let tracks: Vec<_> = found
        .into_iter()
        .enumerate()
        .filter_map(|(index, track)| kept.contains(&index).then_some(track))
        .collect();
    if tracks.len() < plan::MIN_TRACKS {
        return answer(&slot, &[], Some("not_enough_history"));
    }
    answer(&slot, &tracks, None)
}
