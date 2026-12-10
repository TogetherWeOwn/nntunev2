//! Workers runtime entry (wasm32 only): the public play fetch and the
//! per-user `NntpPool` Durable Object with its internal routes.
//!
//! - The Worker's public `fetch` serves `GET /play/{track_id}`
//!   ([`crate::play_route`]): the signed play grant is verified before any
//!   source is touched. Older grants serve ranges from the R2 popularity
//!   cache (`AUDIO_CACHE`). Private v4 grants serve encrypted ranges only
//!   with configured custody and a versioned reader. The client-written
//!   byte interval of the completed response is reported
//!   to the user's pool Durable Object ([`crate::delivered`]). A cache
//!   miss answers `502 upstream_unavailable`: the wasm NNTP play adapter
//!   lands with the operator provider wiring in the follow-up card (the
//!   portable adapter over [`crate::play`] is fixture-proven natively);
//!   everything else except the signed source callback is a `404`. The same
//!   follow-up owns grant-rejection meter signals on this path. The wasm fetch
//!   has no `Meter` sink yet, so an authenticated rejection emits nothing, where the
//!   portable core emits exactly one signal (see [`crate::play_route`]).
//! - `POST /probe` on the Durable Object runs one ingest probe batch
//!   ([`crate::probe`]); `POST /body` fetches one article body
//!   ([`crate::body`]); `POST /delivered` accounts one delivered-byte
//!   report into the per-play meter book ([`crate::delivered`],
//!   [`crate::meter_sink`]) persisted in DO storage; `POST /admit` debits the
//!   account's listening clock ([`crate::clock`], DO memory only) and may
//!   carry a delivered interval into the same book; the DO alarm
//!   flushes cumulative windows to the api Worker's signed internal
//!   endpoint over the `API` service binding until acked. There is no public
//!   route to any of them: callers reach the object through a Durable
//!   Object binding (`NNTP_POOL`, cross-script from the ingest Worker for
//!   probe/body; this Worker's own binding for delivered), addressed by
//!   `id_from_name(user_id)`, and the object refuses envelopes naming any
//!   other user.
//!
//! I/O objects belong to the Durable Object rather than to one request, so a
//! warm provider connection parked in the pool is reused by later requests.

use std::cell::{OnceCell, RefCell};
use std::pin::Pin;
use std::task::{Context as PollContext, Poll};
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use nntune_core::nntp::NntpClient;
use nntune_core::playback_custody;
use nntune_core::transports::WorkerTransport;
use worker::wasm_bindgen::{JsCast, JsValue};
use worker::{
    durable_object, event, js_sys, ByteStream, Context, Date, Delay, DurableObject, Env, Fetcher,
    Headers, Method, Range, Request, RequestInit, RequestRedirect, Response, Result, State,
};

use crate::api_error::ApiError;
use crate::body::{parse_body_request, run_body, BodyReply, MAX_BODY_REQUEST_BYTES};
use crate::clock::{self, parse_admit_request, AdmitReply, AdmitRequest, Clocks};
use crate::delivered::{parse_delivered_report, DeliveredInterval, MAX_DELIVERED_REQUEST_BYTES};
use crate::meter_sink::{self, MeterBook};
use crate::piece::{self, OpenPlays};
use crate::play_route::{self, MeteredBody, TRACK_MANIFEST_SUFFIX};
use crate::pool::Pool;
use crate::probe::{
    parse_request, run_probe, PoolProvider, ProbeError, ProbeReply, WallClock, MAX_PROBE_BODY_BYTES,
};
use crate::r2_play;
use crate::range::{self, RangeOutcome};
use crate::routes::{self, PoolAction, ProbeDecision, PublicRoute};
use nntune_logging::finish_worker_request;

/// Durable Object route for one probe batch.
pub const PROBE_PATH: &str = routes::PROBE_PATH;

/// Secret binding holding the play-grant HMAC key (`wrangler secret put
/// PLAY_GRANT_SECRET`). The `api` Worker signs grants with the same value
/// at issuance; this Worker only verifies.
const PLAY_GRANT_SECRET_BINDING: &str = "PLAY_GRANT_SECRET";
/// R2 popularity-cache binding ([`crate::cache`] key layout).
const AUDIO_CACHE_BINDING: &str = "AUDIO_CACHE";
/// This Worker's own `NntpPool` Durable Object binding.
pub(crate) const POOL_BINDING: &str = "NNTP_POOL";
/// Delivered-report URL on the pool object (path: [`routes::DELIVERED_PATH`]).
const POOL_DELIVERED_URL: &str = "https://nntp-pool/delivered";
/// Admit URL on the pool object (path: [`routes::ADMIT_PATH`]).
const POOL_ADMIT_URL: &str = "https://nntp-pool/admit";
/// Play-open URL on the pool object (path: [`routes::PLAY_OPEN_PATH`]).
const POOL_PLAY_OPEN_URL: &str = "https://nntp-pool/play-open";
/// Piece URL on the pool object (path: [`routes::PIECE_PATH`]).
pub(crate) const POOL_PIECE_URL: &str = "https://nntp-pool/piece";
/// DO storage key of the account's open plays ([`OpenPlays`]).
const OPEN_PLAYS_KEY: &str = "open_plays";
/// Service binding to the api Worker (meter sink flush target).
const API_SERVICE_BINDING: &str = "API";
/// Flush URL on the api Worker (path: [`meter_sink::SINK_PATH`]); the
/// host is never resolved — the service binding routes the fetch.
const API_SINK_URL: &str = "https://nntune-api/internal/v1/play-windows";
/// First flush delay after a delivered report lands: long enough to
/// batch a burst of range responses from one play, short enough that
/// monthly usage trails playback by seconds, not minutes.
const METER_FLUSH_DELAY_MS: i64 = 20_000;
/// Re-arm delay after a failed or unconfigured flush; the windows
/// stay pending in DO storage across alarms and evictions.
const METER_RETRY_DELAY_MS: i64 = 60_000;
/// Re-arm delay when a batch cap left more windows pending.
const METER_CONTINUE_DELAY_MS: i64 = 1_000;
/// A track pointer object is one sha256-hex hash; anything bigger is not a
/// pointer and is never buffered whole.
const MAX_POINTER_BYTES: u64 = 256;

