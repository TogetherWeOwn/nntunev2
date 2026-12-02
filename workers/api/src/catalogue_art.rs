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
                "https://art.nntune.com" | "https://art-staging.nntune.com"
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

pub(super) async fn member_releases(
    store: &PgStore,
    user: &str,
    policy: Option<&crate::private_listening::PrivateListening>,
    private_only: bool,
) -> Result<Vec<String>, StoreError> {
    let db = store.connect().await?;
    let mut releases = if let Some(policy) = policy {
        crate::private_library::art_releases(&db, user, policy).await?
    } else {
        Vec::new()
    };
    if !private_only {
        let rows = db
            .query_typed(
                crate::catalogue::catalogue_member_releases_statement(),
                &[(&user, Type::TEXT)],
            )
            .await
            .map_err(|_| StoreError)?;
        for row in rows {
            let raw: String = row.try_get(0).map_err(|_| StoreError)?;
            releases.extend(crate::catalogue::enrichment_key(&raw));
        }
    }
    Ok(releases)
}

async fn authorized_target(
    store: &PgStore,
    user: &str,
    policy: Option<&crate::private_listening::PrivateListening>,
    target: Target<'_>,
    private_only: bool,
) -> Result<bool, StoreError> {
    let id = target.mbid.to_ascii_lowercase();
    PgStore::bounded(async {
        let releases = member_releases(store, user, policy, private_only).await?;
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
    Response::try_from(env.service("ART_MB")?.fetch(url, None).await?)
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

fn placeholder(cache: &str) -> WorkerResult<Response> {
    image_response(
        ResponseBody::Body(PLACEHOLDER_IMAGE.to_vec()),
        "image/png",
        cache,
    )
}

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
        let hit = fetch(env, target, size, "&cached=1").await.ok();
        match hit.and_then(|image| image_type(&image).map(|mime| (image, mime))) {
            Some((image, mime)) => image_response(image.into_parts().1, &mime, IMMUTABLE)?,
            None => {
                let mut response = placeholder("public, max-age=60")?;
                response
                    .headers_mut()
                    .set("content-location", &format!("{origin}{ART_PLACEHOLDER}"))?;
                response
            }
        }
    };
    if method == Method::Head {
        response = response.into_parts().0.empty();
    }
    Ok(response)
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
    let user = match handlers::catalogue_art_caller(ctx, req).await {
        Ok(user) => user,
        Err(error) => return refuse(error),
    };
    let policy = ctx.cfg.private_listening.as_ref();
    match authorized_target(ctx.store, &user, policy, target, false).await {
        Ok(true) => {}
        Ok(false) => return refuse(handlers::not_found()),
        Err(_) => return refuse(handlers::unavailable()),
    }
    let mode = if credit { "&credit=1" } else { "" };
    let upstream = fetch(env, target, size, mode).await;
    let mut response = if credit {
        match upstream {
            Ok(reply) if reply.status_code() == 200 => reply,
            Ok(reply) if reply.status_code() == 404 => return refuse(handlers::not_found()),
            _ => return refuse(handlers::unavailable()),
        }
    } else {
        let (mut image, location) = match upstream.ok().filter(|image| image_type(image).is_some())
        {
            Some(image) => (
                image,
                public_art_url(&origin, target.service_path(), target.mbid, size),
            ),
            None => (
                placeholder("private, max-age=60")?,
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

#[cfg(all(target_arch = "wasm32", feature = "staging-body-wasm-test"))]
#[wasm_bindgen::prelude::wasm_bindgen]
pub async fn artwork_public_test(
    request: worker::web_sys::Request,
    env: wasm_bindgen::JsValue,
) -> Result<worker::web_sys::Response, wasm_bindgen::JsValue> {
    use wasm_bindgen::JsCast;
    let req = Request::from(request);
    Ok(public(&env.unchecked_into(), &req.path(), req.method())
        .await?
        .into())
}
