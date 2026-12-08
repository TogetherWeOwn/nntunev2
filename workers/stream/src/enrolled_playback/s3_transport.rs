//! Version-pinned S3 GET over Worker Fetch.

use std::{
    fmt::Write as _,
    io,
    rc::Rc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chrono::DateTime;
use nntune_core::{
    digest_geometry::MAX_PAGE_ENCODED_LEN,
    digest_readback::{ReadbackBody, ReadbackPin},
    s3_locator::{valid_bucket, S3Binding},
};
use url::Url;
use worker::{
    js_sys::{self, Promise, Reflect, Uint8Array},
    wasm_bindgen::{closure::Closure, JsCast, JsValue},
    wasm_bindgen_futures::JsFuture,
    web_sys::{
        AbortController, Headers, ReadableStreamDefaultReader, Request, RequestInit,
        RequestRedirect, Response, WorkerGlobalScope,
    },
    Date,
};
use zeroize::Zeroizing;

use super::{
    read_observation::{log_storage_read, ReadObservation},
    S3Get, S3GetReply,
};
pub(super) use crate::s3_range_response::valid_version;
use crate::{
    grant::{hmac_sha256, sha256},
    s3_range_response::{read_exact, require_eof, validate_s3_range_metadata, S3RangeResponse},
};

const EMPTY_HASH: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// One independently provisioned provider and bucket. Supply a read-only S3
/// credential with GetObjectVersion authority for the configured bucket.
pub struct S3Reader {
    configuration: [u8; 16],
    bucket: String,
    endpoint: Url,
    region: String,
    access_key: String,
    secret_key: Zeroizing<String>,
    pub(super) observation: Option<Rc<ReadObservation>>,
    pub(super) trace: Option<String>,
}

impl S3Reader {
    /// Accept a canonical HTTPS origin for path-style S3 addressing.
    pub fn new(
        configuration: [u8; 16],
        bucket: String,
        endpoint: &str,
        region: String,
        access_key: String,
        secret_key: Zeroizing<String>,
    ) -> io::Result<Self> {
        let url = Url::parse(endpoint).map_err(|_| refused())?;
        if url.scheme() != "https"
            || endpoint.strip_suffix('/').unwrap_or(endpoint) != url.origin().ascii_serialization()
            || !valid_bucket(&bucket)
            || !(1..=64).contains(&region.len())
            || !region
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || !(1..=128).contains(&access_key.len())
            || !access_key.bytes().all(|b| b.is_ascii_alphanumeric())
            || !(1..=256).contains(&secret_key.len())
            || !secret_key.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(refused());
        }
        Ok(Self {
            configuration,
            bucket,
            endpoint: url,
            region,
            access_key,
            secret_key,
            observation: None,
            trace: None,
        })
    }

    pub(super) fn matches(&self, configuration: [u8; 16], bucket: &str) -> bool {
        self.configuration == configuration && self.bucket == bucket
    }

    pub async fn open(&self, get: S3Get<'_>) -> io::Result<S3GetReply<S3Body>> {
        let binding = get.locator.binding();
        let pin = binding.storage_pin().ok_or_else(refused)?;
        if !self.matches(get.configuration, get.locator.bucket())
            || get.range.start >= get.range.end
            || get.range.end > get.sealed_len
        {
            return Err(refused());
        }

        let range = format!("bytes={}-{}", get.range.start, get.range.end - 1);
        let (response, abort) = self
            .fetch(get.locator.key(), binding, Some(&range), get.usable_until)
            .await?;
        let status = response.status();
        let headers = response.headers();
        let content_range = headers.get("content-range").map_err(|_| refused())?;
        let content_length = length(&headers)?;
        let observed = matches_binding(&headers, binding)?.then_some(binding);
        let remaining = validate_s3_range_metadata(
            get.sealed_len,
            get.range,
            get.locator.binding(),
            S3RangeResponse {
                status,
                content_range: content_range.as_deref(),
                content_length,
                binding: observed,
            },
        )
        .map_err(|_| refused())?;
        Ok(S3GetReply {
            status,
            version: Some(pin.into()),
            content_range,
            content_length,
            has_content_encoding: false,
            body: body(response, abort, remaining, self.observation.clone())?,
        })
    }

    /// Read one complete immutable digest page from the configured bucket.
    pub async fn page(
        &self,
        bucket: &str,
        pin: ReadbackPin<'_>,
        size: u32,
        until: SystemTime,
    ) -> io::Result<(String, Vec<u8>)> {
        let valid_key = pin
            .object_key
            .strip_prefix("media-digests/")
            .is_some_and(|key| {
                key.split('/').map(str::len).eq([32, 32, 32, 8])
                    && key
                        .bytes()
                        .all(|b| matches!(b, b'/' | b'0'..=b'9' | b'a'..=b'f'))
            });
        if !self.matches(pin.configuration, bucket)
            || !valid_key
            || !(1..=MAX_PAGE_ENCODED_LEN).contains(&size)
        {
            return Err(refused());
        }
        let version = pin.version.ok_or_else(refused)?;
        let binding = S3Binding::from_pin(bucket, version.into());
        // The route builds this key from validated object, map and page IDs.
        let (response, abort) = self.fetch(pin.object_key, &binding, None, until).await?;
        let headers = response.headers();
        if response.status() != 200
            || !matches_binding(&headers, &binding)?
            || headers
                .get("content-range")
                .map_err(|_| refused())?
                .is_some()
            || length(&headers)? != Some(u64::from(size))
        {
            return Err(refused());
        }
        let mut body = body(response, abort, u64::from(size), None)?;
        let mut live = || now() < until;
        let bytes = read_exact(&mut body, size as usize, &mut live)
            .await
            .map_err(|_| refused())?;
        require_eof(&mut body, &mut live)
            .await
            .map_err(|_| refused())?;
        Ok((version.into(), bytes))
    }

    async fn fetch(
        &self,
        key: &str,
        binding: &S3Binding,
        range: Option<&str>,
        until: SystemTime,
    ) -> io::Result<(Response, Deadline)> {
        let (key, query) = binding.read_request(key).ok_or_else(refused)?;
        let abort = Deadline::new(until)?;
        let path = format!("/{}/{key}", self.bucket);
        let host = &self.endpoint[url::Position::BeforeHost..url::Position::AfterPort];
        let date = DateTime::from_timestamp((Date::now().as_millis() / 1000) as i64, 0)
            .ok_or_else(refused)?
            .format("%Y%m%dT%H%M%SZ")
            .to_string();
        let authorization = self.authorization(host, &path, &query, range, &date);
        let headers = Headers::new().map_err(|_| refused())?;
        if let Some(range) = range {
            headers.set("range", range).map_err(|_| refused())?;
        }
        for (name, value) in [
            ("x-amz-content-sha256", EMPTY_HASH),
            ("x-amz-date", &date),
            ("authorization", &authorization),
            ("accept-encoding", "identity"),
        ] {
            headers.set(name, value).map_err(|_| refused())?;
        }

        let init = RequestInit::new();
        init.set_method("GET");
        init.set_headers(headers.as_ref());
        init.set_redirect(RequestRedirect::Manual);
        // No `cache` mode: the runtime would add unsigned `cache-control`
        // and `pragma` headers, and Kofra refuses unsigned object metadata.
        init.set_signal(Some(&abort.signal()));
        // Workers extension. Inspect the wire representation before taking its stream.
        if !Reflect::set(
            init.as_ref(),
            &"encodeResponseBody".into(),
            &"manual".into(),
        )
        .map_err(|_| refused())?
        {
            return Err(refused());
        }
        let mut url = format!("{}{path}", self.endpoint.origin().ascii_serialization());
        if !query.is_empty() {
            write!(url, "?{query}").map_err(|_| refused())?;
        }
        let request = Request::new_with_str_and_init(&url, &init).map_err(|_| refused())?;
        abort.check()?;
        let sent = Date::now().as_millis();
        let response: Response = JsFuture::from(abort.scope.fetch_with_request(&request))
            .await
            .map_err(|_| refused())?
            .dyn_into()
            .map_err(|_| refused())?;
        abort.check()?;
        log_storage_read(
            self.trace.as_deref(),
            if range.is_some() { "media" } else { "page" },
            response.status(),
            Date::now().as_millis().saturating_sub(sent),
            response
                .headers()
                .get("server-timing")
                .ok()
                .flatten()
                .as_deref(),
        );

        let headers = response.headers();
        let header = |name| headers.get(name).map_err(|_| refused());
        if response.redirected()
            || header("content-encoding")?.is_some()
            || header("transfer-encoding")?.is_some()
        {
            return Err(refused());
        }
        Ok((response, abort))
    }

    fn authorization(
        &self,
        host: &str,
        path: &str,
        query: &str,
        range: Option<&str>,
        date: &str,
    ) -> String {
        let mut canonical = format!("GET\n{path}\n{query}\nhost:{host}\n");
        let signed = if let Some(range) = range {
            let _ = writeln!(canonical, "range:{range}");
            "host;range;x-amz-content-sha256;x-amz-date"
        } else {
            "host;x-amz-content-sha256;x-amz-date"
        };
        let _ = write!(
            canonical,
            "x-amz-content-sha256:{EMPTY_HASH}\nx-amz-date:{date}\n\n{signed}\n{EMPTY_HASH}"
        );
        let day = &date[..8];
        let scope = format!("{day}/{}/s3/aws4_request", self.region);
        let digest = hex(&sha256(canonical.as_bytes()));
        let message = format!("AWS4-HMAC-SHA256\n{date}\n{scope}\n{digest}");
        let secret = Zeroizing::new(format!("AWS4{}", *self.secret_key));
        let key = Zeroizing::new(hmac_sha256(secret.as_bytes(), day.as_bytes()));
        let key = Zeroizing::new(hmac_sha256(key.as_ref(), self.region.as_bytes()));
        let key = Zeroizing::new(hmac_sha256(key.as_ref(), b"s3"));
        let key = Zeroizing::new(hmac_sha256(key.as_ref(), b"aws4_request"));
        let signature = hex(&hmac_sha256(key.as_ref(), message.as_bytes()));
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}",
            self.access_key
        )
    }
}