/// Public playback and the exact source callback forwarded to the API.
#[event(fetch)]
async fn fetch(req: Request, env: Env, ctx: Context) -> Result<Response> {
    let start_ms = Date::now().as_millis();
    let header = |name| req.headers().get(name).ok().flatten();
    let internal = req
        .url()
        .is_ok_and(|url| url.host_str() == Some("nntune-stream"));
    let trace_id = if internal {
        nntune_logging::resolve_trace_id(header(nntune_logging::TRACE_HEADER).as_deref())
    } else {
        nntune_logging::resolve_request_trace(header("cf-ray").as_deref(), None)
    };
    let build_sha = env.var("BUILD_SHA").ok().map(|value| value.to_string());
    let build_sha = nntune_logging::parse_build_sha(build_sha.as_deref());
    // The SDK's Method conversion defaults unknown verbs to GET.
    let (route, response) =
        match routes::decide_public_route(&req.inner().method(), &req.path(), internal) {
            PublicRoute::Play { track_id } => (
                "GET /play/{track_id}",
                play_fetch(req, env, ctx, &track_id, &trace_id).await,
            ),
            PublicRoute::SourceCallback => (
                routes::SOURCE_CALLBACK_PATH,
                forward_source_callback(req, &env).await,
            ),
            PublicRoute::PlayOpen => (routes::INTERNAL_PLAY_OPEN_PATH, play_open(req, &env).await),
            PublicRoute::Piece { track_id, n } => (
                "GET /piece/{track_id}/{n}",
                piece_fetch(req, &env, &track_id, n, &trace_id).await,
            ),
            PublicRoute::NotFound => {
                let (status, body) = routes::decide_public_fetch();
                let reference = nntune_logging::request_reference(&trace_id).unwrap_or_default();
                (
                    "unknown",
                    Response::error(format!("{body} (reference {reference})"), status),
                )
            }
        };
    let response = response.or_else(|_| api_error_response(&ApiError::internal_error(), None))?;
    finish_worker_request!(response, Stream, &trace_id, route, &build_sha, start_ms)
}

/// Pass the original signed bytes to the private API service binding.
async fn forward_source_callback(mut req: Request, env: &Env) -> Result<Response> {
    let signed_headers =
        match routes::source_callback::signed_headers(req.url()?.query().is_some(), |name| {
            req.headers().get(name).ok().flatten()
        }) {
            Ok(signature) => signature,
            Err(status) => return Ok(Response::empty()?.with_status(status)),
        };
    let headers = Headers::new();
    headers.set("content-type", "application/json")?;
    for (name, value) in signed_headers {
        headers.set(name, &value)?;
    }
    let Ok(mut stream) = req.stream() else {
        return Ok(Response::empty()?.with_status(400));
    };
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return Ok(Response::empty()?.with_status(400));
        };
        if let Err(status) = routes::source_callback::append_chunk(&mut body, &chunk) {
            return Ok(Response::empty()?.with_status(status));
        }
    }
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_redirect(RequestRedirect::Manual)
        .with_body(Some(js_sys::Uint8Array::from(body.as_slice()).into()));
    let url = format!("https://nntune-api{}", routes::SOURCE_CALLBACK_PATH);
    let request = Request::new_with_init(&url, &init)?;
    let Ok(api) = api_service(env) else {
        return Ok(Response::empty()?.with_status(503));
    };
    let response = api.fetch_request(request).await;
    let status =
        routes::source_callback::reply_status(response.as_ref().ok().map(Response::status_code));
    Ok(Response::empty()?.with_status(status))
}

/// Open a protected play for the API: check its custody signature, then hand
/// the request to the member's pool object, which agrees the key.
async fn play_open(mut req: Request, env: &Env) -> Result<Response> {
    let authorization = req.headers().get("authorization").ok().flatten();
    let tag = authorization
        .as_deref()
        .and_then(|value| {
            value
                .strip_prefix(playback_custody::AUTH_SCHEME)?
                .strip_prefix(' ')
        })
        .and_then(piece::hex_decode::<32>);
    let secret = env
        .secret(playback_custody::SECRET_BINDING)
        .map(|secret| secret.to_string());
    let body = read_capped(&mut req, piece::MAX_PLAY_OPEN_REQUEST_BYTES).await;
    let (Some(tag), Ok(secret), Ok(body)) = (tag, secret, body) else {
        return api_error_response(&ApiError::unauthorized(), None);
    };
    if !playback_custody::play_open_verify(secret.as_bytes(), &body, &tag) {
        return api_error_response(&ApiError::unauthorized(), None);
    }
    let Ok(request) = piece::parse_play_open(&body) else {
        return api_error_response(&ApiError::invalid_request(), None);
    };
    let Ok(body) = String::from_utf8(body) else {
        return api_error_response(&ApiError::invalid_request(), None);
    };
    let Some(mut reply) = post_pool(env, &request.user_id, POOL_PLAY_OPEN_URL, &body).await else {
        return Ok(Response::empty()?.with_status(503));
    };
    let headers = Headers::new();
    headers.set("content-type", "application/json")?;
    headers.set("cache-control", "private, no-store")?;
    let status = reply.status_code();
    Ok(Response::ok(reply.text().await?)?
        .with_status(status)
        .with_headers(headers))
}

