use std::{num::NonZeroU64, time::UNIX_EPOCH};

use nntune_core::playback_custody::{self, CustodySnapshot, PlayClock, LEASE_PATH, RESOLVE_PATH};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use worker::{
    js_sys, wasm_bindgen::JsCast, worker_sys::FixedLengthStream, Fetcher, Response, ResponseBody,
};
use zeroize::Zeroizing;

use super::{
    private_browser_worker::{hex, now, service, Settings},
    CollectedBody, Config, Env, PgStore, StoreError, WorkerResult,
};
use crate::{
    handlers,
    private_playback::{PrivatePlayback, PrivateReceipt},
    storage_digest_read::custody::{PlaybackRoot, ResolvedPlayback},
};

fn root_secret(env: &Env) -> Option<Zeroizing<[u8; 32]>> {
    env.secret("PRIVATE_PLAYBACK_ROOT_KEY")
        .ok()
        .and_then(|value| hex(&Zeroizing::new(value.to_string())))
        .map(Zeroizing::new)
}

fn custody_secret(env: &Env) -> Option<Zeroizing<String>> {
    let secret = Zeroizing::new(
        env.secret(playback_custody::SECRET_BINDING)
            .ok()?
            .to_string(),
    );
    (secret.len() >= 32).then_some(secret)
}

pub(super) fn stream_service(env: &Env) -> WorkerResult<Fetcher> {
    service_fetcher(env, "STREAM")
}

pub(super) fn service_fetcher(env: &Env, name: &str) -> WorkerResult<Fetcher> {
    env.service(name).or_else(|error| {
        // workers-rs 0.9 only recognizes Fetcher, while deployed Workers
        // can expose the same service binding as ServiceStub.
        let binding = js_sys::Reflect::get(env.as_ref(), &name.into())?;
        if binding.is_object()
            && js_sys::Object::from(binding.clone()).constructor().name() == "ServiceStub"
            && js_sys::Reflect::get(&binding, &"fetch".into())?.is_function()
        {
            Ok(binding.unchecked_into())
        } else {
            Err(error)
        }
    })
}

pub(super) async fn play_open(
    env: &Env,
    open: &crate::protected_player::PlayOpen<'_>,
) -> Result<String, StoreError> {
    let body = serde_json::to_string(open).map_err(|_| StoreError)?;
    let secret = custody_secret(env).ok_or(StoreError)?;
    let mac = playback_custody::play_open_signature(secret.as_bytes(), body.as_bytes())
        .ok_or(StoreError)?;
    let authorization = format!(
        "{} {}",
        playback_custody::AUTH_SCHEME,
        mac.iter().map(|b| format!("{b:02x}")).collect::<String>()
    );
    let headers = worker::Headers::new();
    headers
        .set("authorization", &authorization)
        .and_then(|()| headers.set("content-type", "application/json"))
        .map_err(|_| StoreError)?;
    let mut init = worker::RequestInit::new();
    init.with_method(worker::Method::Post)
        .with_headers(headers)
        .with_body(Some(body.into()))
        .with_redirect(worker::RequestRedirect::Manual);
    let url = format!("https://nntune-stream{}", playback_custody::PLAY_OPEN_PATH);
    let reply = stream_service(env)
        .map_err(|_| StoreError)?
        .fetch(url, Some(init))
        .await
        .map_err(|_| StoreError)?;
    let mut reply = Response::try_from(reply).map_err(|_| StoreError)?;
    if reply.status_code() != 200 {
        return Err(StoreError);
    }
    let reply = reply.bytes().await.map_err(|_| StoreError)?;
    crate::protected_player::server_pub(&reply).ok_or(StoreError)
}

/// A range no file can satisfy: Stream looks the track up, then answers without a body or a meter
/// report.
const NO_BYTES_RANGE: &str = "bytes=18446744073709551615-";

fn native_hold(status: u16) -> Result<bool, StoreError> {
    match status {
        416 => Ok(true),
        404 => Ok(false),
        _ => Err(StoreError),
    }
}

pub(super) async fn native_stream_holds(
    env: &Env,
    track_id: &str,
    grant: &str,
) -> Result<bool, StoreError> {
    let headers = worker::Headers::new();
    headers
        .set("authorization", &format!("Bearer {grant}"))
        .and_then(|()| headers.set("range", NO_BYTES_RANGE))
        .map_err(|_| StoreError)?;
    let mut init = worker::RequestInit::new();
    init.with_headers(headers)
        .with_redirect(worker::RequestRedirect::Manual);
    let reply = stream_service(env)
        .map_err(|_| StoreError)?
        .fetch(format!("https://nntune-stream/play/{track_id}"), Some(init))
        .await
        .map_err(|_| StoreError)?;
    let reply = Response::try_from(reply).map_err(|_| StoreError)?;
    native_hold(reply.status_code())
}

