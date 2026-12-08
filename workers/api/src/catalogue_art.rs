use super::*;
use crate::catalogue::{public_art_url, ART_PLACEHOLDER, ART_PUBLIC_PREFIX};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Release,
    Group,
    Artist,
}

#[derive(Clone, Copy)]
pub(super) struct Target<'a> {
    kind: Kind,
    mbid: &'a str,
}

impl<'a> Target<'a> {
    pub(super) fn path(path: &'a str) -> Option<Self> {
        let (section, rest) = path.strip_prefix("/v1/")?.split_once('/')?;
        let (mbid, operation) = rest.split_once('/')?;
        let kind = match (section, operation) {
            ("releases", "art") => Kind::Release,
            ("release-groups", "art") => Kind::Group,
            ("artists", "image") => Kind::Artist,
            _ => return None,
        };
        crate::catalogue::is_catalogue_mbid(mbid).then_some(Self { kind, mbid })
    }

    fn public_path(path: &str) -> Option<(Target<'_>, &str)> {
        let (kind, rest) = path.strip_prefix(ART_PUBLIC_PREFIX)?.split_once('/')?;
        let (mbid, size) = rest.split_once('/')?;
        let kind = match kind {
            "release" => Kind::Release,
            "release-group" => Kind::Group,
            "artist" => Kind::Artist,
            _ => return None,
        };
        (matches!(size, "250" | "500" | "1200") && crate::catalogue::is_catalogue_mbid(mbid))
            .then_some((Target { kind, mbid }, size))
    }

    fn service_path(self) -> &'static str {
        match self.kind {
            Kind::Release => "release",
            Kind::Group => "release-group",
            Kind::Artist => "artist",
        }
    }
}

pub(super) fn origin(env: &Env) -> Option<String> {
    env_string(env, "ART_PUBLIC_ORIGIN").filter(|origin| {
        env_string(env, "ART_ENABLED").as_deref() == Some("1")
            && matches!(
                origin.as_str(),
                "https://art.nntune.com"
                    | "https://stream-staging.nntune.com"
                    | "https://stream.nntune.com"
            )
    })
}

fn selection(url: &url::Url, target: Target<'_>) -> Option<(&'static str, bool)> {
    let mut size = None;
    let mut credit = false;
    for (name, value) in url.query_pairs() {
        match name.as_ref() {
            "size" if size.is_none() => {
                size = Some(match value.as_ref() {
                    "250" => "250",
                    "500" => "500",
                    "1200" => "1200",
                    _ => return None,
                })
            }
            "credit" if !credit && value == "1" && target.kind == Kind::Artist => credit = true,
            _ => return None,
        }
    }
    Some((size.unwrap_or("500"), credit))
}

/// Subsonic cover art is limited to the private library the key can play.
async fn authorized_target(
    store: &PgStore,
    user: &str,
    policy: &crate::private_listening::PrivateListening,
    target: Target<'_>,
) -> Result<bool, StoreError> {
    let id = target.mbid.to_ascii_lowercase();
    PgStore::bounded(async {
        let db = store.connect().await?;
        let releases = crate::private_library::art_releases(&db, user, policy).await?;
        if releases.is_empty() || (target.kind == Kind::Release && !releases.contains(&id)) {
            return Ok(false);
        }
        let filter = match target.kind {
            Kind::Release => "mbid",
            Kind::Group => "release_group_mbid",
            Kind::Artist => "artist_mbid",
        };
        let mirror = store.connect_mirror().await?;
        mirror.query_typed_opt(
            &format!("SELECT 1 FROM mb_release WHERE {filter} = $1::text::uuid AND mbid = ANY($2::text[]::uuid[]) LIMIT 1"),
            &[(&id, Type::TEXT), (&releases, Type::TEXT_ARRAY)],
        ).await.map(|row| row.is_some()).map_err(|_| StoreError)
    }, TOTAL_TIMEOUT_MS).await
}

async fn fetch(env: &Env, target: Target<'_>, size: &str, mode: &str) -> WorkerResult<Response> {
    let url = format!(
        "https://nntune-mb/internal/art/{}/{}?size={size}{mode}",
        target.service_path(),
        target.mbid
    );
    let service = super::private_browser_custody::service_fetcher(env, "ART_MB")?;
    Response::try_from(service.fetch(url, None).await?)
}

const IMMUTABLE: &str = "public, max-age=2592000, immutable";
const PLACEHOLDER_IMAGE: &[u8] = include_bytes!("../assets/placeholder-artwork.png");

