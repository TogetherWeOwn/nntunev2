//! Private artwork cache. Its only callers are Workers with a service binding.
mod color;
mod upstream;
pub use upstream::load;

use image::{DynamicImage, ImageFormat, ImageReader};
use std::collections::HashMap;
use std::io::Cursor;
use worker::{Bucket, Conditional, Date, Env, HttpMetadata, Object, Request, Response, Result};

const IMMUTABLE: &str = "private, max-age=2592000, immutable";
const MISS_MS: u64 = 3_600_000;
const BLOCKED: &str = "blocked";
/// Release cover object metadata: written with the image, so replacing or
/// clearing the object replaces or clears the colour and revision too.
const COVER_COLOR: &str = "cover_color";
const COVER_REVISION: &str = "cover_revision";
const COLOR_BATCH: usize = 100;
const NO_COLOR: &str = "none";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Release,
    ReleaseGroup,
    Artist,
}

#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub kind: Kind,
    pub mbid: &'a str,
}

impl<'a> Target<'a> {
    pub(super) fn parse(path: &'a str) -> Option<Self> {
        let (kind, mbid) = path.strip_prefix("/internal/art/")?.split_once('/')?;
        let kind = match kind {
            "release" => Kind::Release,
            "release-group" => Kind::ReleaseGroup,
            "artist" => Kind::Artist,
            _ => return None,
        };
        super::is_valid_mbid(mbid).then_some(Self { kind, mbid })
    }

    fn kind_path(self) -> &'static str {
        match self.kind {
            Kind::Release => "release",
            Kind::ReleaseGroup => "release-group",
            Kind::Artist => "artist",
        }
    }

    fn key(self, size: &str) -> String {
        format!(
            "art/v1/{}/{}/{size}",
            self.kind_path(),
            self.mbid.to_ascii_lowercase()
        )
    }
}

pub struct Image {
    pub bytes: Vec<u8>,
    pub credit: Option<String>,
    /// Cover Art Archive image id of a front cover, if the URL has one.
    pub revision: Option<String>,
}

/// MIME type and decoded image of a bounded, fully decodable JPEG/PNG/WebP.
fn validated(bytes: &[u8]) -> Option<(&'static str, DynamicImage)> {
    let format = image::guess_format(bytes).ok()?;
    let mime = match format {
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Png => "image/png",
        ImageFormat::WebP => "image/webp",
        _ => return None,
    };
    let reader = || ImageReader::with_format(Cursor::new(bytes), format);
    let (width, height) = reader().into_dimensions().ok()?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 8_000_000 {
        return None;
    }
    let mut reader = reader();
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8_000);
    limits.max_image_height = Some(8_000);
    limits.max_alloc = Some(48_000_000);
    reader.limits(limits);
    Some((mime, reader.decode().ok()?))
}

/// Object metadata. Only the 250 px release front cover carries a colour,
/// computed once per write from the already decoded image.
fn object_metadata(
    target: Target<'_>,
    size: &str,
    image: &Image,
    decoded: &DynamicImage,
) -> HashMap<String, String> {
    let mut metadata = HashMap::new();
    if let Some(credit) = &image.credit {
        metadata.insert("credit".into(), credit.clone());
    }
    if target.kind != Kind::Release {
        return metadata;
    }
    if let Some(revision) = &image.revision {
        metadata.insert(COVER_REVISION.into(), revision.clone());
    }
    if size == "250" {
        let colour = color::dominant(decoded).unwrap_or_else(|| NO_COLOR.into());
        metadata.insert(COVER_COLOR.into(), colour);
    }
    metadata
}

/// The 250 px colour, served only when the advertised 500 px rendition is
/// cached from the same CAA revision (never with a placeholder or old cover).
fn served_color(
    source: Option<HashMap<String, String>>,
    advertised: Option<HashMap<String, String>>,
) -> Option<String> {
    let mut source = source?;
    let revision = source.get(COVER_REVISION)?;
    (advertised?.get(COVER_REVISION) == Some(revision))
        .then(|| source.remove(COVER_COLOR))?
        .filter(|colour| color::valid(colour))
}

