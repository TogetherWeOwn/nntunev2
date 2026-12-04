//! Worker runtime for the generic music source (161q). Dormant: the source
//! exists only when `REQUEST_FULFILMENT_ENABLED` is exactly `"1"` and the
//! Worker secrets `MUSIC_SOURCE_BASE_URL` and `MUSIC_SOURCE_API_KEY` are set
//! and valid. Nothing here logs the key, a URL or a response body.

use std::time::Duration;

use futures_util::future::{select, Either};
use futures_util::{Stream, StreamExt};
use nntune_music_source::client::MAX_RESPONSE_BYTES;
use nntune_music_source::transport::{HttpRequest, HttpResponse, Method, TransportError};
use nntune_music_source::{HttpMusicSource, HttpTransport, MusicSourceConfig};

pub const FLAG_VAR: &str = "REQUEST_FULFILMENT_ENABLED";
pub const BASE_URL_SECRET: &str = "MUSIC_SOURCE_BASE_URL";
pub const API_KEY_SECRET: &str = "MUSIC_SOURCE_API_KEY";

/// Why the source is unavailable. Fixed codes only, never a setting value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceUnavailable {
    Disabled,
    Unconfigured,
    InvalidConfig,
}

impl SourceUnavailable {
    pub fn code(self) -> &'static str {
        match self {
            Self::Disabled => "request_fulfilment_disabled",
            Self::Unconfigured => "music_source_unconfigured",
            Self::InvalidConfig => "music_source_invalid_config",
        }
    }
}

/// The pure gate over the three raw settings.
pub fn source_config(
    flag: Option<&str>,
    base_url: Option<&str>,
    api_key: Option<&str>,
) -> Result<MusicSourceConfig, SourceUnavailable> {
    if flag != Some("1") {
        return Err(SourceUnavailable::Disabled);
    }
    let base_url = base_url.filter(|s| !s.is_empty());
    let api_key = api_key.filter(|s| !s.is_empty());
    let (Some(base_url), Some(api_key)) = (base_url, api_key) else {
        return Err(SourceUnavailable::Unconfigured);
    };
    MusicSourceConfig::from_settings(base_url, api_key)
        .map_err(|_| SourceUnavailable::InvalidConfig)
}

/// Reads the gate from the Worker environment. The provider settings are
/// read only once the flag is on, so a retained secret stays untouched while
/// the feature is off.
pub fn source_config_from_env(env: &worker::Env) -> Result<MusicSourceConfig, SourceUnavailable> {
    let flag = env.var(FLAG_VAR).ok().map(|v| v.to_string());
    if flag.as_deref() != Some("1") {
        return Err(SourceUnavailable::Disabled);
    }
    let base_url = env.secret(BASE_URL_SECRET).ok().map(|v| v.to_string());
    let api_key = env.secret(API_KEY_SECRET).ok().map(|v| v.to_string());
    source_config(flag.as_deref(), base_url.as_deref(), api_key.as_deref())
}

/// The music source over the Workers fetch API, when switched on.
pub fn music_source(
    env: &worker::Env,
) -> Result<HttpMusicSource<WorkerTransport>, SourceUnavailable> {
    source_config_from_env(env).map(|config| HttpMusicSource::new(config, WorkerTransport))
}

/// `fetch` with a per-request deadline. Redirects are refused (manual mode
/// surfaces a 3xx, which the client maps to an error), so a request carrying
/// the bearer key never leaves the configured origin.
pub struct WorkerTransport;

/// A dropped fetch future does not cancel the request; abort on every exit.
pub(crate) struct AbortOnDrop(pub(crate) Option<worker::AbortController>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(controller) = self.0.take() {
            controller.abort();
        }
    }
}

async fn fetch(request: HttpRequest) -> Result<HttpResponse, TransportError> {
    let headers = worker::Headers::new();
    for (name, value) in &request.headers {
        headers
            .set(name, value)
            .map_err(|_| TransportError::Network)?;
    }
    let mut init = worker::RequestInit::new();
    init.with_method(match request.method {
        Method::Get => worker::Method::Get,
        Method::Post => worker::Method::Post,
    })
    .with_headers(headers)
    .with_redirect(worker::RequestRedirect::Manual);
    if let Some(body) = request.body {
        init.with_body(Some(
            worker::js_sys::Uint8Array::from(body.as_slice()).into(),
        ));
    }
    let req =
        worker::Request::new_with_init(&request.url, &init).map_err(|_| TransportError::Network)?;
    let controller = worker::AbortController::default();
    let signal = controller.signal();
    let _abort = AbortOnDrop(Some(controller));
    let mut response = worker::Fetch::Request(req)
        .send_with_signal(&signal)
        .await
        .map_err(|_| TransportError::Network)?;
    let headers = response.headers().entries().collect();
    let body = match response.stream() {
        Ok(stream) if !(300..400).contains(&response.status_code()) => {
            read_capped(stream, MAX_RESPONSE_BYTES).await?
        }
        // No body stream (for example 204), or a redirect that is never followed.
        _ => Vec::new(),
    };
    Ok(HttpResponse {
        status: response.status_code(),
        headers,
        body,
    })
}