fn image_type(response: &Response) -> Option<String> {
    let mime = response.headers().get("content-type").ok()??;
    (response.status_code() == 200
        && matches!(mime.as_str(), "image/jpeg" | "image/png" | "image/webp"))
    .then_some(mime)
}

fn image_response(body: ResponseBody, mime: &str, cache: &str) -> WorkerResult<Response> {
    let mut response = Response::from_body(body)?;
    let headers = response.headers_mut();
    headers.set("content-type", mime)?;
    headers.set("cache-control", cache)?;
    headers.set("x-content-type-options", "nosniff")?;
    headers.set("cross-origin-resource-policy", "cross-origin")?;
    Ok(response)
}

const FILL_RETRIES: usize = 2;

/// Neither an image nor a confirmed "no cover": throttled, timed out or failed.
fn retryable(upstream: &WorkerResult<Response>) -> bool {
    match upstream {
        Ok(reply) => image_type(reply).is_none() && reply.status_code() != 404,
        Err(_) => true,
    }
}

fn placeholder(cache: &str) -> WorkerResult<Response> {
    image_response(
        ResponseBody::Body(PLACEHOLDER_IMAGE.to_vec()),
        "image/png",
        cache,
    )
}

/// Browsers keep an image a day. The edge keeps it a month: a cover changes
/// rarely, and a new key cannot be forced on a URL that names only the
/// entity and size.
const EDGE_IMAGE: &str = "public, max-age=86400, s-maxage=2592000";

/// Public artwork never opens a database connection. An edge hit costs
/// nothing downstream, and a miss reads (or fills) the R2 cache through the
/// MusicBrainz Worker. Only a real image or a confirmed "no cover" is kept at
/// the edge; a throttled or failed lookup must be asked again.
pub(super) async fn public(env: &Env, path: &str, method: Method) -> WorkerResult<Response> {
    let Some(origin) = origin(env).filter(|_| matches!(method, Method::Get | Method::Head)) else {
        return Response::empty().map(|response| response.with_status(404));
    };
    let mut response = if path == ART_PLACEHOLDER {
        placeholder(IMMUTABLE)?
    } else {
        let Some((target, size)) = Target::public_path(path) else {
            return Response::empty().map(|response| response.with_status(404));
        };
        let cache = worker::Cache::default();
        let key = format!("{origin}{path}");
        match cache.get(key.as_str(), false).await {
            // A cache hit has immutable headers, and the request wrapper adds its own.
            Ok(Some(hit)) => {
                let headers = hit.headers().clone();
                hit.with_headers(headers)
            }
            _ => {
                let (mut response, keep) = fill(env, target, size, &origin).await?;
                if keep {
                    let _ = cache.put(key.as_str(), response.cloned()?).await;
                }
                response
            }
        }
    };
    if method == Method::Head {
        response = response.into_parts().0.empty();
    }
    Ok(response)
}

/// The image (or placeholder) for one public key, and whether the edge may
/// keep it.
async fn fill(
    env: &Env,
    target: Target<'_>,
    size: &str,
    origin: &str,
) -> WorkerResult<(Response, bool)> {
    let mut upstream = fetch(env, target, size, "").await;
    // A burst of cold covers queues at the Cover Art Archive pacing, and the
    // MusicBrainz Worker answers 429 after its wait. Ask again rather than
    // leave a placeholder that the page keeps for a cover that exists.
    for _ in 0..FILL_RETRIES {
        if !retryable(&upstream) {
            break;
        }
        worker::Delay::from(std::time::Duration::from_millis(1_500)).await;
        upstream = fetch(env, target, size, "").await;
    }
    if let Some(mime) = upstream.as_ref().ok().and_then(image_type) {
        let mut image = upstream?;
        let bytes = image.bytes().await?;
        return Ok((
            image_response(ResponseBody::Body(bytes), &mime, EDGE_IMAGE)?,
            true,
        ));
    }
    let missing = matches!(&upstream, Ok(reply) if reply.status_code() == 404);
    let mut response = placeholder(if missing {
        "public, max-age=60"
    } else {
        "no-store"
    })?;
    response
        .headers_mut()
        .set("content-location", &format!("{origin}{ART_PLACEHOLDER}"))?;
    Ok((response, missing))
}