/// Stored colours for up to [`COLOR_BATCH`] releases, from metadata heads only
/// (no fetch or decode). Pre-colour covers read null until next written.
pub(super) async fn colors(req: &Request, env: &Env) -> Result<Response> {
    if req.method() != worker::Method::Get
        || !env
            .var("ART_ENABLED")
            .is_ok_and(|value| value.to_string() == "1")
    {
        return status(404, "private, no-store");
    }
    let Some(releases) = color_query(&req.url()?) else {
        return status(400, "private, no-store");
    };
    let bucket = env.bucket("ART_CACHE")?;
    // A failed read omits only that release; its colour reads as null.
    let metadata = |mbid: &str, size: &'static str| {
        let key = Target {
            kind: Kind::Release,
            mbid,
        }
        .key(size);
        let bucket = &bucket;
        async move {
            let object = bucket.head(&key).await.ok()??;
            (object.size() > 0).then(|| object.custom_metadata().ok())?
        }
    };
    let heads = releases.iter().map(|mbid| async move {
        futures_util::future::join(metadata(mbid, "250"), metadata(mbid, "500")).await
    });
    let mut found = serde_json::Map::new();
    for (mbid, (source, advertised)) in releases
        .iter()
        .zip(futures_util::future::join_all(heads).await)
    {
        if let Some(colour) = served_color(source, advertised) {
            found.insert(mbid.clone(), colour.into());
        }
    }
    let mut response = Response::from_json(&found)?;
    response
        .headers_mut()
        .set("cache-control", "private, no-store")?;
    Ok(response)
}

/// Unique lowercase release MBIDs from repeated `release=` pairs.
fn color_query(url: &worker::Url) -> Option<Vec<String>> {
    let mut releases = Vec::new();
    for (name, value) in url.query_pairs() {
        if name != "release" || !super::is_valid_mbid(&value) {
            return None;
        }
        let mbid = value.to_ascii_lowercase();
        if !releases.contains(&mbid) {
            releases.push(mbid);
        }
    }
    (!releases.is_empty() && releases.len() <= COLOR_BATCH).then_some(releases)
}

pub(super) fn status(status: u16, cache: &str) -> Result<Response> {
    let mut response = Response::empty()?.with_status(status);
    response.headers_mut().set("cache-control", cache)?;
    Ok(response)
}

fn cached_miss(object: &Object, now: u64) -> bool {
    object.size() == 0
        && (now.saturating_sub(object.uploaded().as_millis()) < MISS_MS
            || object
                .custom_metadata()
                .is_ok_and(|meta| meta.contains_key(BLOCKED)))
}

fn render_image(object: Object, credit: bool) -> Result<Response> {
    if object.size() == 0 {
        return status(404, "private, max-age=60");
    }
    let mut response = if credit {
        let Some(value) = object.custom_metadata()?.remove("credit") else {
            return status(404, "private, max-age=60");
        };
        let credit: serde_json::Value = serde_json::from_str(&value)?;
        Response::from_json(&credit)?
    } else {
        let Some(body) = object.body() else {
            return status(503, "private, no-store");
        };
        let mut response = Response::from_stream(body.stream()?)?;
        let mime = object.http_metadata().content_type.unwrap_or_default();
        if !matches!(mime.as_str(), "image/jpeg" | "image/png" | "image/webp") {
            return status(503, "private, no-store");
        }
        response.headers_mut().set("content-type", &mime)?;
        response
    };
    response.headers_mut().set("cache-control", IMMUTABLE)?;
    response
        .headers_mut()
        .set("x-content-type-options", "nosniff")?;
    Ok(response)
}

fn only_replace(existing: Option<&Object>) -> Conditional {
    Conditional {
        etag_matches: existing.map(Object::etag),
        etag_does_not_match: existing.is_none().then(|| "*".into()),
        ..Default::default()
    }
}