/// Serve one sealed piece for the API: a verified private grant, then the
/// piece route on the Worker.
async fn piece_fetch(
    req: Request,
    env: &Env,
    track_id: &str,
    n: u32,
    trace_id: &str,
) -> Result<Response> {
    let secret = env.secret(PLAY_GRANT_SECRET_BINDING).map(|s| s.to_string());
    let authorization = req.headers().get("authorization").ok().flatten();
    let token = play_route::bearer_token(authorization.as_deref()).unwrap_or("");
    let (Ok(secret), true) = (secret, token.starts_with("v4.")) else {
        return api_error_response(&ApiError::unauthorized(), None);
    };
    let request = play_route::PlayRouteRequest {
        track_id: track_id.into(),
        token: Some(token.into()),
        range: None,
        trace_id: Some(trace_id.to_owned()),
    };
    crate::enrolled_playback::route::worker::piece::serve(env, request, secret, n).await
}

/// Authorize one `GET /play/{track_id}`, select the source for its grant,
/// and settle the interval accepted by the response writer.
async fn play_fetch(
    req: Request,
    env: Env,
    ctx: Context,
    track_id: &str,
    trace_id: &str,
) -> Result<Response> {
    let Ok(secret) = env.secret(PLAY_GRANT_SECRET_BINDING) else {
        return api_error_response(&ApiError::internal_error(), None);
    };
    let secret = secret.to_string();
    if secret.is_empty() {
        return api_error_response(&ApiError::internal_error(), None);
    }
    let authorization = req.headers().get("authorization").ok().flatten();
    let token = play_route::bearer_token(authorization.as_deref()).unwrap_or("");
    if token.starts_with("v4.") {
        let request = play_route::PlayRouteRequest {
            track_id: track_id.into(),
            token: Some(token.into()),
            range: req.headers().get("range")?,
            trace_id: Some(trace_id.to_owned()),
        };
        return crate::enrolled_playback::route::worker::serve(req, env, ctx, request, secret)
            .await;
    }
    if token.starts_with("v5.") {
        return crate::live_play::serve(&req, &env, track_id, token, &secret, trace_id).await;
    }
    let now_unix = Date::now().as_millis() / 1000;
    let play = match r2_play::authorize(token, track_id, secret.as_bytes(), now_unix) {
        Ok(play) => play,
        Err(error) => return api_error_response(&error, None),
    };
    let Ok(bucket) = env.bucket(AUDIO_CACHE_BINDING) else {
        return api_error_response(&ApiError::internal_error(), None);
    };
    let blob = match play
        .blob(legacy_blob_key(&bucket, track_id), async |key| {
            Some(bucket.head(key).await.ok()??.size())
        })
        .await
    {
        Ok(blob) => blob,
        Err(error) => return api_error_response(&error, None),
    };
    serve_blob(req, env, ctx, track_id, play, bucket, blob).await
}

/// Resolve the old track pointer for a legacy grant only.
async fn legacy_blob_key(
    bucket: &worker::Bucket,
    track_id: &str,
) -> core::result::Result<String, ApiError> {
    let unavailable = || Err(ApiError::upstream_unavailable());
    let pointer = match bucket.get(format!("track/{track_id}")).execute().await {
        Ok(pointer) => pointer,
        Err(_) => return unavailable(),
    };
    let Some(pointer) = pointer else {
        // No cache pointer: a manifest means a known track the wasm NNTP
        // adapter does not serve yet; no manifest means unknown track.
        let manifest_key = format!("track/{track_id}{TRACK_MANIFEST_SUFFIX}");
        return match bucket.head(manifest_key).await {
            Ok(Some(_)) => unavailable(),
            Ok(None) => Err(ApiError::not_found()),
            Err(_) => unavailable(),
        };
    };
    if pointer.size() > MAX_POINTER_BYTES {
        return unavailable();
    }
    let Some(pointer_body) = pointer.body() else {
        return unavailable();
    };
    let Ok(pointer_bytes) = pointer_body.bytes().await else {
        return unavailable();
    };
    crate::cache::blob_key_for_pointer(&pointer_bytes).ok_or_else(ApiError::upstream_unavailable)
}

async fn serve_blob(
    req: Request,
    env: Env,
    ctx: Context,
    track_id: &str,
    play: r2_play::Play,
    bucket: worker::Bucket,
    blob: r2_play::Blob,
) -> Result<Response> {
    let blob_len = blob.size;

    let range_header = req.headers().get("range").ok().flatten();
    let (start, expected, status, content_range) =
        match range::parse(range_header.as_deref(), blob_len) {
            RangeOutcome::Full => (0, blob_len, 200, None),
            RangeOutcome::Partial(slice) => (
                slice.start,
                slice.len(),
                206,
                Some(range::content_range_value(slice, blob_len)),
            ),
            RangeOutcome::Unsatisfiable => {
                return api_error_response(
                    &ApiError::range_not_satisfiable(),
                    Some(("content-range", &format!("bytes */{blob_len}"))),
                );
            }
        };
    let headers = Headers::new();
    headers.set("content-type", play.content_type())?;
    headers.set("cache-control", "private, no-store")?;
    headers.set("accept-ranges", "bytes")?;
    headers.set("content-length", &expected.to_string())?;
    if let Some(content_range) = &content_range {
        headers.set("content-range", content_range)?;
    }
    if expected == 0 {
        return Ok(Response::empty()?.with_status(status).with_headers(headers));
    }
    let stream = match blob
        .read(async |key| {
            let object = bucket
                .get(key)
                .range(Range::OffsetWithLength {
                    offset: start,
                    length: expected,
                })
                .execute()
                .await
                .ok()??;
            object.body()?.stream().ok()
        })
        .await
    {
        Ok(stream) => stream,
        Err(error) => return api_error_response(&error, None),
    };
    let interval = DeliveredInterval {
        user_id: play.user_id,
        play_id: play.play_id,
        track_id: track_id.to_string(),
        start,
        end: start,
        file_bytes: Some(blob_len),
    };
    let metered = MeteredBody::new(Box::pin(stream), expected, move |written| {
        let mut interval = interval;
        interval.end += written;
        ctx.wait_until(report_delivered(env, interval));
    });
    Response::builder()
        .with_headers(headers)
        .with_status(status)
        .from_stream(MeteredStream(metered))
}

