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
    Headers, ListOptions, Method, Range, Request, RequestInit, RequestRedirect, Response, Result,
    State,
};

use crate::api_error::ApiError;
use crate::body::{parse_body_request, run_body, BodyReply, MAX_BODY_REQUEST_BYTES};
use crate::clock::{self, parse_admit_request, AdmitReply, AdmitRequest, Clocks};
use crate::delivered::{parse_delivered_report, DeliveredInterval, MAX_DELIVERED_REQUEST_BYTES};
use crate::meter_sink::{self, MeterBook, PlayMeter};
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

pub const PROBE_PATH: &str = routes::PROBE_PATH;

const PLAY_GRANT_SECRET_BINDING: &str = "PLAY_GRANT_SECRET";
const AUDIO_CACHE_BINDING: &str = "AUDIO_CACHE";
pub(crate) const POOL_BINDING: &str = "NNTP_POOL";
const POOL_DELIVERED_URL: &str = "https://nntp-pool/delivered";
const POOL_ADMIT_URL: &str = "https://nntp-pool/admit";
const PIECE_ROUTE: &str = "GET /piece/{track_id}/{n}";
const POOL_PLAY_OPEN_URL: &str = "https://nntp-pool/play-open";
pub(crate) const POOL_PIECE_URL: &str = "https://nntp-pool/piece";
const OPEN_PLAYS_KEY: &str = "open_plays";
const API_SERVICE_BINDING: &str = "API";
const API_SINK_URL: &str = "https://nntune-api/internal/v1/play-windows";
const METER_FLUSH_DELAY_MS: i64 = 20_000;
const METER_RETRY_DELAY_MS: i64 = 60_000;
const METER_CONTINUE_DELAY_MS: i64 = 1_000;
const MAX_POINTER_BYTES: u64 = 256;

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
                PIECE_ROUTE,
                piece_fetch(req, env, ctx, &track_id, n, &trace_id).await,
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
    // A piece's only 429 is the listening clock pacing the player, not a client error.
    let paced = route == PIECE_ROUTE && response.status_code() == 429;
    let error_class = paced.then_some(clock::EXHAUSTED_CODE);
    finish_worker_request!(
        response,
        Stream,
        &trace_id,
        route,
        &build_sha,
        start_ms,
        error_class
    )
}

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

async fn piece_fetch(
    req: Request,
    env: Env,
    ctx: Context,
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
    crate::enrolled_playback::route::worker::piece::serve(req, env, ctx, request, secret, n).await
}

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
    env: Env,
    pool: OnceCell<RefCell<Pool<NntpClient<WorkerTransport>>>>,
    clock: WallClock,
    clocks: RefCell<Clocks>,
}

impl DurableObject for NntpPool {
    fn new(state: State, env: Env) -> Self {
        Self {
            state,
            env,
            pool: OnceCell::new(),
            clock: WallClock::default(),
            clocks: RefCell::default(),
        }
    }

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

    async fn alarm(&self) -> Result<Response> {
        match self.flush_meter().await {
            Ok(()) => Response::empty(),
            Err(()) => Err(worker::Error::RustError(
                "meter flush could not reschedule its alarm".to_string(),
            )),
        }
    }
}

async fn dial_with_deadline<T>(
    dial: impl std::future::Future<Output = nntune_core::Result<T>>,
) -> nntune_core::Result<T> {
    routes::dial_before_deadline(Delay::from(Duration::from_secs(20)), dial).await
}

impl NntpPool {
    async fn probe(&self, req: &mut Request) -> ProbeReply {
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
        if !book.plays.contains_key(&interval.play_id) {
            let key = meter_sink::parked_play_key(&interval.play_id);
            let parked: Option<PlayMeter> =
                self.state.storage().get(&key).await.map_err(|_| busy)?;
            if let Some(play) = parked {
                book.restore(&interval.play_id, play, now_unix);
            }
        }
        if !book.record(interval, now_unix) {
            return Err(ProbeError::BadRequest("report does not fit the meter book"));
        }
        // Parked before the book is saved without them, so no failure loses their ranges.
        for (play_id, play) in book.take_parked() {
            let key = meter_sink::parked_play_key(&play_id);
            self.state
                .storage()
                .put(&key, &play)
                .await
                .map_err(|_| busy)?;
        }
        self.save_meter_book(&book).await.map_err(|()| busy)?;
        self.arm_meter_alarm(METER_FLUSH_DELAY_MS)
            .await
            .map_err(|()| busy)
    }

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

    /// Parked plays are forgotten when a slot of theirs would have been.
    async fn drop_forgotten_parked_plays(&self, now_unix: u64) {
        let options = ListOptions::new().prefix(meter_sink::PARKED_PLAY_PREFIX);
        let Ok(parked) = self.state.storage().list_with_options(options).await else {
            return;
        };
        let mut forgotten = Vec::new();
        parked.for_each(&mut |play, key| {
            let updated_at = js_sys::Reflect::get(&play, &"updated_at".into())
                .ok()
                .and_then(|at| at.as_f64());
            if let (Some(key), Some(updated_at)) = (key.as_string(), updated_at) {
                if meter_sink::forgotten(updated_at as u64, now_unix) {
                    forgotten.push(key);
                }
            }
        });
        for key in forgotten {
            let _ = self.state.storage().delete(&key).await;
        }
    }

    async fn arm_meter_alarm(&self, delay_ms: i64) -> core::result::Result<(), ()> {
        let storage = self.state.storage();
        match storage.get_alarm().await {
            Ok(Some(_)) => Ok(()),
            Ok(None) => storage.set_alarm(delay_ms).await.map_err(|_| ()),
            Err(_) => Err(()),
        }
    }

    async fn reschedule_meter_alarm(&self, delay_ms: i64) -> core::result::Result<(), ()> {
        self.state
            .storage()
            .set_alarm(delay_ms)
            .await
            .map_err(|_| ())
    }

    async fn flush_meter(&self) -> core::result::Result<(), ()> {
        let Some(pool_user) = self.state.id().name() else {
            return Ok(());
        };
        let Ok(mut book) = self.load_meter_book(&pool_user).await else {
            return self.reschedule_meter_alarm(METER_RETRY_DELAY_MS).await;
        };
        let now_unix = Date::now().as_millis() / 1000;
        self.drop_forgotten_parked_plays(now_unix).await;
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
            return self.reschedule_meter_alarm(METER_RETRY_DELAY_MS).await;
        }
        if book.has_pending() {
            return self.reschedule_meter_alarm(METER_CONTINUE_DELAY_MS).await;
        }
        Ok(())
    }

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
        let text = response.text().await.map_err(|_| ())?;
        if text.len() > 64 * 1024 {
            return Err(());
        }
        meter_sink::parse_ack(text.as_bytes()).ok_or(())
    }

    async fn provider(&self, _user_id: &str) -> core::result::Result<PoolProvider, ProbeError> {
        Err(ProbeError::ProviderUnavailable)
    }
}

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

fn route_reply(decision: ProbeDecision) -> ProbeReply {
    ProbeReply {
        status: decision.status(),
        body: decision.body().to_string(),
        retry_after_secs: None,
    }
}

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
