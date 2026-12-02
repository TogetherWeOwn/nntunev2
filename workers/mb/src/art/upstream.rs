use super::{only_replace, Image, Kind, Target};
use futures_util::{future::Either, FutureExt, StreamExt};
use serde_json::Value;
use std::time::Duration;
use worker::{
    AbortController, Bucket, Date, Delay, Env, Error, Fetch, Headers, Request, RequestInit,
    RequestRedirect, Result, Url,
};

const USER_AGENT: &str = "nntune/2 ( https://nntune.com )";
const MAX_IMAGE_BYTES: usize = 2_000_000;
const MAX_JSON_BYTES: usize = 65_536;
const MIN_INTERVAL_MS: u64 = 1_250;

fn unavailable() -> Error {
    Error::RustError("art source unavailable".into())
}

fn rate_limited() -> Error {
    Error::RateLimitExceeded("art source cooling down".into())
}

/// R2 conditional writes serialize cold requests across Worker isolates. A busy origin
/// returns a retryable result so a burst cannot queue unbounded upstream work.
async fn throttle(bucket: &Bucket, origin: &str) -> Result<()> {
    let key = format!("art/v1/rate/{origin}");
    let now = Date::now().as_millis();
    let previous = bucket.head(&key).await?;
    if previous
        .as_ref()
        .is_some_and(|object| now.saturating_sub(object.uploaded().as_millis()) < MIN_INTERVAL_MS)
    {
        return Err(rate_limited());
    }
    bucket
        .put(key, now.to_string())
        .only_if(only_replace(previous.as_ref()))
        .execute()
        .await?
        .ok_or_else(rate_limited)?;
    Ok(())
}

#[derive(Clone, Copy)]
enum Source {
    Cover,
    Wikidata,
    Commons,
    CommonsImage,
}

fn trusted_url(source: Source, url: &Url) -> bool {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    let path = url.path();
    match (source, url.host_str()) {
        (Source::Cover, Some("coverartarchive.org")) => {
            path.starts_with("/release/") || path.starts_with("/release-group/")
        }
        (Source::Cover, Some("archive.org")) => path.starts_with("/download/mbid-"),
        (Source::Cover, Some(host)) if host.ends_with(".archive.org") => {
            let item_path = path.split_once("/items/").map(|(_, tail)| tail);
            item_path.is_some_and(|tail| tail.starts_with("mbid-"))
        }
        (Source::Wikidata, Some("query.wikidata.org")) => path == "/sparql",
        (Source::Commons, Some("commons.wikimedia.org")) => path == "/w/api.php",
        (Source::CommonsImage, Some("upload.wikimedia.org")) => {
            path.starts_with("/wikipedia/commons/")
        }
        _ => false,
    }
}

async fn download(url: Url, source: Source, cap: usize) -> Result<Option<Vec<u8>>> {
    let controller = AbortController::default();
    let signal = controller.signal();
    let fetch = async {
        let mut current = url;
        for _ in 0..4 {
            if !trusted_url(source, &current) {
                return Err(unavailable());
            }
            let headers = Headers::new();
            headers.set("user-agent", USER_AGENT)?;
            let mut init = RequestInit::new();
            init.with_headers(headers)
                .with_redirect(RequestRedirect::Manual);
            let request = Request::new_with_init(current.as_str(), &init)?;
            let mut response = Fetch::Request(request).send_with_signal(&signal).await?;
            match response.status_code() {
                301 | 302 | 303 | 307 | 308 => {
                    let location = response
                        .headers()
                        .get("location")?
                        .ok_or_else(unavailable)?;
                    current = current.join(&location)?;
                }
                404 | 410 => return Ok(None),
                200 => {
                    let mut stream = response.stream()?;
                    let mut bytes = Vec::new();
                    while let Some(chunk) = stream.next().await {
                        let chunk = chunk?;
                        if chunk.len() > cap.saturating_sub(bytes.len()) {
                            return Ok(None);
                        }
                        bytes.extend(chunk);
                    }
                    return Ok(Some(bytes));
                }
                _ => return Err(unavailable()),
            }
        }
        Err(unavailable())
    };
    let deadline = Delay::from(Duration::from_secs(8));
    let outcome = futures_util::future::select(fetch.boxed_local(), deadline).await;
    controller.abort();
    match outcome {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err(unavailable()),
    }
}