/// Response-stream wrapper that counts bytes actually pulled toward the
/// client and, when the stream settles (completed, errored, or dropped
/// on client abort), reports the written interval exactly once. The
/// report rides `wait_until`, so it survives the response finishing.
struct MeteredStream<F: FnOnce(u64)>(MeteredBody<Pin<Box<ByteStream>>, F>);

impl<F: FnOnce(u64) + Unpin> Stream for MeteredStream<F> {
    type Item = Result<Vec<u8>>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut PollContext<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_chunk(
            |reader| reader.as_mut().poll_next(cx),
            || worker::Error::RustError("playback body length mismatch".into()),
        )
    }
}

/// POST one delivered interval to the user's pool object. Bounded
/// retries: a duplicate report is safe (the meter merges unions per
/// play), and a lost one only under-meters.
pub(crate) async fn report_delivered(env: Env, interval: DeliveredInterval) {
    let _ = report_delivered_ack(env, interval).await;
}

pub(crate) async fn report_delivered_ack(env: Env, interval: DeliveredInterval) -> bool {
    let Ok(body) = serde_json::to_string(&interval) else {
        return false;
    };
    for attempt in 0..3 {
        if attempt > 0 {
            let backoff = if attempt == 1 { 250 } else { 1000 };
            Delay::from(Duration::from_millis(backoff)).await;
        }
        if post_delivered(&env, &interval.user_id, &body).await.is_ok() {
            return true;
        }
    }
    false
}

async fn post_delivered(env: &Env, user_id: &str, body: &str) -> core::result::Result<(), ()> {
    match post_pool(env, user_id, POOL_DELIVERED_URL, body).await {
        Some(response) if response.status_code() == 202 => Ok(()),
        _ => Err(()),
    }
}

pub(crate) async fn post_pool(env: &Env, user_id: &str, url: &str, body: &str) -> Option<Response> {
    let stub = env
        .durable_object(POOL_BINDING)
        .and_then(|ns| ns.id_from_name(user_id)?.get_stub())
        .ok()?;
    let headers = Headers::new();
    headers.set("content-type", "application/json").ok()?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(JsValue::from_str(body)));
    let request = Request::new_with_init(url, &init).ok()?;
    stub.fetch_with_request(request).await.ok()
}

/// Debit the listening clock for one served range without ever enforcing,
/// and log what it said. Best effort: playback never waits on it.
pub(crate) async fn admit_log_only(
    env: Env,
    user_id: String,
    trace_id: Option<String>,
    request: AdmitRequest,
) {
    let Ok(body) = serde_json::to_string(&request) else {
        return;
    };
    let Some(mut response) = post_pool(&env, &user_id, POOL_ADMIT_URL, &body).await else {
        return;
    };
    if let Ok(reply) = response.json::<AdmitReply>().await {
        if let Some(fields) = clock::log_fields(&request, &reply) {
            log_clock(trace_id.as_deref(), "listening_clock", &fields);
        }
    }
}

pub(crate) fn log_clock(trace_id: Option<&str>, event: &str, fields: &crate::trace::LogFields) {
    let trace = trace_id
        .filter(|trace| crate::trace::is_valid_trace_id(trace))
        .unwrap_or("00000000000000000000000000000000");
    let ts = String::from(js_sys::Date::new_0().to_iso_string());
    if let Some(line) = crate::trace::render_log_line(&ts, "info", trace, event, fields) {
        worker::console_log!("{}", line);
    }
}

/// Render a shared-envelope error (`docs/api-errors.md`) as the play
/// route's refusal; `extra` carries at most one route header (the `416`
/// `Content-Range`).
pub(crate) fn api_error_response(
    error: &ApiError,
    extra: Option<(&str, &str)>,
) -> Result<Response> {
    let headers = Headers::new();
    headers.set("content-type", "application/json")?;
    headers.set("cache-control", "private, no-store")?;
    if let Some((name, value)) = extra {
        headers.set(name, value)?;
    }
    Ok(Response::ok(error.body_json())?
        .with_status(error.status)
        .with_headers(headers))
}

#[durable_object(alarm)]
pub struct NntpPool {
    state: State,
    /// The Worker's bindings, kept for the alarm: the meter flush needs
    /// the `API` service binding and the `METER_SINK_SECRET` secret.
    env: Env,
    /// Built by the first probe that passes validation and loads provider
    /// settings, with the provider's cap; a changed cap applies when the
    /// runtime next evicts this instance.
    pool: OnceCell<RefCell<Pool<NntpClient<WorkerTransport>>>>,
    clock: WallClock,
    /// The account's listening clock; in memory only (see [`crate::clock`]).
    clocks: RefCell<Clocks>,
}

impl DurableObject for NntpPool {
    /// Builds the object without a pool; `pool` stays unset until a probe
    /// passes validation and loads provider settings.
    fn new(state: State, env: Env) -> Self {
        Self {
            state,
            env,
            pool: OnceCell::new(),
            clock: WallClock::default(),
            clocks: RefCell::default(),
        }
    }