pub(super) fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn length(headers: &Headers) -> io::Result<Option<u64>> {
    Ok(headers
        .get("content-length")
        .map_err(|_| refused())?
        .filter(|value| value.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|value| value.parse().ok()))
}

fn body(
    response: Response,
    abort: Deadline,
    remaining: u64,
    observation: Option<Rc<ReadObservation>>,
) -> io::Result<S3Body> {
    let stream = response.body().ok_or_else(refused)?;
    let reader = ReadableStreamDefaultReader::new(&stream).map_err(|_| refused())?;
    Ok(S3Body(Some(Body {
        abort,
        reader,
        chunk: None,
        remaining,
        observation,
        pending: None,
        started: false,
    })))
}

fn matches_binding(headers: &Headers, binding: &S3Binding) -> io::Result<bool> {
    let version = headers.get("x-amz-version-id").map_err(|_| refused())?;
    let etag = headers.get("etag").map_err(|_| refused())?;
    Ok(binding.matches_headers(etag.as_deref(), version.as_deref()))
}

fn refused() -> io::Error {
    io::Error::other("storage read refused")
}

pub(super) fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(Date::now().as_millis())
}

/// Keep one abort signal and timer from dispatch until EOF or drop, including
/// time spent between reads while playback resolves pages or writes plaintext.
pub(super) struct Deadline {
    controller: AbortController,
    scope: WorkerGlobalScope,
    timer: i32,
    _callback: Closure<dyn FnMut()>,
    until: SystemTime,
}