/// Reads at most `cap + 1` bytes, so the client sees an oversized body as
/// too large without the Worker buffering all of it. Status and headers are
/// kept, so an oversized error body still carries its retry signal. The
/// caller's abort-on-drop cancels the unread rest.
async fn read_capped<S, E>(mut stream: S, cap: usize) -> Result<Vec<u8>, TransportError>
where
    S: Stream<Item = Result<Vec<u8>, E>> + Unpin,
{
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| TransportError::Network)?;
        let room = cap + 1 - body.len();
        if chunk.len() >= room {
            body.extend_from_slice(&chunk[..room]);
            return Ok(body);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

impl HttpTransport for WorkerTransport {
    async fn send(
        &self,
        request: HttpRequest,
        timeout_ms: u32,
    ) -> Result<HttpResponse, TransportError> {
        let deadline = worker::Delay::from(Duration::from_millis(timeout_ms.into()));
        match select(Box::pin(deadline), Box::pin(fetch(request))).await {
            Either::Left(_) => Err(TransportError::Timeout),
            Either::Right((result, _)) => result,
        }
    }

    async fn sleep_ms(&self, ms: u32) {
        worker::Delay::from(Duration::from_millis(ms.into())).await;
    }
}

/// Driven by `tests/music_source_transport_wasm.cjs` over a mocked `fetch`.
#[cfg(all(target_arch = "wasm32", feature = "staging-body-wasm-test"))]
mod wasm_test {
    use super::*;
    use worker::wasm_bindgen::{self, prelude::*};

    /// One keyed GET: `status:<code>:<body bytes>:<Retry-After>` or `error:<kind>`.
    #[wasm_bindgen]
    pub async fn music_source_transport_test(url: String, timeout_ms: u32) -> String {
        let request = HttpRequest {
            method: Method::Get,
            url,
            headers: vec![("Authorization".into(), "Bearer synthetic-key".into())],
            body: None,
        };
        match WorkerTransport.send(request, timeout_ms).await {
            Ok(r) => format!(
                "status:{}:{}:{}",
                r.status,
                r.body.len(),
                r.header("Retry-After").unwrap_or("-")
            ),
            Err(error) => format!("error:{error:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://source.example.com";

    #[test]
    fn stays_off_unless_the_flag_is_exactly_one() {
        for flag in [None, Some(""), Some("0"), Some("true"), Some(" 1")] {
            assert_eq!(
                source_config(flag, Some(URL), Some("k")).unwrap_err(),
                SourceUnavailable::Disabled
            );
        }
    }

    #[test]
    fn needs_both_url_and_key() {
        for (url, key) in [
            (None, Some("k")),
            (Some(URL), None),
            (Some(""), Some("k")),
            (Some(URL), Some("")),
        ] {
            assert_eq!(
                source_config(Some("1"), url, key).unwrap_err(),
                SourceUnavailable::Unconfigured
            );
        }
    }

    #[test]
    fn refuses_a_non_https_base_url() {
        assert_eq!(
            source_config(Some("1"), Some("http://source.example.com"), Some("k")).unwrap_err(),
            SourceUnavailable::InvalidConfig
        );
    }

    fn read(chunks: Vec<Result<Vec<u8>, ()>>, cap: usize) -> Result<Vec<u8>, TransportError> {
        crate::request_fulfilment::fixtures::block_on(read_capped(
            futures_util::stream::iter(chunks),
            cap,
        ))
    }

    #[test]
    fn a_stream_error_is_a_network_failure() {
        assert_eq!(
            read(vec![Ok(vec![1]), Err(())], 10).unwrap_err(),
            TransportError::Network
        );
    }

    #[test]
    fn builds_the_config_when_switched_on() {
        let key = "key-value-never-shown";
        let config =
            source_config(Some("1"), Some("https://source.example.com/"), Some(key)).unwrap();
        assert_eq!(config.base_url(), URL);
        let shown = format!("{config:?}");
        assert!(!shown.contains(key) && !shown.contains("source.example.com"));
    }
}
