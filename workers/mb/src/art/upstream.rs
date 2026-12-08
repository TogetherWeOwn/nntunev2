use super::{only_replace, Image};
use crate::ArtistUrl;
use futures_util::{
    future::{join_all, Either},
    FutureExt, StreamExt,
};
use serde_json::Value;
use worker::{
    AbortController, Bucket, Date, Delay, Env, Error, Fetch, Headers, Request, RequestInit,
    RequestRedirect, Result, Url,
};

const USER_AGENT: &str = "nntune/2 ( https://nntune.com )";
const MAX_IMAGE_BYTES: usize = 2_000_000;
const MAX_JSON_BYTES: usize = 65_536;
/// How often one lane of an origin may start a request: R2 limits writes to
/// one key to one per second. Cover Art Archive serves static files; the
/// Wikimedia APIs ask for a steady, identified client, so they get fewer lanes.
const LANE_INTERVAL_MS: u64 = 1_250;
const COVER_LANES: u64 = 24;
const WIKI_LANES: u64 = 2;
/// How many lanes one look at the rate limit reads.
const LANES_PER_LOOK: u64 = 6;
/// A cover fetch that has not finished by then is dropped and asked again by
/// the API: a hung connection should cost a short wait, not eight seconds three
/// times. The Wikimedia lookups keep the longer limit.
const COVER_DEADLINE_S: u64 = 5;
const DOWNLOAD_DEADLINE_S: u64 = 8;
/// The longest one request waits for its slot before answering 429.
const MAX_WAIT_MS: u64 = 12_000;

fn unavailable() -> Error {
    Error::RustError("art source unavailable".into())
}

fn rate_limited() -> Error {
    Error::RateLimitExceeded("art source cooling down".into())
}

/// Waits for a free slot of an origin instead of refusing, so a page of
/// images loads in a few seconds rather than one image per interval. R2
/// conditional writes keep the spacing across Worker isolates. R2 allows one
/// write per second to a key, so an origin has several lanes, each used at
/// most once per `LANE_INTERVAL_MS`, and the origin's rate is the lane count
/// over that interval.
async fn throttle(bucket: &Bucket, origin: &str, lanes: u64) -> Result<()> {
    let started = Date::now().as_millis();
    loop {
        // A few neighbouring lanes from a random start, not all of them: one
        // round of reads instead of several (a Worker keeps six connections
        // open), and waiters spread over the lanes.
        let first = (worker::js_sys::Math::random() * lanes as f64) as u64;
        let states = join_all((0..LANES_PER_LOOK.min(lanes)).map(|offset| async move {
            let lane = (first + offset) % lanes;
            let key = format!("art/v1/rate/{origin}-{lane}");
            let previous = bucket.head(&key).await?;
            let free_at = previous
                .as_ref()
                .map_or(0, |object| object.uploaded().as_millis() + LANE_INTERVAL_MS);
            Ok::<_, Error>((free_at, key, previous))
        }))
        .await
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
        let now = Date::now().as_millis();
        let (mut free, busy): (Vec<_>, Vec<_>) = states
            .into_iter()
            .partition(|(free_at, ..)| *free_at <= now);
        if free.is_empty() {
            let soonest = busy.iter().map(|(free_at, ..)| *free_at).min();
            // Spread the waiters so they do not all wake on the same millisecond.
            let wait = soonest.ok_or_else(rate_limited)?.saturating_sub(now)
                + (worker::js_sys::Math::random() * 100.0) as u64;
            if now.saturating_sub(started) + wait > MAX_WAIT_MS {
                return Err(rate_limited());
            }
            Delay::from(std::time::Duration::from_millis(wait)).await;
            continue;
        }
        if now.saturating_sub(started) > MAX_WAIT_MS {
            return Err(rate_limited());
        }
        // A random free lane: waiters that all take the first one lose the
        // conditional write to each other and pay for every retry.
        let pick = (worker::js_sys::Math::random() * free.len() as f64) as usize;
        let (_, key, previous) = free.swap_remove(pick.min(free.len() - 1));
        let taken = bucket
            .put(&key, now.to_string())
            .only_if(only_replace(previous.as_ref()))
            .execute()
            .await?;
        if taken.is_some() {
            return Ok(());
        }
    }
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
        (Source::Cover, Some(host)) if host.ends_with(".archive.org") => path
            .split_once("/items/")
            .is_some_and(|(_, tail)| tail.starts_with("mbid-")),
        (Source::Wikidata, Some("www.wikidata.org")) => path == "/w/api.php",
        (Source::Commons, Some("commons.wikimedia.org")) => path == "/w/api.php",
        (Source::CommonsImage, Some("upload.wikimedia.org")) => {
            path.starts_with("/wikipedia/commons/")
        }
        (Source::CommonsImage, Some("thumb.wikimedia.org")) => {
            path.starts_with("/wikipedia/commons/thumb/")
        }
        _ => false,
    }
}

