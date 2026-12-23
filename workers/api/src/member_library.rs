use super::*;
use crate::preference_rows::{LibraryDraft, LibraryItem, LibraryKind, LIBRARY_MAX_ITEMS};

const MAX_MS: i64 = 253_402_300_799_000;
const MAX_TRACKS: usize = 2000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveBody {
    title: String,
    subtitle: String,
    art_path: Option<String>,
    track_ids: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportItem {
    kind: LibraryKind,
    id: String,
    title: String,
    subtitle: String,
    art_path: Option<String>,
    saved_at: i64,
    track_ids: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportBody {
    /// The sign-in whose items these are, as in an import of playlists.
    session_binding: Option<String>,
    items: Vec<ImportItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PinBody {
    pinned: bool,
}

fn text_ok(text: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&text.chars().count()) && !text.contains('\0')
}

fn draft(
    kind: LibraryKind,
    id: &str,
    saved_at: Option<i64>,
    body: SaveBody,
) -> Option<LibraryDraft> {
    let SaveBody {
        title,
        subtitle,
        art_path,
        track_ids,
    } = body;
    let art_ok = art_path.as_deref().is_none_or(|path| {
        path.starts_with('/') && !path.starts_with("//") && text_ok(path, 1, 512)
    });
    let track_ids = match (kind, track_ids) {
        (LibraryKind::Playlist, ids) => {
            let ids = ids.unwrap_or_default();
            if ids.len() > MAX_TRACKS || !ids.iter().all(|track| text_ok(track, 1, 128)) {
                return None;
            }
            Some(ids)
        }
        (_, None) => None,
        (_, Some(_)) => return None,
    };
    (art_ok && text_ok(&title, 1, 300) && text_ok(&subtitle, 0, 300)).then_some(LibraryDraft {
        kind,
        id: id.to_owned(),
        title,
        subtitle,
        art_path,
        saved_at,
        track_ids,
    })
}

fn answer<T: serde::Serialize>(value: &T) -> Response {
    match serde_json::to_string(value) {
        Ok(body) => serialized_json_response(200, body),
        Err(_) => internal(),
    }
}

/// Names the sign-in that the items are of. The cookie of another one can come, and go again, while the browser waits.
fn items_answer(claims: &SessionClaims, items: &[LibraryItem]) -> Response {
    answer(&serde_json::json!({ "items": items, "session_binding": session_binding(claims) }))
}

fn invalid() -> Response {
    validation_failed("invalid library item")
}

fn library_full() -> Response {
    let error = crate::api_error::ApiError::library_full("the library is full");
    Response {
        status: error.status,
        body: error.body_json(),
        set_cookie: None,
        retry_after: None,
        extra_headers: Vec::new(),
    }
}

/// Serde structs also accept positional arrays without this object check.
fn object_body<T: for<'de> Deserialize<'de>>(req: &Request) -> Option<T> {
    if req.body.iter().copied().find(|b| !b.is_ascii_whitespace()) != Some(b'{') {
        return None;
    }
    parse_body(req)
}

async fn current_covers<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    claims: &SessionClaims,
    mut items: Vec<LibraryItem>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let groups: Vec<&str> = (items.iter())
        .filter(|item| item.kind == LibraryKind::Album)
        .map(|item| item.id.as_str())
        .collect();
    let covers = shown_covers(ctx.store, ctx.cfg, &claims.user_id, None, &groups).await;
    for item in items.iter_mut().filter(|i| i.kind == LibraryKind::Album) {
        if let Some(release) = covers.get(&item.id) {
            let size = (item.art_path.as_deref())
                .and_then(|path| path.rsplit('/').next())
                .filter(|size| matches!(*size, "250" | "500" | "1200"))
                .unwrap_or("250");
            item.art_path = Some(format!("/v1/art/release/{release}/{size}"));
        }
    }
    items_answer(claims, &items)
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
    match ctx.store.library_list(&claims.user_id).await {
        Ok(items) => current_covers(ctx, &claims, items).await,
        Err(_) => unavailable(),
    }
}

/// A page that names its sign-in in the header writes only for that one. A page from before this names none.
async fn authenticate_write<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    expected: Option<&str>,
) -> Result<SessionClaims, Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let (claims, _) = preference_authenticate(ctx, req, true).await?;
    if expected.is_some() {
        require_session_binding(&claims, expected)?;
    }
    Ok(claims)
}

pub(super) async fn save<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    kind: LibraryKind,
    id: &str,
    expected: Option<&str>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let claims = match authenticate_write(ctx, req, expected).await {
        Ok(claims) => claims,
        Err(resp) => return resp,
    };
    let Some(draft) = object_body(req).and_then(|body| draft(kind, id, None, body)) else {
        return invalid();
    };
    match ctx.store.library_save(&claims.user_id, &draft).await {
        Ok(Some(item)) => answer(&item),
        Ok(None) => library_full(),
        Err(_) => unavailable(),
    }
}

pub(super) async fn remove<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    kind: LibraryKind,
    id: &str,
    expected: Option<&str>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let claims = match authenticate_write(ctx, req, expected).await {
        Ok(claims) => claims,
        Err(resp) => return resp,
    };
    match ctx.store.library_remove(&claims.user_id, kind, id).await {
        Ok(()) => json_response(200, serde_json::json!({})),
        Err(_) => unavailable(),
    }
}

pub(super) async fn pin<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    kind: LibraryKind,
    id: &str,
    expected: Option<&str>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let claims = match authenticate_write(ctx, req, expected).await {
        Ok(claims) => claims,
        Err(resp) => return resp,
    };
    let Some(PinBody { pinned }) = object_body(req) else {
        return validation_failed("invalid pin request");
    };
    match ctx
        .store
        .library_pin(&claims.user_id, kind, id, pinned)
        .await
    {
        Ok(Some(item)) => answer(&item),
        Ok(None) => not_found(),
        Err(_) => unavailable(),
    }
}

pub(super) async fn import<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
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
    let Some(ImportBody {
        session_binding,
        items,
    }) =
        object_body(req).filter(|body: &ImportBody| body.items.len() <= LIBRARY_MAX_ITEMS as usize)
    else {
        return invalid();
    };
    if session_binding.is_some() {
        if let Err(resp) = require_session_binding(&claims, session_binding.as_deref()) {
            return resp;
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut drafts = Vec::with_capacity(items.len());
    for item in items {
        let body = SaveBody {
            title: item.title,
            subtitle: item.subtitle,
            art_path: item.art_path,
            track_ids: item.track_ids,
        };
        let draft = draft(item.kind, &item.id, Some(item.saved_at), body);
        match draft {
            Some(draft)
                if crate::native_rest::is_library_id(&item.id)
                    && (0..=MAX_MS).contains(&item.saved_at)
                    && seen.insert((item.kind, item.id)) =>
            {
                drafts.push(draft)
            }
            _ => return invalid(),
        }
    }
    match ctx.store.library_import(&claims.user_id, &drafts).await {
        Ok(items) => current_covers(ctx, &claims, items).await,
        Err(_) => unavailable(),
    }
}
