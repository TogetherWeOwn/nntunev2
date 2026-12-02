//! Private artwork cache. Its only callers are Workers with a service binding.
mod upstream;
pub use upstream::load;

use image::{ImageFormat, ImageReader};
use std::io::Cursor;
use worker::{Bucket, Conditional, Date, Env, HttpMetadata, Object, Request, Response, Result};

const IMMUTABLE: &str = "private, max-age=2592000, immutable";
const MISS_MS: u64 = 3_600_000;
const BLOCKED: &str = "blocked";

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
}

fn validated_mime(bytes: &[u8]) -> Option<&'static str> {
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
    reader.decode().ok()?;
    Some(mime)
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
    image: Option<(Image, &'static str)>,
) -> Result<()> {
    let condition = only_replace(existing.as_ref());
    let put = match image {
        Some((image, mime)) => {
            let metadata: std::collections::HashMap<_, _> = image
                .credit
                .into_iter()
                .map(|value| ("credit".into(), value))
                .collect();
            bucket
                .put(key, image.bytes)
                .http_metadata(HttpMetadata {
                    content_type: Some(mime.into()),
                    cache_control: Some(IMMUTABLE.into()),
                    ..Default::default()
                })
                .custom_metadata(metadata)
        }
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
            let _ = serve(&req, &env, target).await;
            if size != "original" {
                worker::Delay::from(std::time::Duration::from_millis(1_250)).await;
            }
        }
    });
    status(202, "private, no-store").map(Some)
}

pub(super) async fn serve(req: &Request, env: &Env, target: Target<'_>) -> Result<Response> {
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
    let mut cached = false;
    for (name, value) in url.query_pairs() {
        match name.as_ref() {
            "size" if size.is_none() => size = Some(value),
            "cached" if !cached && value == "1" => cached = true,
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

    if cached && (credit || size == "original") {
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
        miss if cached
            || miss
                .as_ref()
                .is_some_and(|object| cached_miss(object, Date::now().as_millis())) =>
        {
            return status(404, "private, max-age=60");
        }
        miss => miss,
    };
    let image = match upstream::load(env, &bucket, target.kind_path(), target.mbid, size).await {
        Ok(image) => image,
        Err(worker::Error::RateLimitExceeded(_)) => return status(429, "private, no-store"),
        Err(_) => return status(503, "private, no-store"),
    };
    let image = image.and_then(|image| validated_mime(&image.bytes).map(|mime| (image, mime)));
    let found = image.is_some();
    cache_image(&bucket, &key, existing, image).await?;
    if found {
        match bucket.get(&key).execute().await? {
            Some(object) => render_image(object, credit),
            None => status(503, "private, no-store"),
        }
    } else {
        status(404, "private, max-age=60")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arbitrary_or_truncated_image_bytes_are_rejected() {
        assert_eq!(
            validated_mime(b"<svg xmlns='http://www.w3.org/2000/svg'/>"),
            None
        );
        assert_eq!(validated_mime(b"\xff\xd8\xff"), None);
    }
}