/// The body and the final URL after redirects.
async fn download(url: Url, source: Source, cap: usize) -> Result<Option<(Vec<u8>, Url)>> {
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
                    return Ok(Some((bytes, current)));
                }
                _ => return Err(unavailable()),
            }
        }
        Err(unavailable())
    };
    let limit = match source {
        Source::Cover => COVER_DEADLINE_S,
        _ => DOWNLOAD_DEADLINE_S,
    };
    let deadline = Delay::from(std::time::Duration::from_secs(limit));
    let outcome = futures_util::future::select(fetch.boxed_local(), deadline).await;
    controller.abort();
    match outcome {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err(unavailable()),
    }
}

async fn json(url: Url, source: Source) -> Result<Value> {
    let (bytes, _) = download(url, source, MAX_JSON_BYTES)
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
    (!filename.is_empty() && filename.len() <= 256 && !filename.contains('|'))
        .then(|| filename.into_owned())
}

fn linked_art(links: &[ArtistUrl]) -> Option<(Source, String)> {
    let pick = |relation, parse: fn(&str) -> Option<String>| {
        links
            .iter()
            .filter(|link| link.link_name == relation)
            .find_map(|link| parse(&link.url))
    };
    pick("image", commons_filename)
        .map(|name| (Source::Commons, name))
        .or_else(|| pick("wikidata", wikidata_qid).map(|qid| (Source::Wikidata, qid)))
}

async fn artist_filename(env: &Env, bucket: &Bucket, mbid: &str) -> Result<Option<String>> {
    let links = crate::http_layer::art_artist_links(env, mbid).await?;
    let qid = match linked_art(&links) {
        Some((Source::Commons, name)) => return Ok(Some(name)),
        Some((Source::Wikidata, qid)) => qid,
        _ => return Ok(None),
    };
    let mut url = Url::parse("https://www.wikidata.org/w/api.php")?;
    url.query_pairs_mut()
        .append_pair("action", "wbgetclaims")
        .append_pair("entity", &qid)
        .append_pair("property", "P18")
        .append_pair("format", "json");
    throttle(bucket, "wikidata", WIKI_LANES).await?;
    let result = json(url, Source::Wikidata).await?;
    // MediaWiki reports errors as HTTP 200 without `claims`; that is not "no image".
    if !result["claims"].is_object() {
        return Err(unavailable());
    }
    Ok(image_claim(&result))
}

/// The entity's image: a preferred claim over a normal one, a deprecated one
/// never, the first by name among equals.
fn image_claim(result: &Value) -> Option<String> {
    let mut found: Vec<(bool, &str)> = result["claims"]["P18"]
        .as_array()?
        .iter()
        .filter(|claim| claim["rank"] != "deprecated")
        .filter_map(|claim| {
            let name = claim["mainsnak"]["datavalue"]["value"].as_str()?;
            let usable = !name.is_empty() && name.len() <= 256 && !name.contains('|');
            usable.then_some((claim["rank"] != "preferred", name))
        })
        .collect();
    found.sort_unstable();
    found.first().map(|(_, name)| (*name).to_owned())
}

