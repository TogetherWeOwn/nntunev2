//! `/v1/me/hidden`: songs and artists a member has hidden. Cookie session
//! only, never an API key. The labels are what the member saw when they hid
//! the item, so the manage list needs no catalogue lookup.

use super::*;
use crate::preference_rows::{HiddenKind, HiddenRow};

pub(super) const PATH: &str = crate::native_rest::MEMBER_HIDDEN_PATH;
const MAX_LABEL_CHARS: usize = 200;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackBody {
    title: String,
    artist: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArtistBody {
    name: String,
}

fn label(text: &str, required: bool) -> Option<String> {
    let text = text.trim();
    let chars = text.chars().count();
    (chars <= MAX_LABEL_CHARS && (chars > 0 || !required)).then(|| text.to_owned())
}

fn list_body(rows: &[HiddenRow]) -> serde_json::Value {
    let of = |kind: HiddenKind| rows.iter().filter(move |row| row.kind == kind.as_str());
    serde_json::json!({
        "tracks": of(HiddenKind::Track)
            .map(|row| serde_json::json!({"id": row.mbid, "title": row.title, "artist": row.artist}))
            .collect::<Vec<_>>(),
        "artists": of(HiddenKind::Artist)
            .map(|row| serde_json::json!({"id": row.mbid, "name": row.title}))
            .collect::<Vec<_>>(),
    })
}

pub(super) async fn list<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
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
    match ctx.store.hidden_list(&claims.user_id).await {
        Ok(rows) => json_response(200, list_body(&rows)),
        Err(_) => unavailable(),
    }
}

/// `PUT` hides the item (a repeat refreshes its labels); `DELETE` unhides it.
/// Both are idempotent.
pub(super) async fn item<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let Some((kind, mbid)) = crate::native_rest::hidden_item_target(&req.path) else {
        return not_found();
    };
    let (claims, _) = match preference_authenticate(ctx, req, true).await {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    if req.method == "DELETE" {
        return match ctx.store.hidden_delete(&claims.user_id, kind, &mbid).await {
            Ok(()) => json_response(200, serde_json::json!({"hidden": false})),
            Err(_) => unavailable(),
        };
    }
    // Serde structs also accept positional arrays without this object check.
    if req.body.iter().copied().find(|b| !b.is_ascii_whitespace()) != Some(b'{') {
        return validation_failed("invalid hidden item");
    }
    let labels = match kind {
        HiddenKind::Track => parse_body::<TrackBody>(req)
            .and_then(|b| Some((label(&b.title, true)?, label(&b.artist, false)?))),
        HiddenKind::Artist => {
            parse_body::<ArtistBody>(req).and_then(|b| Some((label(&b.name, true)?, String::new())))
        }
    };
    let Some((title, artist)) = labels else {
        return validation_failed("invalid hidden item");
    };
    match ctx
        .store
        .hidden_put(&claims.user_id, kind, &mbid, &title, &artist, ctx.now)
        .await
    {
        Ok(true) => json_response(200, serde_json::json!({"hidden": true})),
        Ok(false) => validation_failed("too many hidden items"),
        Err(_) => unavailable(),
    }
}