pub(super) async fn route<M, D, N>(
    ctx: &handlers::Ctx<'_, PgStore, M, D, N>,
    req: &handlers::Request,
    worker_req: &Request,
    env: &Env,
    target: Target<'_>,
    collected: &CollectedBody,
    trace: &str,
) -> WorkerResult<Response>
where
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let cors = |status| cors_headers(status, req.origin.as_deref(), &ctx.cfg.origin);
    let refuse = |error: handlers::Response| render(&error, &cors(error.status), trace);
    let Some(origin) = origin(env) else {
        return refuse(handlers::not_found());
    };
    if worker_req.method() == Method::Options {
        let mut response = Response::empty()?.with_status(204);
        for (name, value) in cors(204) {
            response.headers_mut().set(name, &value)?;
        }
        return Ok(response);
    }
    if worker_req.method() != Method::Get {
        return refuse(handlers::not_found());
    }
    if !matches!(collected, CollectedBody::Complete(bytes) if bytes.is_empty()) {
        return refuse(handlers::invalid_request());
    }
    let Some((size, credit)) = selection(&worker_req.url()?, target) else {
        return refuse(handlers::invalid_request());
    };
    if let Err(error) = handlers::catalogue_art_caller(ctx, req).await {
        return refuse(error);
    }
    // Members browse the whole catalogue, so every artwork route serves any
    // valid MBID. Images are public CAA and Commons files, and the caller is
    // already authenticated.
    let mode = if credit { "&credit=1" } else { "" };
    let upstream = fetch(env, target, size, mode).await;
    let mut response = if credit {
        match upstream {
            Ok(reply) if reply.status_code() == 200 => reply,
            Ok(reply) if reply.status_code() == 404 => return refuse(handlers::not_found()),
            _ => return refuse(handlers::unavailable()),
        }
    } else {
        // Only a clean "no image" is worth a minute of cache. A throttled or
        // failed lookup must not leave a placeholder behind for the browser.
        let missing = matches!(&upstream, Ok(reply) if reply.status_code() == 404);
        let (mut image, location) = match upstream.ok().filter(|image| image_type(image).is_some())
        {
            Some(image) => (
                image,
                public_art_url(&origin, target.service_path(), target.mbid, size),
            ),
            None => (
                placeholder(if missing {
                    "private, max-age=60"
                } else {
                    "private, no-store"
                })?,
                format!("{origin}{ART_PLACEHOLDER}"),
            ),
        };
        image.headers_mut().set("content-location", &location)?;
        image
    };
    for (name, value) in cors(200) {
        response.headers_mut().set(name, &value)?;
    }
    Ok(response)
}
pub(super) async fn subsonic(
    env: &Env,
    store: &PgStore,
    user: &str,
    policy: &crate::private_listening::PrivateListening,
    params: &str,
) -> WorkerResult<Response> {
    use nntune_subsonic::{endpoints::Params, envelope::code};
    let refuse = |code, message| {
        respond_document(&crate::subsonic_dispatch::render_error(
            params, code, message,
        ))
    };
    let query = Params::parse(params);
    let Some(id) = query.get("id").filter(|id| !id.is_empty()) else {
        return refuse(
            code::REQUIRED_PARAM_MISSING,
            "Required parameter is missing.",
        );
    };
    let (kind, mbid) = id
        .strip_prefix("artist:")
        .map_or((Kind::Release, id), |id| (Kind::Artist, id));
    if !crate::catalogue::is_catalogue_mbid(mbid) {
        return placeholder("private, max-age=60");
    }
    let size = match query.get("size").map(str::parse::<u32>).transpose() {
        Ok(None) => "500",
        Ok(Some(1..=250)) => "250",
        Ok(Some(251..=500)) => "500",
        Ok(Some(501..)) => "1200",
        _ => return refuse(code::GENERIC, "Invalid cover art size."),
    };
    let target = Target { kind, mbid };
    match authorized_target(store, user, policy, target).await {
        Ok(true) => {}
        Ok(false) => return refuse(code::NOT_FOUND, "Cover art not found."),
        Err(_) => return refuse(code::GENERIC, "Cover art unavailable."),
    }
    match fetch(env, target, size, "").await {
        Ok(response) if image_type(&response).is_some() => Ok(response),
        _ => placeholder("private, max-age=60"),
    }
}