impl Deadline {
    pub(super) fn new(until: SystemTime) -> io::Result<Self> {
        let delay = until
            .duration_since(now())
            .map_err(|_| refused())?
            .as_millis();
        let delay = i32::try_from(delay)
            .ok()
            .filter(|&ms| ms > 0)
            .ok_or_else(refused)?;
        let controller = AbortController::new().map_err(|_| refused())?;
        let abort = controller.clone();
        let callback = Closure::once(move || abort.abort());
        let scope: WorkerGlobalScope = js_sys::global().unchecked_into();
        let timer = scope
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                callback.as_ref().unchecked_ref(),
                delay,
            )
            .map_err(|_| refused())?;
        Ok(Self {
            controller,
            scope,
            timer,
            _callback: callback,
            until,
        })
    }

    pub(super) fn signal(&self) -> worker::web_sys::AbortSignal {
        self.controller.signal()
    }

    pub(super) fn check(&self) -> io::Result<()> {
        if now() >= self.until || self.controller.signal().aborted() {
            return Err(refused());
        }
        Ok(())
    }
}

impl Drop for Deadline {
    fn drop(&mut self) {
        self.scope.clear_timeout_with_handle(self.timer);
        self.controller.abort();
    }
}

pub struct S3Body(Option<Body>);

struct Body {
    abort: Deadline,
    reader: ReadableStreamDefaultReader,
    chunk: Option<Uint8Array>,
    remaining: u64,
    observation: Option<Rc<ReadObservation>>,
    pending: Option<Promise>,
    started: bool,
}