    /// Serves `POST /probe`, `/body`, `/delivered`, `/admit`, `/play-open` and `/piece`; any other method or path is a 404.
    async fn fetch(&self, mut req: Request) -> Result<Response> {
        let has_owner_name = self.state.id().name().is_some();
        match routes::decide_pool_action(&req.inner().method(), &req.path(), has_owner_name) {
            PoolAction::Respond(ProbeDecision::NotFound) => Response::error(
                ProbeDecision::NotFound.body(),
                ProbeDecision::NotFound.status(),
            ),
            PoolAction::Respond(decision) => respond(route_reply(decision)),
            PoolAction::RunProbe => respond(self.probe(&mut req).await),
            PoolAction::RunBody => respond_body(self.body(&mut req).await),
            PoolAction::RunDelivered => respond(self.delivered(&mut req).await),
            PoolAction::RunAdmit => respond(self.admit(&mut req).await),
            PoolAction::RunPlayOpen => respond(self.play_open(&mut req).await),
            PoolAction::RunPiece => respond(self.piece(&mut req).await),
        }
    }

    /// Meter flush alarm: drains pending play windows to the api sink
    /// and re-arms itself while any remain ([`NntpPool::flush_meter`]).
    /// Failure paths reschedule explicitly; only when the reschedule
    /// itself fails (the alarm storage write) does this error out, so
    /// the platform's alarm retry is the backstop of last resort
    /// instead of a silently stranded book.
    async fn alarm(&self) -> Result<Response> {
        match self.flush_meter().await {
            Ok(()) => Response::empty(),
            Err(()) => Err(worker::Error::RustError(
                "meter flush could not reschedule its alarm".to_string(),
            )),
        }
    }
}

/// Bound the complete NNTP greeting and authentication exchange.
/// A timeout follows the existing provider failure and lease-release path.
async fn dial_with_deadline<T>(
    dial: impl std::future::Future<Output = nntune_core::Result<T>>,
) -> nntune_core::Result<T> {
    routes::dial_before_deadline(Delay::from(Duration::from_secs(20)), dial).await
}

impl NntpPool {
    /// Reads, validates and runs one probe envelope against this object's pool.
    async fn probe(&self, req: &mut Request) -> ProbeReply {
        // The id came from `id_from_name(user_id)`; without the name there is
        // no owner to check the envelope against, so refuse.
        let Some(pool_user) = self.state.id().name() else {
            return route_reply(ProbeDecision::OwnerMissing);
        };
        let body = match read_capped(req, MAX_PROBE_BODY_BYTES).await {
            Ok(body) => body,
            Err(e) => return ProbeReply::from(Err(e)),
        };
        let probe = match parse_request(&body, &pool_user) {
            Ok(probe) => probe,
            Err(e) => return ProbeReply::from(Err(e)),
        };
        let provider = match self.provider(&pool_user).await {
            Ok(provider) => provider,
            Err(ProbeError::ProviderUnavailable) => {
                return route_reply(routes::decide_probe(
                    routes::PROBE_METHOD,
                    routes::PROBE_PATH,
                    true,
                ));
            }
            Err(e) => return ProbeReply::from(Err(e)),
        };
        let pool = self
            .pool
            .get_or_init(|| RefCell::new(Pool::new(provider.capacity)));
        let config = provider.config;
        let dial = || {
            let config = config.clone();
            async move {
                let transport = WorkerTransport::connect_pinned(&config)
                    .map_err(|e| nntune_core::Error::Io(std::io::Error::other(e.to_string())))?;
                dial_with_deadline(NntpClient::connect(transport, &config)).await
            }
        };
        let clock = &self.clock;
        let tick = |pool: &mut Pool<NntpClient<WorkerTransport>>| {
            clock.sync(pool, Date::now().as_millis());
        };
        ProbeReply::from(run_probe(pool, dial, tick, &probe).await)
    }

    /// Reads, validates and runs one body envelope against this object's pool.
    async fn body(&self, req: &mut Request) -> BodyReply {
        let Some(pool_user) = self.state.id().name() else {
            return BodyReply::from(Err(ProbeError::BadRequest("pool has no owner")));
        };
        let body = match read_capped(req, MAX_BODY_REQUEST_BYTES).await {
            Ok(body) => body,
            Err(e) => return BodyReply::from(Err(e)),
        };
        let fetch = match parse_body_request(&body, &pool_user) {
            Ok(fetch) => fetch,
            Err(e) => return BodyReply::from(Err(e)),
        };
        let provider = match self.provider(&pool_user).await {
            Ok(provider) => provider,
            Err(e) => return BodyReply::from(Err(e)),
        };
        let pool = self
            .pool
            .get_or_init(|| RefCell::new(Pool::new(provider.capacity)));
        let config = provider.config;
        let dial = || {
            let config = config.clone();
            async move {
                let transport = WorkerTransport::connect_pinned(&config)
                    .map_err(|e| nntune_core::Error::Io(std::io::Error::other(e.to_string())))?;
                dial_with_deadline(NntpClient::connect(transport, &config)).await
            }
        };
        let clock = &self.clock;
        let tick = |pool: &mut Pool<NntpClient<WorkerTransport>>| {
            clock.sync(pool, Date::now().as_millis());
        };
        BodyReply::from(run_body(pool, dial, tick, &fetch).await)
    }