fn artwork_fields(path: &str) -> Option<(&'static str, &'static str, &'static str)> {
    // A detail read is one segment: `/v1/tracks/{id}/lyrics` and the like carry no cover.
    let detail = |prefix: &str| path.strip_prefix(prefix).filter(|id| !id.contains('/'));
    match path {
        "/v1/artists" => Some(("artist", "mbid", "image_url")),
        "/v1/releases" => Some(("release", "mbid", "art_url")),
        "/v1/tracks" | "/v1/library" | "/api/library" => {
            Some(("release", "release_mbid", "art_url"))
        }
        _ if detail("/v1/artists/").is_some() => Some(("artist", "mbid", "image_url")),
        _ if detail("/v1/releases/").is_some() => Some(("release", "mbid", "art_url")),
        _ if detail("/v1/tracks/").is_some() => Some(("release", "release_mbid", "art_url")),
        _ => None,
    }
}

pub(super) fn advertise(origin: &str, path: &str, body: &mut serde_json::Value) {
    let Some((kind, key, field)) = artwork_fields(path) else {
        return;
    };
    let single = path.starts_with("/v1/tracks/");
    let rows = match body {
        serde_json::Value::Array(rows) => rows.as_mut_slice(),
        item if single => std::slice::from_mut(item),
        list if list["items"].is_array() => list["items"]
            .as_array_mut()
            .map(Vec::as_mut_slice)
            .unwrap_or_default(),
        detail => detail
            .get_mut(kind)
            .map(std::slice::from_mut)
            .unwrap_or_default(),
    };
    for row in rows {
        row[field] =
            public_art_url(origin, kind, row[key].as_str().unwrap_or_default(), "500").into();
    }
}

const COLOR_FIELD: &str = "cover_dominant_color";
const COLOR_BATCH: usize = 100;
const COLOR_DEADLINE_MS: u64 = 1_500;

