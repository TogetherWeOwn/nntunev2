use std::ops::Deref;
use std::time::Duration;

use futures_util::future::{select, Either};
use futures_util::{Stream, StreamExt};
use nntune_music_source::client::MAX_RESPONSE_BYTES;
use nntune_music_source::record::Record;
use nntune_music_source::transport::{HttpRequest, HttpResponse, Method, TransportError};
use nntune_music_source::{HttpMusicSource, HttpTransport, MusicSourceConfig};
use worker::wasm_bindgen::JsCast;

pub const FLAG_VAR: &str = "REQUEST_FULFILMENT_ENABLED";
pub const BASE_URL_SECRET: &str = "MUSIC_SOURCE_BASE_URL";
pub const API_KEY_SECRET: &str = "MUSIC_SOURCE_API_KEY";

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

pub fn source_config_from_env(env: &worker::Env) -> Result<MusicSourceConfig, SourceUnavailable> {
    let flag = env.var(FLAG_VAR).ok().map(|v| v.to_string());
    if flag.as_deref() != Some("1") {
        return Err(SourceUnavailable::Disabled);
    }
    stored_config(env)
}

fn stored_config(env: &worker::Env) -> Result<MusicSourceConfig, SourceUnavailable> {
    let base_url = env.secret(BASE_URL_SECRET).ok().map(|v| v.to_string());
    let api_key = env.secret(API_KEY_SECRET).ok().map(|v| v.to_string());
    source_config(Some("1"), base_url.as_deref(), api_key.as_deref())
}

/// The source with `record`, also while fulfilment is off. It is only for closing starts.
pub fn closing_source<R: Record>(
    env: &worker::Env,
    record: R,
) -> Result<HttpMusicSource<SourceTransport, R>, SourceUnavailable> {
    let config = stored_config(env)?;
    let route = SourceRoute::from_env(env, &config)?;
    Ok(HttpMusicSource::new(config, SourceTransport(route)).recorded_in(record))
}

/// The app's only way to a private source Worker. Nothing else reaches it: its origin is logical.
pub const SOURCE_BINDING: &str = "SONARI";

/// Where source requests go: public fetch, or a preview's private source Worker through
/// `SOURCE_BINDING`, under a `.invalid` origin that DNS never answers.
#[derive(Clone)]
pub enum SourceRoute {
    Public,
    Bound {
        origin: String,
        service: worker::worker_sys::Fetcher,
    },
}

/// A `.invalid` base must be exactly `https://<site>-sonari.invalid` for this preview's own site,
/// with the binding present; the binding without that base is refused too. `Some` names the origin.
pub fn private_origin(
    base_url: &str,
    site_origin: Option<&str>,
    bound: bool,
) -> Result<Option<String>, SourceUnavailable> {
    let base = url::Url::parse(base_url).map_err(|_| SourceUnavailable::InvalidConfig)?;
    let host = base.host_str().unwrap_or_default();
    if !host.ends_with(".invalid") {
        return match bound {
            true => Err(SourceUnavailable::InvalidConfig),
            false => Ok(None),
        };
    }
    let site = site_origin
        .and_then(|origin| url::Url::parse(origin).ok())
        .and_then(|origin| {
            Some(
                origin
                    .host_str()?
                    .split('.')
                    .next()?
                    .strip_suffix("-web")?
                    .to_owned(),
            )
        });
    let exact = base.port().is_none()
        && base.path() == "/"
        && base_url == base.origin().ascii_serialization();
    match (site, exact, bound) {
        (Some(site), true, true) if host == format!("{site}-sonari.invalid") => {
            Ok(Some(base_url.to_owned()))
        }
        (_, _, false) => Err(SourceUnavailable::Unconfigured),
        _ => Err(SourceUnavailable::InvalidConfig),
    }
}

impl SourceRoute {
    pub fn from_env(
        env: &worker::Env,
        config: &MusicSourceConfig,
    ) -> Result<Self, SourceUnavailable> {
        let service = env.service(SOURCE_BINDING).ok();
        let site = env.var("TEST_SITE_ORIGIN").ok().map(|v| v.to_string());
        Ok(
            match private_origin(config.base_url(), site.as_deref(), service.is_some())? {
                None => Self::Public,
                Some(origin) => Self::Bound {
                    origin,
                    service: service.ok_or(SourceUnavailable::Unconfigured)?.into_rpc(),
                },
            },
        )
    }

    /// Sends through the route. A bound route refuses any other origin instead of fetching it.
    pub(crate) async fn send(
        &self,
        req: worker::Request,
        signal: &worker::AbortSignal,
    ) -> Result<worker::Response, ()> {
        let (origin, service) = match self {
            Self::Public => {
                return worker::Fetch::Request(req)
                    .send_with_signal(signal)
                    .await
                    .map_err(|_| ())
            }
            Self::Bound { origin, service } => (origin, service),
        };
        let url = req.url().map_err(|_| ())?;
        if url.origin().ascii_serialization() != *origin {
            return Err(());
        }
        let init = worker::web_sys::RequestInit::new();
        init.set_signal(Some(signal.deref()));
        let promise = service
            .fetch_with_init(req.inner(), &init)
            .map_err(|_| ())?;
        let response = worker::js_sys::futures::JsFuture::from(promise)
            .await
            .map_err(|_| ())?;
        let response: worker::web_sys::Response = response.dyn_into().map_err(|_| ())?;
        Ok(response.into())
    }
}