fn plain_text(markup: &str) -> String {
    let mut inside_tag = false;
    markup
        .chars()
        .filter(|&ch| match ch {
            '<' | '>' => {
                inside_tag = ch == '<';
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
    let credit = serde_json::json!({
        "author": author,
        "license": if license.is_empty() { code } else { &license },
        "source": format!("https://commons.wikimedia.org/?curid={pageid}"),
    });
    Some(credit.to_string())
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
    throttle(bucket, "commons", WIKI_LANES).await?;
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
    let bytes = download(Url::parse(raw)?, Source::CommonsImage, MAX_IMAGE_BYTES).await?;
    Ok(bytes.map(|(bytes, _)| Image {
        bytes,
        credit: Some(credit),
        revision: None,
    }))
}

pub async fn load(
    env: &Env,
    bucket: &Bucket,
    kind: &str,
    mbid: &str,
    size: &str,
) -> Result<Option<Image>> {
    if !crate::is_valid_mbid(mbid) || !matches!(size, "250" | "500" | "1200" | "original") {
        return Ok(None);
    }
    let mbid = mbid.to_ascii_lowercase();
    match kind {
        "artist" if size != "original" => return artist(env, bucket, &mbid, size).await,
        "release" | "release-group" => (),
        _ => return Ok(None),
    }
    let found = cover(bucket, kind, &mbid, size).await?;
    if found.is_some() || kind != "release" {
        return Ok(found);
    }
    // The release's own edition has no front cover: use the album's.
    match crate::http_layer::art_release_group(env, &mbid).await? {
        Some(group) => cover(bucket, "release-group", &group, size).await,
        None => Ok(None),
    }
}

async fn cover(bucket: &Bucket, kind: &str, mbid: &str, size: &str) -> Result<Option<Image>> {
    let suffix = if size == "original" {
        String::new()
    } else {
        format!("-{size}")
    };
    let url = Url::parse(&format!(
        "https://coverartarchive.org/{kind}/{mbid}/front{suffix}"
    ))?;
    let t0 = Date::now().as_millis();
    throttle(bucket, "cover-art-archive", COVER_LANES).await?;
    let t1 = Date::now().as_millis();
    let fetched = download(url, Source::Cover, MAX_IMAGE_BYTES).await;
    let t2 = Date::now().as_millis();
    worker::console_log!(
        "art_fill_probe kind={kind} size={size} wait_ms={} fetch_ms={} found={}",
        t1 - t0,
        t2 - t1,
        matches!(fetched, Ok(Some(_)))
    );
    Ok(fetched?.map(|(bytes, location)| Image {
        bytes,
        credit: None,
        revision: cover_revision(&location),
    }))
}

/// The Cover Art Archive image id in the final archive URL, for example
/// `.../mbid-<release>-<image id>_thumb250.jpg`.
fn cover_revision(location: &Url) -> Option<String> {
    let name = location.path_segments()?.next_back()?;
    let (stem, _) = name.split_once(['_', '.'])?;
    let id = stem.rsplit('-').next()?;
    let digits = (1..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit());
    (stem.starts_with("mbid-") && digits).then(|| id.to_owned())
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
    fn commons_images_allow_only_commons_media_paths() {
        let allowed = |url| trusted_url(Source::CommonsImage, &Url::parse(url).unwrap());
        assert!(allowed(
            "https://upload.wikimedia.org/wikipedia/commons/thumb/a/ab/Photo.jpg/250px-Photo.jpg"
        ));
        assert!(allowed(concat!(
            "https://thumb.wikimedia.org/wikipedia/commons/thumb/a/ab/Photo.jpg/250px-Photo.jpg",
            "?utm_source=commons.wikimedia.org"
        )));
        for url in [
            "https://thumb.wikimedia.org/wikipedia/commons/a/ab/Photo.jpg",
            "https://thumb.wikimedia.org/wikipedia/en/thumb/a/ab/Photo.jpg/250px-Photo.jpg",
            "https://thumb.wikimedia.org.example.test/wikipedia/commons/thumb/a/ab/Photo.jpg",
            "http://thumb.wikimedia.org/wikipedia/commons/thumb/a/ab/Photo.jpg",
            "https://user@thumb.wikimedia.org/wikipedia/commons/thumb/a/ab/Photo.jpg",
        ] {
            assert!(!allowed(url), "unexpectedly allowed {url}");
        }
    }

    #[test]
    fn cover_revision_is_the_archive_image_id() {
        let ok = "https://archive.org/download/mbid-76df3287-6cda-33eb-8e9a-044b5e15ffdd/mbid-76df3287-6cda-33eb-8e9a-044b5e15ffdd-829521842_thumb250.jpg";
        for (url, expected) in [
            (ok, Some("829521842")),
            (
                "https://ia800.us.archive.org/1/items/mbid-abc/mbid-abc-12.jpg",
                Some("12"),
            ),
            ("https://archive.org/download/mbid-abc/front.jpg", None),
            (
                "https://archive.org/download/mbid-abc/mbid-abc-x1_thumb250.jpg",
                None,
            ),
        ] {
            assert_eq!(
                cover_revision(&Url::parse(url).unwrap()).as_deref(),
                expected
            );
        }
    }

    #[test]
    fn the_wikidata_image_claim_prefers_preferred_and_skips_deprecated() {
        let claim = |rank: &str, name: &str| serde_json::json!({"rank": rank, "mainsnak": {"datavalue": {"value": name}}});
        let result = serde_json::json!({"claims": {"P18": [
            claim("deprecated", "A.jpg"),
            claim("normal", "C.jpg"),
            claim("normal", "B|x.jpg"),
            claim("preferred", "Z.jpg"),
            claim("normal", "B.jpg"),
        ]}});
        assert_eq!(image_claim(&result).as_deref(), Some("Z.jpg"));
        let normal = serde_json::json!({"claims": {"P18": [claim("normal", "C.jpg"), claim("normal", "B.jpg")]}});
        assert_eq!(image_claim(&normal).as_deref(), Some("B.jpg"));
        assert_eq!(image_claim(&serde_json::json!({"claims": {}})), None);
    }

    #[test]
    fn artist_artwork_uses_only_valid_mirror_relationships() {
        let link = |kind: &str, url: &str| ArtistUrl {
            url_mbid: String::new(),
            url: url.into(),
            link_name: kind.into(),
        };
        let wiki = "https://www.wikidata.org/wiki/Q42";
        let file = "https://commons.wikimedia.org/wiki/File:Artist%20Photo.jpg";
        assert!(linked_art(&[
            link("image", "https://example.test/wiki/File:Artist.jpg"),
            link("image", "https://commons.wikimedia.org/wiki/Artist.jpg"),
            link("wikidata", "https://www.wikidata.org/wiki/Q42x"),
            link("wikidata", "https://example.test/wiki/Q42"),
            link("streaming", wiki),
        ])
        .is_none());
        assert!(
            matches!(linked_art(&[link("wikidata", wiki)]), Some((Source::Wikidata, qid)) if qid == "Q42")
        );
        let both = [link("wikidata", wiki), link("image", file)];
        assert!(
            matches!(linked_art(&both), Some((Source::Commons, name)) if name == "Artist Photo.jpg")
        );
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