    /// Accounts one delivered-byte report for this object's owner:
    /// validate ([`crate::delivered`]), merge into the persisted meter
    /// book ([`MeterBook`]), and make sure a flush alarm is armed. The
    /// `202` acknowledge renders through [`crate::delivered::DeliveredReply`]
    /// exactly as before accounting existed; storage trouble answers
    /// `503` so the play route re-reports (duplicates merge to zero).
    async fn delivered(&self, req: &mut Request) -> ProbeReply {
        let Some(pool_user) = self.state.id().name() else {
            return route_reply(ProbeDecision::OwnerMissing);
        };
        let body = match read_capped(req, MAX_DELIVERED_REQUEST_BYTES).await {
            Ok(body) => body,
            Err(e) => return ProbeReply::from(Err(e)),
        };
        let interval = match parse_delivered_report(&body, &pool_user) {
            Ok(interval) => interval,
            Err(e) => {
                return crate::delivered::DeliveredReply::from(Result::<(), ProbeError>::Err(e))
                    .into()
            }
        };
        match self.account_delivered(&pool_user, &interval).await {
            Ok(()) => crate::delivered::DeliveredReply::from(Ok(())).into(),
            Err(e) => {
                crate::delivered::DeliveredReply::from(Result::<(), ProbeError>::Err(e)).into()
            }
        }
    }

    /// Debits the account's listening clock for one served range and, when
    /// the call carries a delivered interval, accounts it in the same call
    /// (the meter entry). A refused enforcing call records nothing.
    async fn admit(&self, req: &mut Request) -> ProbeReply {
        let Some(pool_user) = self.state.id().name() else {
            return route_reply(ProbeDecision::OwnerMissing);
        };
        let body = match read_capped(req, clock::MAX_ADMIT_REQUEST_BYTES).await {
            Ok(body) => body,
            Err(e) => return ProbeReply::from(Err(e)),
        };
        let request = match parse_admit_request(&body, &pool_user) {
            Ok(request) => request,
            Err(e) => return ProbeReply::from(Err(e)),
        };
        // Record before debiting, so a retry after a busy answer never
        // charges the clock twice; a call that would be refused records nothing.
        let now = Date::now().as_millis();
        let refused = request.enforce && self.clocks.borrow().would_refuse(now, &request);
        if let Some(interval) = request.delivered.as_ref().filter(|_| !refused) {
            if let Err(e) = self.account_delivered(&pool_user, interval).await {
                return ProbeReply::from(Err(e));
            }
        }
        let reply = self.clocks.borrow_mut().admit(now, &request);
        reply.into()
    }

    /// Agrees the key of one protected play with the browser and stores it.
    async fn play_open(&self, req: &mut Request) -> ProbeReply {
        let Some(pool_user) = self.state.id().name() else {
            return route_reply(ProbeDecision::OwnerMissing);
        };
        let body = match read_capped(req, piece::MAX_PLAY_OPEN_REQUEST_BYTES).await {
            Ok(body) => body,
            Err(e) => return ProbeReply::from(Err(e)),
        };
        let request = match piece::parse_play_open(&body)
            .and_then(|request| request.check_owner(&pool_user).map(|()| request))
        {
            Ok(request) => request,
            Err(e) => return ProbeReply::from(Err(e)),
        };
        let now_unix = Date::now().as_millis() / 1000;
        let Some(at_rest) = self.at_rest() else {
            return ProbeReply::from(Err(piece::busy()));
        };
        let Ok(mut plays) = self.load_open_plays().await else {
            return ProbeReply::from(Err(piece::busy()));
        };
        let reply =
            match piece::open_play(&mut plays, &at_rest, &request, now_unix, &mut fill_random) {
                Ok(reply) => reply,
                Err(e) => return ProbeReply::from(Err(e)),
            };
        match self.save_open_plays(&plays).await {
            Ok(()) => reply.into(),
            Err(()) => ProbeReply::from(Err(piece::busy())),
        }
    }

    /// Releases one piece's key: the open play, then the same peek, record,
    /// debit sequence as `/admit`, always enforcing ([`piece::admit_piece`]).
    async fn piece(&self, req: &mut Request) -> ProbeReply {
        let Some(pool_user) = self.state.id().name() else {
            return route_reply(ProbeDecision::OwnerMissing);
        };
        let body = match read_capped(req, piece::MAX_PIECE_REQUEST_BYTES).await {
            Ok(body) => body,
            Err(e) => return ProbeReply::from(Err(e)),
        };
        let request = match piece::parse_piece_request(&body, &pool_user) {
            Ok(request) => request,
            Err(e) => return ProbeReply::from(Err(e)),
        };
        let now = Date::now().as_millis();
        let Ok(mut plays) = self.load_open_plays().await else {
            return ProbeReply::from(Err(piece::busy()));
        };
        if plays.prune(now / 1000) && self.save_open_plays(&plays).await.is_err() {
            return ProbeReply::from(Err(piece::busy()));
        }
        let Some(at_rest) = self.at_rest() else {
            return ProbeReply::from(Err(piece::busy()));
        };
        piece::admit_piece(
            &plays,
            &at_rest,
            &self.clocks,
            now,
            &request,
            &mut fill_random,
            async |interval| self.account_delivered(&pool_user, interval).await,
        )
        .await
        .into()
    }

    /// Open plays are sealed under the play-grant secret, which every Worker
    /// that serves a piece already holds.
    fn at_rest(&self) -> Option<piece::AtRest> {
        let secret = self.env.secret(PLAY_GRANT_SECRET_BINDING).ok()?;
        piece::AtRest::new(secret.to_string().as_bytes())
    }

    async fn load_open_plays(&self) -> core::result::Result<OpenPlays, ()> {
        let stored: Option<OpenPlays> = self
            .state
            .storage()
            .get(OPEN_PLAYS_KEY)
            .await
            .map_err(|_| ())?;
        Ok(stored.unwrap_or_default())
    }

    async fn save_open_plays(&self, plays: &OpenPlays) -> core::result::Result<(), ()> {
        let storage = self.state.storage();
        if plays.is_empty() {
            return storage
                .delete(OPEN_PLAYS_KEY)
                .await
                .map(|_| ())
                .map_err(|_| ());
        }
        storage.put(OPEN_PLAYS_KEY, plays).await.map_err(|_| ())
    }