pub(super) fn can_open(env: &Env) -> bool {
    super::private_browser_worker::enabled(env)
        && stream_service(env).is_ok()
        && custody_secret(env).is_some()
        && root_secret(env).is_some()
}

pub(super) fn relay_response(mut upstream: Response) -> WorkerResult<Response> {
    let Some(length) = upstream
        .headers()
        .get(playback_custody::RELAY_LENGTH_HEADER)?
    else {
        return Ok(upstream);
    };
    upstream
        .headers_mut()
        .delete(playback_custody::RELAY_LENGTH_HEADER)?;
    if !matches!(upstream.status_code(), 200 | 206) {
        return Ok(upstream);
    }

    let invalid = || worker::Error::RustError("invalid private media framing".into());
    let size = length
        .parse::<NonZeroU64>()
        .ok()
        .filter(|size| size.to_string() == length)
        .ok_or_else(invalid)?
        .get();
    upstream.headers_mut().set("content-length", &length)?;
    let (builder, body) = upstream.into_parts();
    let ResponseBody::Stream(body) = body else {
        return Err(invalid());
    };
    let fixed = if let Ok(size) = u32::try_from(size) {
        FixedLengthStream::new(size)
    } else {
        FixedLengthStream::new_big_int(js_sys::BigInt::from(size))
    }
    .map_err(worker::Error::from)?;
    // The SDK's HTTP body adapter discards the fixed-length stream size.
    Ok(builder.stream(body.pipe_through(fixed.unchecked_ref())))
}

#[cfg(all(target_arch = "wasm32", feature = "catalogue-playback-wasm-test"))]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn browser_media_response_test(
    upstream: worker::web_sys::Response,
) -> Result<worker::web_sys::Response, worker::Error> {
    let upstream = worker::HttpResponse::try_from(Response::from(upstream))?;
    relay_response(Response::try_from(upstream)?).map(Into::into)
}

#[cfg(all(target_arch = "wasm32", feature = "staging-body-wasm-test"))]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn browser_playback_ready_test(env: wasm_bindgen::JsValue) -> bool {
    can_open(&env.unchecked_into())
}

fn authentic(secret: &[u8], path: &str, bearer: &str, header: Option<&str>) -> bool {
    let signature = header
        .and_then(|header| header.strip_prefix(playback_custody::AUTH_SCHEME))
        .and_then(|header| header.strip_prefix(' '))
        .and_then(hex::<32>);
    playback_custody::signature(secret, path, bearer)
        .zip(signature)
        .is_some_and(|(expected, observed)| bool::from(expected.ct_eq(&observed)))
}

fn admitted_bearer<'a>(
    request: &handlers::Request,
    body: &'a CollectedBody,
    secret: &[u8],
) -> Option<&'a str> {
    if request.method != "POST" || request.cookie.is_some() {
        return None;
    }
    let CollectedBody::Complete(body) = body else {
        return None;
    };
    let bearer = std::str::from_utf8(body).ok()?;
    authentic(
        secret,
        &request.path,
        bearer,
        request.authorization.as_deref(),
    )
    .then_some(bearer)
}

pub(super) async fn dispatch(
    env: &Env,
    store: &PgStore,
    cfg: &Config,
    req: &handlers::Request,
    body: &CollectedBody,
) -> Option<WorkerResult<Response>> {
    if !matches!(req.path.as_str(), RESOLVE_PATH | LEASE_PATH) {
        return None;
    }
    let reply = serve(env, store, cfg, req, body).await;
    Some(reply.or_else(|_| fixed_response(503)))
}

fn fixed_response(status: u16) -> WorkerResult<Response> {
    let mut response = Response::empty()?.with_status(status);
    response
        .headers_mut()
        .set("cache-control", "private, no-store")?;
    Ok(response)
}