async fn json(url: Url, source: Source) -> Result<Value> {
    let bytes = download(url, source, MAX_JSON_BYTES)
        .await?
        .ok_or_else(unavailable)?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn wikidata_qid(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    if !matches!(url.host_str()?, "www.wikidata.org" | "wikidata.org") {
        return None;
    }
    let qid = url
        .path()
        .strip_prefix("/wiki/")
        .or_else(|| url.path().strip_prefix("/entity/"))?;
    let digits = qid.strip_prefix('Q')?;
    (!digits.is_empty() && digits.len() <= 16 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| qid.to_owned())
}

fn commons_filename(raw: &str) -> Option<String> {
    let image = Url::parse(raw).ok()?;
    if image.host_str() != Some("commons.wikimedia.org") {
        return None;
    }
    let encoded = image
        .path()
        .strip_prefix("/wiki/File:")
        .or_else(|| image.path().strip_prefix("/wiki/Special:FilePath/"))?;
    let filename = percent_encoding::percent_decode_str(encoded)
        .decode_utf8()
        .ok()?;
    (!filename.is_empty() && filename.len() <= 256).then(|| filename.into_owned())
}

async fn artist_filename(env: &Env, bucket: &Bucket, mbid: &str) -> Result<Option<String>> {
    let links = crate::http_layer::art_artist_links(env, mbid).await?;
    if let Some(filename) = links
        .iter()
        .filter(|link| link.link_name == "image")
        .find_map(|link| commons_filename(&link.url))
    {
        return Ok(Some(filename));
    }
    let Some(qid) = links
        .iter()
        .filter(|link| link.link_name == "wikidata")
        .find_map(|link| wikidata_qid(&link.url))
    else {
        return Ok(None);
    };
    let query =
        format!("SELECT ?image WHERE {{ wd:{qid} wdt:P18 ?image . }} ORDER BY ?image LIMIT 1");
    let mut url = Url::parse("https://query.wikidata.org/sparql")?;
    url.query_pairs_mut()
        .append_pair("query", &query)
        .append_pair("format", "json");
    throttle(bucket, "wikidata").await?;
    let result = json(url, Source::Wikidata).await?;
    let rows = result["results"]["bindings"]
        .as_array()
        .ok_or_else(unavailable)?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    Ok(row["image"]["value"].as_str().and_then(commons_filename))
}

fn plain_text(markup: &str) -> String {
    let mut inside_tag = false;
    markup
        .chars()
        .filter(|&ch| match ch {
            '<' => {
                inside_tag = true;
                false
            }
            '>' => {
                inside_tag = false;
                false
            }
            _ => !inside_tag && !ch.is_control(),
        })
        .take(180)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn commons_credit(page: &Value, info: &Value) -> Option<String> {
    let metadata = &info["extmetadata"];
    let field = |key: &str| metadata[key]["value"].as_str().unwrap_or_default();
    let code = field("License");
    if !matches!(code, "cc0" | "cc-zero" | "pd" | "pdm")
        && !["cc-by-", "cc-by-sa-"].iter().any(|prefix| {
            code.strip_prefix(prefix)
                .is_some_and(|version| matches!(version, "1.0" | "2.0" | "2.5" | "3.0" | "4.0"))
        })
    {
        return None;
    }
    let pageid = page["pageid"].as_u64()?;
    let author = plain_text(field("Artist"));
    if code.starts_with("cc-by-") && author.is_empty() {
        return None;
    }
    let license = plain_text(field("LicenseShortName"));
    Some(
        serde_json::json!({
            "author": author,
            "license": if license.is_empty() { code } else { &license },
            "source": format!("https://commons.wikimedia.org/?curid={pageid}"),
        })
        .to_string(),
    )
}

async fn artist(env: &Env, bucket: &Bucket, mbid: &str, size: &str) -> Result<Option<Image>> {
    let Some(filename) = artist_filename(env, bucket, mbid).await? else {
        return Ok(None);
    };
    let mut url = Url::parse("https://commons.wikimedia.org/w/api.php")?;
    url.query_pairs_mut().extend_pairs([
        ("action", "query"),
        ("format", "json"),
        ("formatversion", "2"),
        ("prop", "imageinfo"),
        ("iiprop", "url|extmetadata"),
        ("iiurlwidth", size),
        ("iiextmetadatafilter", "License|LicenseShortName|Artist"),
        ("titles", &format!("File:{filename}")),
    ]);
    throttle(bucket, "commons").await?;
    let result = json(url, Source::Commons).await?;
    let pages = result["query"]["pages"]
        .as_array()
        .ok_or_else(unavailable)?;
    let Some(page) = pages.first() else {
        return Ok(None);
    };
    let info = &page["imageinfo"][0];
    let (Some(raw), Some(credit)) = (info["thumburl"].as_str(), commons_credit(page, info)) else {
        return Ok(None);
    };
    // Only the Commons upload host is allowed to supply bytes, including any redirect.
    let bytes = download(Url::parse(raw)?, Source::CommonsImage, MAX_IMAGE_BYTES).await?;
    Ok(bytes.map(|bytes| Image {
        bytes,
        credit: Some(credit),
    }))
}

pub async fn load(
    env: &Env,
    bucket: &Bucket,
    target: Target<'_>,
    size: &str,
) -> Result<Option<Image>> {
    let mbid = target.mbid.to_ascii_lowercase();
    if target.kind == Kind::Artist {
        return artist(env, bucket, &mbid, size).await;
    }
    let suffix = if size == "original" {
        String::new()
    } else {
        format!("-{size}")
    };
    let url = Url::parse(&format!(
        "https://coverartarchive.org/{}/{mbid}/front{suffix}",
        target.kind_path()
    ))?;
    throttle(bucket, "cover-art-archive").await?;
    Ok(download(url, Source::Cover, MAX_IMAGE_BYTES)
        .await?
        .map(|bytes| Image {
            bytes,
            credit: None,
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_fixed_art_origins_and_archive_item_paths_can_be_fetched() {
        let allowed = |url| trusted_url(Source::Cover, &Url::parse(url).unwrap());
        assert!(allowed(
            "https://ia123.us.archive.org/3/items/mbid-abc/front.jpg"
        ));
        assert!(!allowed(
            "https://archive.org.example.com/download/mbid-abc"
        ));
        assert!(!allowed("https://archive.org/download/some-other-item"));
        assert!(!allowed(
            "https://coverartarchive.org@localhost/release/123"
        ));
    }

    #[test]
    fn commons_credit_requires_a_supported_license() {
        let page = serde_json::json!({"pageid": 123});
        let mut info = serde_json::json!({"extmetadata": {
            "License": {"value":"cc-by-sa-4.0"}, "Artist": {"value":"<a href='https://example.test'>Author</a>"}
        }});
        let credit: Value = serde_json::from_str(&commons_credit(&page, &info).unwrap()).unwrap();
        assert_eq!(credit["author"], "Author");
        assert_eq!(credit["license"], "cc-by-sa-4.0");
        info["extmetadata"]["License"]["value"] = "cc-by-nc-4.0".into();
        assert!(commons_credit(&page, &info).is_none());
    }
}