/// The music source, on its route. Wiring::from_env and any probe share this one constructor.
pub fn music_source(
    env: &worker::Env,
) -> Result<HttpMusicSource<SourceTransport>, SourceUnavailable> {
    let config = source_config_from_env(env)?;
    let route = SourceRoute::from_env(env, &config)?;
    Ok(HttpMusicSource::new(config, SourceTransport(route)))
}

/// The music source client's transport: `WorkerTransport`'s behaviour on the source's route.
#[derive(Clone)]
pub struct SourceTransport(pub SourceRoute);

pub struct WorkerTransport;

pub(crate) struct AbortOnDrop(pub(crate) Option<worker::AbortController>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(controller) = self.0.take() {
            controller.abort();
        }
    }
}

async fn fetch(request: HttpRequest, route: &SourceRoute) -> Result<HttpResponse, TransportError> {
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
        Method::Delete => worker::Method::Delete,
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
    let mut response = route
        .send(req, &signal)
        .await
        .map_err(|_| TransportError::Network)?;
    let headers = response.headers().entries().collect();
    let body = match response.stream() {
        Ok(stream) if !(300..400).contains(&response.status_code()) => {
            read_capped(stream, MAX_RESPONSE_BYTES).await?
        }
        _ => Vec::new(),
    };
    Ok(HttpResponse {
        status: response.status_code(),
        headers,
        body,
    })
}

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

async fn send_within(
    request: HttpRequest,
    timeout_ms: u32,
    route: &SourceRoute,
) -> Result<HttpResponse, TransportError> {
    let deadline = worker::Delay::from(Duration::from_millis(timeout_ms.into()));
    match select(Box::pin(deadline), Box::pin(fetch(request, route))).await {
        Either::Left(_) => Err(TransportError::Timeout),
        Either::Right((result, _)) => result,
    }
}

impl HttpTransport for WorkerTransport {
    async fn send(
        &self,
        request: HttpRequest,
        timeout_ms: u32,
    ) -> Result<HttpResponse, TransportError> {
        send_within(request, timeout_ms, &SourceRoute::Public).await
    }

    async fn sleep_ms(&self, ms: u32) {
        worker::Delay::from(Duration::from_millis(ms.into())).await;
    }
}

impl HttpTransport for SourceTransport {
    async fn send(
        &self,
        request: HttpRequest,
        timeout_ms: u32,
    ) -> Result<HttpResponse, TransportError> {
        send_within(request, timeout_ms, &self.0).await
    }

    async fn sleep_ms(&self, ms: u32) {
        worker::Delay::from(Duration::from_millis(ms.into())).await;
    }
}

#[cfg(all(target_arch = "wasm32", feature = "staging-body-wasm-test"))]
mod wasm_test {
    use super::*;
    use worker::wasm_bindgen::{self, prelude::*};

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
    fn refuses_a_non_https_base_url() {
        assert_eq!(
            source_config(Some("1"), Some("http://source.example.com"), Some("k")).unwrap_err(),
            SourceUnavailable::InvalidConfig
        );
    }

    #[test]
    fn only_this_previews_bound_sonari_origin_is_private() {
        use SourceUnavailable::{InvalidConfig, Unconfigured};
        let site = Some("https://ts-nntunev2-pr7-web.example.workers.dev");
        let own = "https://ts-nntunev2-pr7-sonari.invalid";
        assert_eq!(private_origin(own, site, true), Ok(Some(own.to_owned())));
        assert_eq!(private_origin(URL, None, false), Ok(None));
        assert_eq!(private_origin(URL, site, false), Ok(None));
        for (base, site, bound, refusal) in [
            (own, site, false, Unconfigured),
            (URL, site, true, InvalidConfig),
            (own, None, true, InvalidConfig),
            (
                "https://ts-nntunev2-pr8-sonari.invalid",
                site,
                true,
                InvalidConfig,
            ),
            (
                "https://ts-nntunev2-pr7-sonari.invalid/v1",
                site,
                true,
                InvalidConfig,
            ),
            (
                "https://ts-nntunev2-pr7-sonari.invalid:8443",
                site,
                true,
                InvalidConfig,
            ),
            ("https://other.invalid", site, true, InvalidConfig),
            (
                own,
                Some("https://ts-nntunev2-pr7-stream.example.workers.dev"),
                true,
                InvalidConfig,
            ),
        ] {
            assert_eq!(
                private_origin(base, site, bound),
                Err(refusal),
                "{base} {site:?} {bound}"
            );
        }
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