async fn serve(
    env: &Env,
    store: &PgStore,
    cfg: &Config,
    req: &handlers::Request,
    body: &CollectedBody,
) -> WorkerResult<Response> {
    let (Some(settings), Some(playback), Some(secret), Some(root)) = (
        Settings::load(env),
        service(cfg),
        custody_secret(env),
        root_secret(env),
    ) else {
        return fixed_response(404);
    };
    let Some(bearer) = admitted_bearer(req, body, secret.as_bytes()) else {
        return fixed_response(404);
    };
    let scope = settings.scope();
    let reply = super::with_deadline(
        async {
            let mut db = store.connect().await?;
            let Some(receipt) = playback
                .load_for_stream(&db, bearer, scope, now, cfg.headless_playback)
                .await?
            else {
                return Ok(None);
            };
            if req.path == LEASE_PATH {
                return Ok(Some(None));
            }
            let root = PlaybackRoot {
                version: settings.root_version,
                secret: &root,
            };
            let Some(resolved) = playback
                .resolve(&mut db, &receipt, bearer, &root, now)
                .await?
            else {
                return Ok(None);
            };
            let clock = PlayClock {
                slot: receipt.slot,
                duration_ms: receipt.relay().duration_ms,
            };
            Ok(Some(Some((project(&receipt, resolved, bearer)?, clock))))
        },
        4_500,
        StoreError,
    )
    .await;
    match reply {
        Ok(None) => fixed_response(404),
        Ok(Some(None)) => fixed_response(204),
        Ok(Some(Some((snapshot, clock)))) => {
            let mut response = Response::from_json(&snapshot)?;
            response
                .headers_mut()
                .set("cache-control", "private, no-store")?;
            for (name, value) in clock.headers() {
                response.headers_mut().set(name, &value)?;
            }
            Ok(response)
        }
        Err(_) => fixed_response(503),
    }
}

pub(crate) fn project(
    receipt: &PrivateReceipt,
    resolved: ResolvedPlayback,
    bearer: &str,
) -> Result<CustodySnapshot, StoreError> {
    let pins = resolved.read.playback_snapshot()?;
    let locator = resolved.media.locator();
    let snapshot = CustodySnapshot {
        bearer_sha256: Sha256::digest(bearer.as_bytes()).into(),
        catalogue_reference: PrivatePlayback::catalogue_reference(receipt),
        reference_id: pins.reference_id,
        identities: resolved.context.identities,
        map_id: pins.map_id,
        plaintext_len: pins.plaintext_len,
        plaintext_sha256: pins.plaintext_sha256,
        bucket: locator.bucket().into(),
        key: locator.key().into(),
        media_version: pins.media_version.into(),
        page_versions: pins.page_versions.to_vec(),
        usable_until_unix: pins
            .usable_until
            .duration_since(UNIX_EPOCH)
            .map_err(|_| StoreError)?
            .as_secs(),
        header: resolved.context.header.to_vec(),
        envelope_record: resolved.record.to_vec(),
        page_hashes: resolved.ordered_page_hashes,
    };
    snapshot.pins().ok_or(StoreError)?;
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_answer_says_whether_the_native_route_holds_a_track() {
        assert!(matches!(native_hold(416), Ok(true)));
        assert!(matches!(native_hold(404), Ok(false)));
        for status in [200, 206, 302, 401, 403, 500, 502, 503] {
            assert!(native_hold(status).is_err(), "{status}");
        }
    }

    #[test]
    fn custody_authentication_binds_the_operation_and_exact_bearer() {
        let secret = [42; 32];
        let bearer = "synthetic-bearer";
        let signature = playback_custody::signature(&secret, RESOLVE_PATH, bearer).unwrap();
        let hex = signature.iter().fold(String::new(), |mut hex, byte| {
            use std::fmt::Write;
            write!(&mut hex, "{byte:02x}").unwrap();
            hex
        });
        let header = format!("{} {hex}", playback_custody::AUTH_SCHEME);
        let mut req = handlers::Request {
            method: "POST".into(),
            path: RESOLVE_PATH.into(),
            cookie: None,
            origin: None,
            authorization: Some(header.clone()),
            stripe_signature: None,
            body: Vec::new(),
        };
        let body = CollectedBody::Complete(bearer.as_bytes().to_vec());
        assert_eq!(admitted_bearer(&req, &body, &secret), Some(bearer));
        assert!(admitted_bearer(&req, &CollectedBody::Oversized, &secret).is_none());
        req.cookie = Some("synthetic-cookie".into());
        assert!(admitted_bearer(&req, &body, &secret).is_none());
        req.cookie = None;
        req.method = "GET".into();
        assert!(admitted_bearer(&req, &body, &secret).is_none());
        assert!(authentic(&secret, RESOLVE_PATH, bearer, Some(&header)));
        assert!(!authentic(&secret, LEASE_PATH, bearer, Some(&header)));
        assert!(!authentic(
            &secret,
            RESOLVE_PATH,
            "different",
            Some(&header)
        ));
        assert!(!authentic(&secret, RESOLVE_PATH, bearer, None));
    }
}