/// Visits each catalogue row that carries a release cover colour, with the
/// key naming its release MBID.
fn color_rows(
    path: &str,
    body: &mut serde_json::Value,
    mut visit: impl FnMut(&mut serde_json::Map<String, serde_json::Value>, &'static str),
) {
    let (release, tracks) = match path {
        "/v1/releases" => (None, body.as_array_mut().map(|rows| (rows, "mbid"))),
        "/v1/tracks" => (None, body.as_array_mut().map(|rows| (rows, "release_mbid"))),
        detail
            if detail
                .strip_prefix("/v1/releases/")
                .is_some_and(|mbid| !mbid.contains('/')) =>
        {
            let Some(detail) = body.as_object_mut() else {
                return;
            };
            let mut release = None;
            let mut tracks = None;
            for (name, value) in detail.iter_mut() {
                match name.as_str() {
                    "release" => release = value.as_object_mut(),
                    "tracks" => tracks = value.as_array_mut().map(|rows| (rows, "release_mbid")),
                    _ => {}
                }
            }
            (release, tracks)
        }
        _ => return,
    };
    if let Some(release) = release {
        visit(release, "mbid");
    }
    if let Some((rows, key)) = tracks {
        for row in rows.iter_mut().filter_map(serde_json::Value::as_object_mut) {
            visit(row, key);
        }
    }
}

fn valid_color(value: &str) -> bool {
    value.len() == 7
        && value.starts_with('#')
        && value[1..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Release MBIDs in a catalogue body, unique and lowercase.
fn color_releases(path: &str, body: &mut serde_json::Value) -> Vec<String> {
    let mut releases = Vec::new();
    color_rows(path, body, |row, key| {
        let id = row
            .get(key)
            .and_then(serde_json::Value::as_str)
            .and_then(crate::catalogue::enrichment_key);
        if let Some(id) = id.filter(|id| !releases.contains(id)) {
            releases.push(id);
        }
    });
    releases
}

/// Sets every row's colour from the stored values; anything else is null.
fn apply_colors(path: &str, body: &mut serde_json::Value, colors: &HashMap<String, String>) {
    color_rows(path, body, |row, key| {
        let color = row
            .get(key)
            .and_then(serde_json::Value::as_str)
            .and_then(crate::catalogue::enrichment_key)
            .and_then(|id| colors.get(&id))
            .filter(|color| valid_color(color))
            .cloned();
        row.insert(COLOR_FIELD.into(), color.into());
    });
}

/// Reads stored colours from the artwork cache. It never decodes images;
/// any failure or timeout leaves those colours null.
async fn stored_colors(env: &Env, releases: &[String]) -> HashMap<String, String> {
    let Ok(service) = env.service("ART_MB") else {
        return HashMap::new();
    };
    let batches = releases.chunks(COLOR_BATCH).map(|batch| {
        let mut url = String::from("https://nntune-mb/internal/art/colors?");
        for (i, id) in batch.iter().enumerate() {
            if i > 0 {
                url.push('&');
            }
            url.push_str("release=");
            url.push_str(id);
        }
        let service = &service;
        async move {
            let mut reply = Response::try_from(service.fetch(url, None).await.ok()?).ok()?;
            if reply.status_code() != 200 {
                return None;
            }
            reply.json::<HashMap<String, String>>().await.ok()
        }
    });
    let all = async { Ok::<_, ()>(futures_util::future::join_all(batches).await) };
    let found = with_deadline(all, COLOR_DEADLINE_MS, ()).await;
    found.into_iter().flatten().flatten().flatten().collect()
}

/// Checks the route before reading artwork configuration from the Worker.
pub(super) fn response_origin(env: &Env, path: &str) -> Option<String> {
    artwork_fields(path)?;
    origin(env)
}

/// Advertises art URLs and cached cover colours using a single JSON pass.
pub(super) async fn decorate(
    env: &Env,
    origin: &str,
    path: &str,
    response: &mut handlers::Response,
) {
    let Ok(mut body) = serde_json::from_str::<serde_json::Value>(&response.body) else {
        return;
    };
    advertise(origin, path, &mut body);
    let releases = color_releases(path, &mut body);
    if !releases.is_empty() {
        let colors = stored_colors(env, &releases).await;
        apply_colors(path, &mut body, &colors);
    }
    response.body = body.to_string();
}

/// The mirror's names for `ids`; empty when the mirror cannot answer.
async fn mirror_releases(
    store: &PgStore,
    ids: &[String],
) -> Vec<crate::catalogue::LibraryReleaseHit> {
    if ids.is_empty() {
        return Vec::new();
    }
    let Ok(db) = store.connect_mirror().await else {
        return Vec::new();
    };
    let Ok(rows) = db
        .query_typed(
            crate::catalogue::library_releases_statement(),
            &[(&ids, Type::TEXT_ARRAY)],
        )
        .await
    else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| catalogue_library_release_from_row(row).ok())
        .collect()
}

pub(super) async fn enrich_private_entries(
    store: &PgStore,
    entries: &mut [crate::catalogue::LibraryEntry],
) {
    let mut ids: Vec<String> = entries
        .iter()
        .filter_map(|row| row.release_mbid.clone())
        .collect();
    ids.sort();
    ids.dedup();
    // One entry per release: a cached set would describe a member's library.
    let env = store.env.as_ref();
    let key = |id: &str| catalogue_cache::key(env, &format!("release/{id}"));
    let cached = futures_util::future::join_all(ids.iter().map(|id| async move {
        catalogue_cache::get::<crate::catalogue::LibraryReleaseHit>(key(id).as_deref()).await
    }))
    .await;
    let mut hits: Vec<_> = cached.into_iter().flatten().collect();
    ids.retain(|id| !hits.iter().any(|hit| hit.release_mbid == *id));
    let read = mirror_releases(store, &ids).await;
    futures_util::future::join_all(read.iter().map(|hit| async move {
        let ttl = catalogue_cache::LOOKUP_TTL_SECS;
        catalogue_cache::put(key(&hit.release_mbid).as_deref(), ttl, hit).await;
    }))
    .await;
    hits.extend(read);
    let releases: HashMap<_, _> = hits
        .into_iter()
        .map(|hit| (hit.release_mbid.clone(), hit))
        .collect();
    for entry in entries.iter_mut() {
        if let Some(hit) = entry.release_mbid.as_ref().and_then(|id| releases.get(id)) {
            entry.artist_mbid.clone_from(&hit.artist_mbid);
            entry.artist.clone_from(&hit.artist_name);
            entry.release.clone_from(&hit.title);
        }
    }
    name_compilation_performers(store, entries).await;
}

/// A compilation's tracks name their own performers, not Various Artists.
async fn name_compilation_performers(
    store: &PgStore,
    entries: &mut [crate::catalogue::LibraryEntry],
) {
    let various = |entry: &crate::catalogue::LibraryEntry| {
        entry.artist_mbid.as_deref() == Some(crate::catalogue::VARIOUS_ARTISTS_MBID)
    };
    let key = |id: &str| crate::catalogue::enrichment_key(id);
    let (mut releases, mut recordings) = (Vec::new(), Vec::new());
    for entry in entries.iter().filter(|entry| various(entry)) {
        releases.extend(entry.release_mbid.as_deref().and_then(key));
        recordings.extend(entry.recording_mbids.iter().filter_map(|id| key(id)));
    }
    if releases.is_empty() || recordings.is_empty() {
        return;
    }
    let Ok(db) = store.connect_mirror().await else {
        return;
    };
    let Ok(rows) = db
        .query_typed(
            crate::catalogue::library_track_artists_statement(),
            &[
                (&releases, Type::TEXT_ARRAY),
                (&recordings, Type::TEXT_ARRAY),
            ],
        )
        .await
    else {
        return;
    };
    let hits: Vec<_> = rows
        .iter()
        .filter_map(|row| super::catalogue_library_track_from_row(row).ok())
        .filter(|hit| {
            hit.artist_mbid
                .as_deref()
                .is_some_and(|id| id != crate::catalogue::VARIOUS_ARTISTS_MBID)
        })
        .collect();
    for entry in entries.iter_mut().filter(|entry| various(entry)) {
        let release = entry.release_mbid.as_deref().and_then(key);
        let hit = hits.iter().find(|hit| {
            Some(&hit.release_mbid) == release.as_ref()
                && entry
                    .recording_mbids
                    .iter()
                    .any(|id| key(id).as_ref() == Some(&hit.recording_mbid))
        });
        if let Some(hit) = hit {
            entry.album_artist_mbid =
                std::mem::replace(&mut entry.artist_mbid, hit.artist_mbid.clone());
            entry.album_artist = std::mem::replace(&mut entry.artist, hit.artist_name.clone());
        }
    }
}

#[cfg(test)]
mod color_tests {
    use super::*;
    use serde_json::json;

    const A: &str = "76df3287-6cda-33eb-8e9a-044b5e15ffdd";
    const B: &str = "11111111-2222-3333-4444-555555555555";

    fn stored() -> HashMap<String, String> {
        HashMap::from([
            (A.to_owned(), "#2080c0".to_owned()),
            (B.to_owned(), "none".to_owned()),
        ])
    }

    #[test]
    fn release_and_track_rows_share_the_release_colour() {
        let mut detail = json!({
            "release": {"mbid": A.to_ascii_uppercase(), "cover_dominant_color": null},
            "tracks": [{"release_mbid": A}, {"release_mbid": A}],
        });
        let path = format!("/v1/releases/{A}");
        assert_eq!(color_releases(&path, &mut detail), vec![A.to_owned()]);
        apply_colors(&path, &mut detail, &stored());
        assert_eq!(detail["release"][COLOR_FIELD], "#2080c0");
        assert_eq!(detail["tracks"][0][COLOR_FIELD], "#2080c0");
        assert_eq!(detail["tracks"][1][COLOR_FIELD], "#2080c0");

        let mut tracks = json!([{"release_mbid": A}, {"release_mbid": B}, {"release_mbid": "bad"}]);
        assert_eq!(
            color_releases("/v1/tracks", &mut tracks),
            vec![A.to_owned(), B.to_owned()]
        );
        apply_colors("/v1/tracks", &mut tracks, &stored());
        assert_eq!(tracks[0][COLOR_FIELD], "#2080c0");
        assert_eq!(
            tracks[1][COLOR_FIELD],
            json!(null),
            "marker is never served"
        );
        assert_eq!(tracks[2][COLOR_FIELD], json!(null));
    }

    #[test]
    fn missing_or_failed_lookups_are_null_and_other_routes_untouched() {
        let mut releases = json!([{"mbid": A, "cover_dominant_color": "#ffffff"}]);
        apply_colors("/v1/releases", &mut releases, &HashMap::new());
        assert_eq!(
            releases[0][COLOR_FIELD],
            json!(null),
            "a stale value is cleared"
        );
        for path in [
            "/v1/artists",
            &format!("/v1/releases/{A}/art"),
            "/v1/library",
        ] {
            let mut body = json!([{"mbid": A, "release_mbid": A}]);
            assert!(color_releases(path, &mut body).is_empty(), "{path}");
            apply_colors(path, &mut body, &stored());
            assert!(body[0].get(COLOR_FIELD).is_none(), "{path}");
        }
    }

    #[test]
    fn only_lowercase_six_digit_hex_is_served() {
        assert!(valid_color("#0a0b0c"));
        for bad in ["#0A0B0C", "0a0b0c", "#0a0b0", "none", "#0a0b0g", "#0a0b0c0"] {
            assert!(!valid_color(bad), "{bad}");
        }
    }
}
