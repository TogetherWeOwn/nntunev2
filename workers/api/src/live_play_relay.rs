//! `GET /internal/v1/live-play`: the Stream Worker's relay to the music
//! source's live bytes for a play the account has a live grant for. The grant
//! authorises the read; the source key stays here and never reaches Stream
//! or the client. Only the Stream service binding's host is served.

use std::{pin::Pin, task::Context, task::Poll, time::Duration};

use futures_util::future::{select, Either};
use futures_util::Stream;
use nntune_music_source::transport::HttpRequest;
use nntune_music_source::{live::live_request, JobId, MusicSourceConfig};

use crate::music_source_runtime::{source_config_from_env, AbortOnDrop};
use crate::play_grant::{verify_live, LiveGrant, PLAY_GRANT_SECRET_VAR};

pub const RELAY_PATH: &str = "/internal/v1/live-play";
const SERVICE_HOST: &str = "nntune-api";
/// The source holds a request open up to 25 s for the first bytes.
const OPEN_MS: u64 = 30_000;

/// The verified grant of a relay call, or 401.
pub(crate) fn grant_of(
    secret: &[u8],
    authorization: Option<&str>,
    now_unix: u64,
) -> Result<LiveGrant, u16> {
    authorization
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(|token| verify_live(token, secret, now_unix))
        .ok_or(401)
}

/// The checked source request for a verified grant, or 416 for a range the
/// source is never asked for.
pub(crate) fn plan(
    config: &MusicSourceConfig,
    grant: &LiveGrant,
    range: Option<&str>,
) -> Result<HttpRequest, u16> {
    let job = JobId::parse(&grant.source_job_id).map_err(|_| 401u16)?;
    live_request(config, &job, range).map_err(|_| 416u16)
}

/// The status Stream sees for the source's answer. A rejected source key is
/// never surfaced as such.
pub(crate) fn relayed_status(source: u16) -> u16 {
    match source {
        200 | 206 | 416 => source,
        404 | 410 => 404,
        429 | 500..=599 => 503,
        _ => 502,
    }
}

/// The response headers worth passing: the stable total and length, the
/// type, and the retry hint on a refusal.
pub(crate) const PASSED_HEADERS: [&str; 5] = [
    "content-type",
    "content-range",
    "content-length",
    "accept-ranges",
    "retry-after",
];

struct Guarded<S> {
    inner: Pin<Box<S>>,
    _abort: AbortOnDrop,
}