async fn cache_image(
    bucket: &Bucket,
    key: &str,
    existing: Option<Object>,
    image: Option<(Vec<u8>, &'static str, HashMap<String, String>)>,
) -> Result<()> {
    let condition = only_replace(existing.as_ref());
    let put = match image {
        Some((bytes, mime, metadata)) => bucket
            .put(key, bytes)
            .http_metadata(HttpMetadata {
                content_type: Some(mime.into()),
                cache_control: Some(IMMUTABLE.into()),
                ..Default::default()
            })
            .custom_metadata(metadata),
        None => bucket.put(key, Vec::<u8>::new()),
    };
    put.only_if(condition).execute().await?;
    Ok(())
}

pub(super) fn prewarm(
    req: &Request,
    env: &Env,
    ctx: &worker::Context,
    target: Target<'_>,
) -> Result<Option<Response>> {
    if req.method() != worker::Method::Get
        || target.kind != Kind::Release
        || req.url()?.query() != Some("warm=1")
        || !env
            .var("ART_ENABLED")
            .is_ok_and(|value| value.to_string() == "1")
    {
        return Ok(None);
    }
    let env = env.clone();
    let path = req.path();
    ctx.wait_until(async move {
        let Some(target) = Target::parse(&path) else {
            return;
        };
        for size in ["250", "500", "1200", "original"] {
            let url = format!("https://nntune-mb{path}?size={size}");
            let Ok(req) = Request::new(&url, worker::Method::Get) else {
                return;
            };
            let _ = serve(&req, &env, None, target).await;
            if size != "original" {
                worker::Delay::from(std::time::Duration::from_millis(1_250)).await;
            }
        }
    });
    status(202, "private, no-store").map(Some)
}

pub(super) async fn serve(
    req: &Request,
    env: &Env,
    ctx: Option<&worker::Context>,
    target: Target<'_>,
) -> Result<Response> {
    if req.method() != worker::Method::Get
        || !env
            .var("ART_ENABLED")
            .is_ok_and(|value| value.to_string() == "1")
    {
        return status(404, "private, no-store");
    }
    let url = req.url()?;
    let mut size = None;
    let mut credit = false;
    for (name, value) in url.query_pairs() {
        match name.as_ref() {
            "size" if size.is_none() => size = Some(value),
            "credit" if !credit && value == "1" && target.kind == Kind::Artist => credit = true,
            _ => return status(400, "private, no-store"),
        }
    }
    let size = size.as_deref().unwrap_or("500");
    if !(matches!(size, "250" | "500" | "1200")
        || size == "original" && target.kind != Kind::Artist)
    {
        return status(400, "private, no-store");
    }

    let bucket = env.bucket("ART_CACHE")?;
    let key = target.key(size);
    let existing = if credit {
        bucket.head(&key).await?
    } else {
        bucket.get(&key).execute().await?
    };
    let existing = match existing {
        Some(object) if object.size() > 0 => return render_image(object, credit),
        miss if miss
            .as_ref()
            .is_some_and(|object| cached_miss(object, Date::now().as_millis())) =>
        {
            return status(404, "private, max-age=60");
        }
        miss => miss,
    };
    let started = Date::now().as_millis();
    let image = match upstream::load(env, &bucket, target.kind_path(), target.mbid, size).await {
        Ok(image) => image,
        Err(worker::Error::RateLimitExceeded(_)) => return status(429, "private, no-store"),
        Err(_) => return status(503, "private, no-store"),
    };
    let image = image.and_then(|image| {
        let (mime, decoded) = validated(&image.bytes)?;
        let metadata = object_metadata(target, size, &image, &decoded);
        Some((image.bytes, mime, metadata))
    });
    worker::console_log!(
        "art_store_probe kind={} size={size} upstream_and_decode_ms={}",
        target.kind_path(),
        Date::now().as_millis() - started
    );
    // The caller waits for the archive, not for our own write: the object is
    // stored after the reply, and a second request that arrives first only
    // fetches it again.
    let key_owned = key.clone();
    let stored = {
        let env = env.clone();
        let copy = image.clone();
        async move {
            if let Ok(bucket) = env.bucket("ART_CACHE") {
                let _ = cache_image(&bucket, &key_owned, existing, copy).await;
            }
        }
    };
    match image {
        Some((bytes, mime, _)) if !credit => {
            defer(ctx, stored).await;
            image_reply(bytes, mime)
        }
        Some(_) => {
            stored.await;
            match bucket.get(&key).execute().await? {
                Some(object) => render_image(object, credit),
                None => status(503, "private, no-store"),
            }
        }
        None => {
            defer(ctx, stored).await;
            status(404, "private, max-age=60")
        }
    }
}

/// After the reply when there is a request context, before it otherwise.
async fn defer(
    ctx: Option<&worker::Context>,
    work: impl std::future::Future<Output = ()> + 'static,
) {
    match ctx {
        Some(ctx) => ctx.wait_until(work),
        None => work.await,
    }
}

fn image_reply(bytes: Vec<u8>, mime: &str) -> Result<Response> {
    let mut response = Response::from_bytes(bytes)?;
    let headers = response.headers_mut();
    headers.set("content-type", mime)?;
    headers.set("cache-control", IMMUTABLE)?;
    headers.set("x-content-type-options", "nosniff")?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    const MBID: &str = "76df3287-6cda-33eb-8e9a-044b5e15ffdd";

    #[test]
    fn arbitrary_or_truncated_image_bytes_are_rejected() {
        assert!(validated(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_none());
        assert!(validated(b"\xff\xd8\xff").is_none());
    }

    fn cover(pixel: [u8; 4], format: ImageFormat) -> (Image, DynamicImage) {
        let bytes = color::tests::encode(&RgbaImage::from_pixel(250, 250, Rgba(pixel)), format);
        let (_, decoded) = validated(&bytes).unwrap();
        let image = Image {
            bytes,
            credit: None,
            revision: Some("829521842".into()),
        };
        (image, decoded)
    }

    #[test]
    fn colour_is_on_the_250_release_cover_and_served_only_with_its_500_revision() {
        let release = Target {
            kind: Kind::Release,
            mbid: MBID,
        };
        let (image, decoded) = cover([0x20, 0x80, 0xc0, 255], ImageFormat::Png);
        let metadata = object_metadata(release, "250", &image, &decoded);
        assert_eq!(metadata[COVER_COLOR], "#2080c0");
        let advertised = object_metadata(release, "500", &image, &decoded);
        assert_eq!(advertised.get(COVER_COLOR), None);
        assert_eq!(advertised[COVER_REVISION], metadata[COVER_REVISION]);
        let served = |a: Option<&HashMap<_, _>>| served_color(Some(metadata.clone()), a.cloned());
        assert_eq!(served(Some(&advertised)).as_deref(), Some("#2080c0"));
        let mut other = advertised.clone();
        other.insert(COVER_REVISION.into(), "1".into());
        assert_eq!(served(Some(&other)), None, "different 500 px revision");
        assert_eq!(served(Some(&HashMap::new())), None, "legacy 500 px");
        assert_eq!(served(None), None, "500 px missing or unreadable");
        let (clear, clear_decoded) = cover([9, 9, 9, 0], ImageFormat::Png);
        let marked = object_metadata(release, "250", &clear, &clear_decoded);
        assert_eq!(marked[COVER_COLOR], NO_COLOR);
        assert_eq!(served_color(Some(marked), Some(advertised)), None);
        for kind in [Kind::ReleaseGroup, Kind::Artist] {
            let target = Target { kind, mbid: MBID };
            assert!(object_metadata(target, "250", &image, &decoded).is_empty());
        }
    }

    #[test]
    fn lossy_and_lossless_fixtures_decode_once_for_validation_and_colour() {
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            let (_, decoded) = cover([0x40, 0x40, 0x40, 255], format);
            let colour = color::dominant(&decoded).unwrap();
            let close = (1..7)
                .step_by(2)
                .all(|i| (i32::from_str_radix(&colour[i..i + 2], 16).unwrap() - 0x40).abs() <= 4);
            assert!(color::valid(&colour) && close, "{format:?} {colour}");
        }
    }

    #[test]
    fn colour_queries_are_unique_valid_and_bounded() {
        let query = |q: &str| {
            color_query(
                &worker::Url::parse(&format!("https://nntune-mb/internal/art/colors?{q}")).unwrap(),
            )
        };
        let upper = MBID.to_ascii_uppercase();
        assert_eq!(
            query(&format!("release={MBID}&release={upper}")),
            Some(vec![MBID.to_owned()])
        );
        assert_eq!(query(""), None);
        assert_eq!(query("release=nope"), None);
        assert_eq!(query(&format!("release={MBID}&size=250")), None);
        let many = (0..=COLOR_BATCH)
            .map(|i| format!("release=00000000-0000-0000-0000-{i:012}"))
            .collect::<Vec<_>>();
        assert!(query(&many[..COLOR_BATCH].join("&")).is_some());
        assert_eq!(query(&many.join("&")), None);
    }
}