    /// Merge one validated delivered interval into the persisted meter book
    /// and make sure a flush alarm is armed. Storage trouble answers busy so
    /// the caller re-reports (duplicates merge to zero).
    async fn account_delivered(
        &self,
        pool_user: &str,
        interval: &DeliveredInterval,
    ) -> core::result::Result<(), ProbeError> {
        let busy = ProbeError::Busy {
            retry_after_ms: 1000,
        };
        let now_unix = Date::now().as_millis() / 1000;
        let mut book = self.load_meter_book(pool_user).await.map_err(|()| busy)?;
        if !book.record(interval, now_unix) {
            return Err(ProbeError::BadRequest("report does not fit the meter book"));
        }
        self.save_meter_book(&book).await.map_err(|()| busy)?;
        // The 202 tells the play route to stop retrying, so it is
        // only earned once a flush alarm demonstrably exists: on an
        // arming failure answer busy and let the route re-report —
        // the duplicate merges to zero and re-arms.
        self.arm_meter_alarm(METER_FLUSH_DELAY_MS)
            .await
            .map_err(|()| busy)
    }

    /// The persisted meter book for this object's owner, or a fresh
    /// one when storage holds none (or holds another owner's — the
    /// object id IS the user, so a mismatched book can only be
    /// corruption; starting over under-meters rather than misbills).
    async fn load_meter_book(&self, pool_user: &str) -> core::result::Result<MeterBook, ()> {
        let stored: Option<MeterBook> = self
            .state
            .storage()
            .get(meter_sink::METER_BOOK_KEY)
            .await
            .map_err(|_| ())?;
        Ok(match stored {
            Some(book) if book.user_id == pool_user => book,
            _ => MeterBook::new(pool_user),
        })
    }

    async fn save_meter_book(&self, book: &MeterBook) -> core::result::Result<(), ()> {
        self.state
            .storage()
            .put(meter_sink::METER_BOOK_KEY, book)
            .await
            .map_err(|_| ())
    }

    /// Arm the flush alarm unless one is already pending: one alarm
    /// drains the whole book, so re-arming per report would only push
    /// the flush later. `Err` means no alarm is known to exist — the
    /// caller must not acknowledge work as durably scheduled.
    async fn arm_meter_alarm(&self, delay_ms: i64) -> core::result::Result<(), ()> {
        let storage = self.state.storage();
        match storage.get_alarm().await {
            Ok(Some(_)) => Ok(()),
            Ok(None) => storage.set_alarm(delay_ms).await.map_err(|_| ()),
            Err(_) => Err(()),
        }
    }

    /// Unconditionally (re)schedule the next flush attempt.
    async fn reschedule_meter_alarm(&self, delay_ms: i64) -> core::result::Result<(), ()> {
        self.state
            .storage()
            .set_alarm(delay_ms)
            .await
            .map_err(|_| ())
    }

    /// One flush pass: send the pending cumulative windows to the api
    /// sink, mark what it answered terminally, persist, and re-arm
    /// while anything remains. Every failure path keeps the windows
    /// pending and schedules a retry — a window is only ever dropped
    /// by the api naming it terminal, or by the flushed-retention
    /// eviction after an ack. `Err` is reserved for "the retry alarm
    /// itself could not be scheduled"; the alarm handler surfaces it
    /// so the platform retries the alarm instead of stranding the
    /// book.
    async fn flush_meter(&self) -> core::result::Result<(), ()> {
        let Some(pool_user) = self.state.id().name() else {
            return Ok(());
        };
        let Ok(mut book) = self.load_meter_book(&pool_user).await else {
            return self.reschedule_meter_alarm(METER_RETRY_DELAY_MS).await;
        };
        let now_unix = Date::now().as_millis() / 1000;
        let sent = book.pending_windows();
        if sent.is_empty() {
            book.evict_flushed(now_unix);
            let _ = self.save_meter_book(&book).await;
            return Ok(());
        }
        let Some(body) = meter_sink::batch_body(&sent) else {
            return self.reschedule_meter_alarm(METER_RETRY_DELAY_MS).await;
        };
        let secret = self
            .env
            .secret(meter_sink::METER_SINK_SECRET_VAR)
            .ok()
            .map(|value| value.to_string().into_bytes());
        let Some(authorization) =
            meter_sink::authorization_header(secret.as_deref(), now_unix, &body)
        else {
            // Unprovisioned or short secret: never flush unsigned.
            return self.reschedule_meter_alarm(METER_RETRY_DELAY_MS).await;
        };
        let ack = match self.post_meter_batch(&authorization, body).await {
            Ok(ack) => ack,
            Err(()) => {
                return self.reschedule_meter_alarm(METER_RETRY_DELAY_MS).await;
            }
        };
        // The fetch above awaited with the input gates open (they
        // only hold during storage operations), so /delivered may
        // have recorded and saved a newer book mid-flight. Apply the
        // ack to a RELOADED book: saving the pre-fetch copy would
        // erase those intervals, and their 202 already told the play
        // route not to retry. `mark_flushed` clamps to each play's
        // current union, so mid-flight growth stays pending. If the
        // reload fails, leave everything pending — re-sending the
        // same cumulative snapshots is a no-op at the api.
        let Ok(mut book) = self.load_meter_book(&pool_user).await else {
            return self.reschedule_meter_alarm(METER_RETRY_DELAY_MS).await;
        };
        book.mark_flushed(&sent, &ack.terminal_play_ids());
        book.evict_flushed(now_unix);
        if self.save_meter_book(&book).await.is_err() {
            // The api already converged these cumulative snapshots;
            // re-sending them after a storage failure is a no-op there.
            return self.reschedule_meter_alarm(METER_RETRY_DELAY_MS).await;
        }
        if book.has_pending() {
            return self.reschedule_meter_alarm(METER_CONTINUE_DELAY_MS).await;
        }
        Ok(())
    }