impl ReadbackBody for S3Body {
    async fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        // Drop aborts a pending read and fences subsequent use after failure.
        let mut body = self.0.take().ok_or_else(refused)?;
        let count = body.read(dst).await?;
        self.0 = Some(body);
        Ok(count)
    }
}

impl Body {
    async fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        self.abort.check()?;
        if dst.is_empty() {
            return Ok(0);
        }
        while self.chunk.is_none() {
            let read = self.reader.read();
            if let Some(observation) = &self.observation {
                if !self.started {
                    self.started = true;
                    observation.started();
                }
                self.pending = Some(read.clone());
            }
            let item = JsFuture::from(read).await;
            self.pending = None;
            let item = item.map_err(|_| refused())?;
            self.abort.check()?;
            let field =
                |name: &str| Reflect::get(&item, &JsValue::from_str(name)).map_err(|_| refused());
            if field("done")?.as_bool().ok_or_else(refused)? {
                return if self.remaining == 0 {
                    if let Some(observation) = &self.observation {
                        observation.completed();
                    }
                    Ok(0)
                } else {
                    Err(refused())
                };
            }
            let chunk: Uint8Array = field("value")?.dyn_into().map_err(|_| refused())?;
            // A default stream reader can yield an empty value with done=false.
            // Only done signals EOF, and empty values leave the byte count intact.
            if chunk.length() == 0 {
                continue;
            }
            if u64::from(chunk.length()) > self.remaining {
                return Err(refused());
            }
            self.chunk = Some(chunk);
        }
        let chunk = self.chunk.take().ok_or_else(refused)?;
        let count = (dst.len().min(chunk.length() as usize)) as u32;
        chunk.subarray(0, count).copy_to(&mut dst[..count as usize]);
        self.remaining -= u64::from(count);
        if count < chunk.length() {
            self.chunk = Some(chunk.subarray(count, chunk.length()));
        }
        Ok(count as usize)
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        if let (Some(read), Some(observation)) = (self.pending.take(), &self.observation) {
            if self.abort.check().is_ok() {
                observation.abort_pending_read(read, &self.abort.controller);
            }
        }
        // Deadline drops next, clearing its timer and aborting if still live.
    }
}

#[cfg(feature = "s3-transport-fixture")]
#[path = "../../tests/fixtures/s3_transport_wasm.rs"]
mod fixture;