impl<S: Stream> Stream for Guarded<S> {
    type Item = S::Item;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

fn status_only(status: u16) -> worker::Result<worker::Response> {
    Ok(worker::Response::empty()?.with_status(status))
}

/// `lease_held` says whether the grant's play still holds a lease slot
/// (`None`: the check could not run). Every read re-checks it, so a play
/// that was replaced, ended or lapsed stops streaming at its next read.
pub(crate) async fn relay(
    req: &worker::Request,
    env: &worker::Env,
    lease_held: impl AsyncFnOnce(&LiveGrant) -> Option<bool>,
) -> worker::Result<worker::Response> {
    let on_service_host = req
        .url()
        .is_ok_and(|url| url.host_str() == Some(SERVICE_HOST));
    if !on_service_host || req.method() != worker::Method::Get {
        return status_only(404);
    }
    let header = |name| req.headers().get(name).ok().flatten();
    let secret = env
        .secret(PLAY_GRANT_SECRET_VAR)
        .ok()
        .map(|s| s.to_string());
    let (Some(secret), Ok(config)) = (secret, source_config_from_env(env)) else {
        return status_only(503);
    };
    let now = worker::Date::now().as_millis() / 1000;
    let grant = match grant_of(secret.as_bytes(), header("authorization").as_deref(), now) {
        Ok(grant) => grant,
        Err(status) => return status_only(status),
    };
    match lease_held(&grant).await {
        Some(true) => {}
        Some(false) => return status_only(401),
        None => return status_only(503),
    }
    let source = match plan(&config, &grant, header("range").as_deref()) {
        Ok(source) => source,
        Err(status) => return status_only(status),
    };
    let headers = worker::Headers::new();
    for (name, value) in &source.headers {
        headers.set(name, value)?;
    }
    let mut init = worker::RequestInit::new();
    init.with_method(worker::Method::Get)
        .with_headers(headers)
        .with_redirect(worker::RequestRedirect::Manual);
    let request = worker::Request::new_with_init(&source.url, &init)?;
    let controller = worker::AbortController::default();
    let signal = controller.signal();
    let abort = AbortOnDrop(Some(controller));
    let fetch = worker::Fetch::Request(request);
    let sent = fetch.send_with_signal(&signal);
    let deadline = worker::Delay::from(Duration::from_millis(OPEN_MS));
    let mut upstream = match select(Box::pin(deadline), Box::pin(sent)).await {
        Either::Right((Ok(response), _)) => response,
        _ => return status_only(503),
    };
    let status = relayed_status(upstream.status_code());
    let out = worker::Headers::new();
    for name in PASSED_HEADERS {
        if let Some(value) = upstream.headers().get(name)? {
            out.set(name, &value)?;
        }
    }
    out.set("cache-control", "private, no-store")?;
    if !matches!(status, 200 | 206) {
        return Ok(worker::Response::empty()?
            .with_status(status)
            .with_headers(out));
    }
    let body = Guarded {
        inner: Box::pin(upstream.stream()?),
        _abort: abort,
    };
    Ok(worker::Response::from_stream(body)?
        .with_status(status)
        .with_headers(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::play_grant::{issue_live_at, LiveGrant};

    const SECRET: &[u8] = b"play-grant-test-secret-0123456789ab";
    const NOW: u64 = 1_800_000_000;

    fn config() -> MusicSourceConfig {
        MusicSourceConfig::from_settings("https://source.example", "source-key").unwrap()
    }

    fn bearer(job: &str, secret: &[u8]) -> String {
        let grant = LiveGrant {
            user_id: "svc_01".into(),
            track_id: "0a1b2c3d-0000-4000-8000-000000000001".into(),
            play_id: "private_browser_AAAAAAAAAAAAAAAAAAAAAA".into(),
            lease_epoch: 1,
            source_job_id: job.into(),
            exp_unix: NOW + 600,
        };
        let issued = issue_live_at(&grant, NOW, 600, Some(secret)).unwrap();
        format!("Bearer {}", issued.token)
    }

    #[test]
    fn a_valid_grant_reads_its_own_job_with_the_callers_range() {
        let header = bearer("job_7", SECRET);
        let grant = grant_of(SECRET, Some(&header), NOW).unwrap();
        let request = plan(&config(), &grant, Some("bytes=1048576-")).unwrap();
        assert_eq!(request.url, "https://source.example/v1/jobs/job_7/live");
        assert!(request
            .headers
            .contains(&("Authorization".into(), "Bearer source-key".into())));
        assert!(request
            .headers
            .contains(&("Range".into(), "bytes=1048576-".into())));
        // The read follows the signed job, whatever the caller sends.
        let other = bearer("job_8", SECRET);
        let grant = grant_of(SECRET, Some(&other), NOW).unwrap();
        let request = plan(&config(), &grant, None).unwrap();
        assert!(request.url.ends_with("/v1/jobs/job_8/live"));
    }

    #[test]
    fn a_grant_that_does_not_verify_never_reaches_the_source() {
        let header = bearer("job_7", SECRET);
        let forged = bearer("job_7", b"another-secret-0123456789abcdefgh");
        for (authorization, now) in [
            (None, NOW),
            (Some("job_7"), NOW),
            (Some(forged.as_str()), NOW),
            (Some(header.as_str()), NOW + 600),
        ] {
            assert_eq!(grant_of(SECRET, authorization, now).err(), Some(401));
        }
        let grant = grant_of(SECRET, Some(&header), NOW).unwrap();
        let multi = plan(&config(), &grant, Some("bytes=0-1,5-6"));
        assert_eq!(multi.err(), Some(416));
    }

    #[test]
    fn the_source_answer_maps_to_a_status_without_naming_the_source() {
        let statuses: Vec<_> = [200, 206, 416, 404, 410, 401, 403, 429, 500, 503, 302]
            .into_iter()
            .map(relayed_status)
            .collect();
        assert_eq!(
            statuses,
            [200, 206, 416, 404, 404, 502, 502, 503, 503, 503, 502]
        );
        assert!(PASSED_HEADERS.contains(&"content-range"));
        assert!(!PASSED_HEADERS
            .iter()
            .any(|h| h.contains("auth") || h.contains("cookie")));
    }
}