    /// POST one signed batch to the api sink and parse its ack. Any
    /// transport error, non-200 status, or unreadable ack retries via
    /// the next alarm: the api upsert is cumulative and monotonic, so
    /// re-sending a batch whose ack was lost adds zero.
    async fn post_meter_batch(
        &self,
        authorization: &str,
        body: Vec<u8>,
    ) -> core::result::Result<meter_sink::FlushAck, ()> {
        let fetcher = api_service(&self.env).map_err(|_| ())?;
        let headers = Headers::new();
        headers
            .set("content-type", "application/json")
            .map_err(|_| ())?;
        headers
            .set("authorization", authorization)
            .map_err(|_| ())?;
        let body_text = String::from_utf8(body).map_err(|_| ())?;
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_body(Some(JsValue::from_str(&body_text)));
        let request = Request::new_with_init(API_SINK_URL, &init).map_err(|_| ())?;
        let mut response = fetcher.fetch_request(request).await.map_err(|_| ())?;
        if response.status_code() != 200 {
            return Err(());
        }
        // The ack names at most the batch's play ids; cap the read so
        // a hostile or broken endpoint cannot balloon the DO.
        let text = response.text().await.map_err(|_| ())?;
        if text.len() > 64 * 1024 {
            return Err(());
        }
        meter_sink::parse_ack(text.as_bytes()).ok_or(())
    }

    /// The user's provider settings and connection cap.
    ///
    /// Not connected yet: the encrypted provider row lives in the account
    /// vault, and reading it here (Hyperdrive, key-encryption key, and the
    /// SSRF guard on every connect) is the vault-read slice. Until then every
    /// probe answers `503 provider_unavailable`, which ingest retries.
    ///
    /// (The play route above deliberately keeps no Hyperdrive/DB binding:
    /// provider config for playback arrives another way in its follow-up
    /// card, never via a database read in this Worker.)
    ///
    /// When it returns real settings, key the pool (or flush its idle
    /// connections) on a provider fingerprint: the pool is built once with the
    /// first provider's cap and parked connections carry no provider identity,
    /// so a changed host or credential would keep answering from the old
    /// connection until the instance is evicted.
    ///
    /// Copy the row's `allow_insecure_plaintext` acknowledgment onto the
    /// returned config: the pool dials through the pinned gate, which
    /// rejects unacknowledged TLS-off configs, so dropping the flag would
    /// lock out providers the vault accepted with the cleartext
    /// acknowledgment.
    async fn provider(&self, _user_id: &str) -> core::result::Result<PoolProvider, ProbeError> {
        Err(ProbeError::ProviderUnavailable)
    }
}

/// Fill `buf` from the Workers runtime's `crypto.getRandomValues`.
fn fill_random(buf: &mut [u8]) -> bool {
    let crypto = js_sys::Reflect::get(&js_sys::global(), &"crypto".into());
    let Ok(crypto) = crypto else { return false };
    let function = js_sys::Reflect::get(&crypto, &"getRandomValues".into())
        .ok()
        .and_then(|function| function.dyn_into::<js_sys::Function>().ok());
    let array = js_sys::Uint8Array::new_with_length(u32::try_from(buf.len()).unwrap_or(u32::MAX));
    let filled = function.is_some_and(|function| function.call1(&crypto, &array).is_ok());
    if filled {
        array.copy_to(buf);
    }
    filled
}

/// Convert the portable routing decision into the reply rendered by the adapter.
fn route_reply(decision: ProbeDecision) -> ProbeReply {
    ProbeReply {
        status: decision.status(),
        body: decision.body().to_string(),
        retry_after_secs: None,
    }
}

/// Read the body without ever buffering more than `cap` bytes.
async fn read_capped(req: &mut Request, cap: usize) -> core::result::Result<Vec<u8>, ProbeError> {
    let unreadable = ProbeError::BadRequest("unreadable body");
    let mut stream = Box::pin(req.stream().map_err(|_| unreadable)?);
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| unreadable)?;
        if buf.len().saturating_add(chunk.len()) > cap {
            return Err(ProbeError::TooLarge);
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Turns a [`ProbeReply`] into the JSON `Response`, adding `Retry-After` when
/// the reply carries one.
fn respond(reply: ProbeReply) -> Result<Response> {
    let headers = Headers::new();
    headers.set("content-type", "application/json")?;
    if let Some(secs) = reply.retry_after_secs {
        headers.set("retry-after", &secs.to_string())?;
    }
    Ok(Response::ok(reply.body)?
        .with_status(reply.status)
        .with_headers(headers))
}

/// Turns a [`BodyReply`] into the `Response`: raw article bytes on `200`,
/// the JSON error object otherwise, adding `Retry-After` when carried.
fn respond_body(reply: BodyReply) -> Result<Response> {
    let headers = Headers::new();
    headers.set("content-type", reply.content_type)?;
    if let Some(secs) = reply.retry_after_secs {
        headers.set("retry-after", &secs.to_string())?;
    }
    Ok(Response::from_bytes(reply.body)?
        .with_status(reply.status)
        .with_headers(headers))
}

pub(crate) fn api_service(env: &Env) -> Result<Fetcher> {
    env.service(API_SERVICE_BINDING).or_else(|error| {
        // workers-rs 0.8 rejects ServiceStub, the deployed representation
        // of the binding on newer Cloudflare runtimes.
        let binding = js_sys::Reflect::get(env.as_ref(), &API_SERVICE_BINDING.into())?;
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
