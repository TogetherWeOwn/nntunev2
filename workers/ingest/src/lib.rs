use futures_util::StreamExt;
use nntune_logging::{finish_worker_request, Level, LogRecord, Worker as LogWorker};
use worker::{console_log, Env, Request, Response, Result, RouteContext, Router};

pub mod api_error;
pub mod audio_acceptance;
pub mod audio_classifications;
pub mod audio_classifications_acceptance;
pub mod audio_classifications_store;
pub mod audio_grouping;
pub mod audio_manifest;
pub mod audio_manifest_store;
pub mod audio_mirror_evidence;
pub mod audio_positions;
pub mod audio_producer;
pub mod audio_publication;
pub mod audio_scratch;
pub mod audio_selection;
pub mod audio_tags;
pub mod caller_auth;
pub mod checkpoint;
pub mod digest_candidate_identity;
pub mod digest_candidate_store;
pub mod dispatch;
pub mod fixtures;
pub mod indexer_fetch;
pub mod ingest_jobs;
pub mod jobs;
pub mod library;
pub mod matching;
pub mod metering;
pub mod newznab;
pub mod nzb_fetch;
pub mod nzb_intake;
pub mod parse;
pub mod pool_body;
pub mod pool_deadline;
pub mod pool_probe;
pub mod probe;
pub mod queue;
pub mod queue_consumer;
pub mod rate_limit;
pub mod repair;
pub mod retry;
pub mod track_writers;
pub mod transcode;
pub mod verify;

use api_error::ApiError;
use caller_auth::Caller;
use jobs::{validate_job_id, JobSource};
use metering::{
    emit_meter, MeterOutcome, MeterSink, MeterTransportReason, MeterWriteError, METER_DATASET,
    METER_DATASET_BINDING,
};
use newznab::{MAX_CATEGORIES, MAX_LIMIT, MAX_PAGE};
use nzb_intake::{estimate_nzb, IntakeRejection};
use queue::{validate_indexer_ref, NzbUploadRequest, QueueMsg, SearchRequest};

pub const MAX_SEARCH_BODY_BYTES: usize = 16 * 1024;
/// The decoded NZB is capped at [`MAX_NZB_BYTES`], but JSON escaping can
/// inflate hostile input ~6x on the wire, so the wire cap accounts for that
/// before buffering.
pub const MAX_UPLOAD_BODY_BYTES: usize = 13 * 1024 * 1024;

fn health_response() -> http::Response<Vec<u8>> {
    http::Response::builder()
        .status(http::StatusCode::OK)
        .header(http::header::CONTENT_TYPE, "application/json")
        .header(http::header::CACHE_CONTROL, "no-store")
        .body(r#"{"ok":true}"#.as_bytes().to_vec())
        .expect("static health response is valid")
}

struct HealthResponseParts {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn health_response_parts() -> HealthResponseParts {
    let response = health_response();
    HealthResponseParts {
        status: response.status().as_u16(),
        headers: response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    value
                        .to_str()
                        .expect("static health header is valid")
                        .to_owned(),
                )
            })
            .collect(),
        body: response.into_body(),
    }
}

fn json_error(err: ApiError) -> Result<Response> {
    let status = err.status;
    Response::from_body(worker::ResponseBody::Body(err.body_json().into_bytes())).map(|r| {
        r.with_status(status)
            .with_headers(headers_json().unwrap_or_default())
    })
}

fn headers_json() -> Result<worker::Headers> {
    let headers = worker::Headers::new();
    headers.append("content-type", "application/json; charset=utf-8")?;
    Ok(headers)
}

fn inbound_trace_id(req: &Request) -> String {
    let ray = req.headers().get("cf-ray").ok().flatten();
    nntune_logging::resolve_request_trace(ray.as_deref(), None)
}

fn env_string(env: &Env, name: &str) -> Option<String> {
    env.secret(name)
        .ok()
        .map(|s| s.to_string())
        .or_else(|| env.var(name).ok().map(|s| s.to_string()))
        .filter(|s| !s.is_empty())
}

pub(crate) fn build_sha_from_env(env: &Env) -> String {
    nntune_logging::parse_build_sha(env_string(env, "BUILD_SHA").as_deref())
}

pub(crate) fn audio_bucket_from_env(env: &Env) -> Option<String> {
    env_string(env, crate::transcode::AUDIO_BUCKET_NAME_VAR)
}

pub(crate) fn emit(level: Level, trace_id: &str, event: &str, fields: serde_json::Value) {
    let ts_millis = worker::Date::now().as_millis();
    let Some(record) = log_record(level, trace_id, event, fields, ts_millis) else {
        return;
    };
    console_log!("{}", record.to_json_line());
}

fn log_record(
    level: Level,
    trace_id: &str,
    event: &str,
    fields: serde_json::Value,
    ts_millis: u64,
) -> Option<LogRecord> {
    let fields = nntune_logging::fields_from_json(fields).ok()?;
    LogRecord::new(LogWorker::Ingest, level, trace_id, event, fields, ts_millis).ok()
}

fn with_trace(mut response: Response, trace_id: &str) -> Response {
    let _ = response
        .headers_mut()
        .append(nntune_logging::TRACE_HEADER, trace_id);
    response
}

fn accepted(body: serde_json::Value) -> Result<Response> {
    Ok(Response::from_json(&body)?.with_status(202))
}

fn service_unavailable(message: &str) -> Result<Response> {
    let headers = headers_json().unwrap_or_default();
    headers.append("retry-after", "5")?;
    let body = ApiError::service_unavailable(message).body_json();
    Response::from_body(worker::ResponseBody::Body(body.into_bytes()))
        .map(|r| r.with_status(503).with_headers(headers))
}

fn authenticate_caller(
    req: &Request,
    env: &Env,
    trace_id: &str,
) -> core::result::Result<Caller, Result<Response>> {
    let authorization = req.headers().get("authorization").ok().flatten();
    let secret = env
        .secret(caller_auth::CALLER_SECRET_VAR)
        .ok()
        .map(|s| s.to_string());
    let now_s = worker::Date::now().as_millis() / 1000;
    caller_auth_decision(authorization.as_deref(), secret.as_deref(), now_s).map_err(|err| {
        if err.status == 503 {
            emit(
                Level::Error,
                trace_id,
                "ingest.auth.not_configured",
                serde_json::json!({"build_sha": build_sha_from_env(env)}),
            );
            service_unavailable("service unavailable")
        } else {
            json_error(err)
        }
    })
}

fn caller_auth_decision(
    authorization: Option<&str>,
    secret: Option<&str>,
    now_s: u64,
) -> core::result::Result<Caller, ApiError> {
    caller_auth::authenticate(authorization, secret, now_s).map_err(|err| match err {
        caller_auth::AuthError::NotConfigured => {
            ApiError::service_unavailable("service unavailable")
        }
        _ => ApiError::unauthorized("authentication required"),
    })
}

thread_local! {
    static SEARCH_THROTTLE: std::cell::RefCell<rate_limit::SearchThrottleStore> =
        std::cell::RefCell::new(rate_limit::SearchThrottleStore::new());
}

fn search_source_ip(raw: Option<String>) -> String {
    use std::net::IpAddr;
    match raw {
        Some(value) => match value.trim().parse::<IpAddr>() {
            Ok(IpAddr::V4(v4)) => v4.to_string(),
            Ok(IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
                Some(v4) => v4.to_string(),
                None => {
                    let segments = v6.segments();
                    std::net::Ipv6Addr::new(
                        segments[0],
                        segments[1],
                        segments[2],
                        segments[3],
                        0,
                        0,
                        0,
                        0,
                    )
                    .to_string()
                }
            },
            Err(_) => "unknown".to_string(),
        },
        None => "unknown".to_string(),
    }
}

const SEARCH_RATE_LIMIT_VAR_NAMES: [&str; 2] =
    ["SEARCH_RATE_LIMIT_MAX", "SEARCH_RATE_LIMIT_WINDOW_SECS"];

const CONNECTING_IP_HEADER: &str = "cf-connecting-ip";

fn search_throttle_vars_from_lookup(
    get: impl Fn(&str) -> Option<String>,
) -> std::collections::HashMap<String, String> {
    SEARCH_RATE_LIMIT_VAR_NAMES
        .iter()
        .filter_map(|name| get(name).map(|v| ((*name).to_string(), v)))
        .collect()
}

fn search_connecting_ip(get_header: impl Fn(&str) -> Option<String>) -> Option<String> {
    get_header(CONNECTING_IP_HEADER)
}

fn search_attempt_decision(
    store: &mut rate_limit::SearchThrottleStore,
    connecting_ip: Option<String>,
    vars: &std::collections::HashMap<String, String>,
    user_id: &str,
    now_s: u64,
) -> rate_limit::SearchDecision {
    let ip = search_source_ip(connecting_ip);
    let key = rate_limit::SearchThrottleKey::new(&ip, user_id);
    let cfg = rate_limit::SearchRateLimitConfig::from_vars(vars);
    store.check(&key, &cfg, now_s)
}

fn check_search_attempt_in(
    store: &mut rate_limit::SearchThrottleStore,
    get_header: impl Fn(&str) -> Option<String>,
    get_var: impl Fn(&str) -> Option<String>,
    user_id: &str,
    now_s: u64,
) -> rate_limit::SearchDecision {
    let connecting_ip = search_connecting_ip(get_header);
    let vars = search_throttle_vars_from_lookup(get_var);
    search_attempt_decision(store, connecting_ip, &vars, user_id, now_s)
}

fn check_search_attempt(req: &Request, env: &Env, user_id: &str) -> rate_limit::SearchDecision {
    let now_s = worker::Date::now().as_millis() / 1000;
    SEARCH_THROTTLE.with(|store| {
        check_search_attempt_in(
            &mut store.borrow_mut(),
            |name| req.headers().get(name).ok().flatten(),
            |name| env.var(name).ok().map(|v| v.to_string()),
            user_id,
            now_s,
        )
    })
}

fn search_rate_limited_response(retry_after_secs: u64) -> Result<Response> {
    let headers = headers_json().unwrap_or_default();
    headers.append(
        rate_limit::RETRY_AFTER_HEADER,
        &rate_limit::search_retry_after_header(retry_after_secs),
    )?;
    Response::from_body(worker::ResponseBody::Body(
        rate_limit::search_rate_limited_body().into_bytes(),
    ))
    .map(|r| {
        r.with_status(rate_limit::SEARCH_RATE_LIMIT_STATUS)
            .with_headers(headers)
    })
}

fn content_length(req: &Request) -> Option<usize> {
    req.headers()
        .get("content-length")
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
}

fn check_declared_len(
    declared_len: Option<usize>,
    cap: usize,
) -> core::result::Result<(), &'static str> {
    if declared_len.is_some_and(|len| len > cap) {
        return Err("request body too large");
    }
    Ok(())
}

fn push_chunk(
    buf: &mut Vec<u8>,
    chunk: &[u8],
    cap: usize,
) -> core::result::Result<(), &'static str> {
    if buf.len().saturating_add(chunk.len()) > cap {
        return Err("request body too large");
    }
    buf.extend_from_slice(chunk);
    Ok(())
}

/// `Request::text()` is deliberately not used: it buffers the entire body
/// into a JS string before any cap applies.
async fn read_capped_text(req: &mut Request, cap: usize) -> core::result::Result<String, ApiError> {
    if let Err(message) = check_declared_len(content_length(req), cap) {
        return Err(ApiError::payload_too_large(message));
    }
    let stream = req
        .stream()
        .map_err(|_| ApiError::invalid_request("failed to read request body"))?;
    let mut stream = Box::pin(stream);
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| ApiError::invalid_request("failed to read request body"))?;
        push_chunk(&mut buf, &chunk, cap).map_err(ApiError::payload_too_large)?;
    }
    String::from_utf8(buf).map_err(|_| ApiError::invalid_request("request body must be UTF-8"))
}

/// Parse a search body: malformed JSON is a client error (400), never a 500.
/// (Without this, `Router::run` turns the handler `Err` into a 500 plus a
/// noisy `console_error!` for every client typo.)
fn parse_search(text: &str) -> core::result::Result<SearchRequest, &'static str> {
    serde_json::from_str(text).map_err(|_| "body must be SearchRequest JSON")
}

fn check_search(req: &SearchRequest) -> core::result::Result<(), &'static str> {
    let q = req.query.trim();
    if q.is_empty() || q.chars().count() > 200 {
        return Err("query must be 1..=200 chars");
    }
    if !validate_indexer_ref(&req.indexer_ref) {
        return Err("indexer_ref must be a vault handle");
    }
    if req.limit == 0 || req.limit > MAX_LIMIT {
        return Err("limit must be 1..=100");
    }
    if req.page > MAX_PAGE {
        return Err("page out of range");
    }
    if req.categories.len() > MAX_CATEGORIES {
        return Err("too many categories (max 16)");
    }
    Ok(())
}

fn parse_upload(text: &str) -> core::result::Result<NzbUploadRequest, &'static str> {
    serde_json::from_str(text).map_err(|_| "body must be NzbUploadRequest JSON")
}

fn check_upload(req: &NzbUploadRequest) -> core::result::Result<(), &'static str> {
    if req.filename.is_empty() || req.filename.len() > 255 {
        return Err("filename must be 1..=255 chars");
    }
    Ok(())
}

fn intake_rejection_parts(rejection: &IntakeRejection) -> (u16, serde_json::Value) {
    let error = ApiError::from(*rejection);
    let status = error.status;
    let mut body = serde_json::json!({
        "code": error.code,
        "message": error.message,
        "retryable": error.retryable,
        "error": rejection.message(),
    });
    body["intake_code"] = serde_json::Value::String(rejection.code().into());
    body["intake_config_version"] = nzb_intake::INTAKE_CONFIG_VERSION.into();
    match *rejection {
        IntakeRejection::TooLarge {
            size_bytes,
            max_bytes,
        } => {
            body["size_bytes"] = size_bytes.into();
            body["max_bytes"] = max_bytes.into();
        }
        IntakeRejection::TooManyFiles { count, max } => {
            body["file_count"] = count.into();
            body["max_files"] = max.into();
        }
        IntakeRejection::TooManySegments { count, max } => {
            body["segment_count"] = count.into();
            body["max_segments"] = max.into();
        }
        IntakeRejection::DeclaredBytesOverCap { declared, max } => {
            body["declared_bytes"] = declared.into();
            body["max_declared_bytes"] = max.into();
        }
        IntakeRejection::Empty | IntakeRejection::NotNzb | IntakeRejection::Malformed => {}
    }
    (status, body)
}

fn intake_rejection_response(rejection: &IntakeRejection) -> Result<Response> {
    let (status, body) = intake_rejection_parts(rejection);
    Response::from_json(&body).map(|r| {
        r.with_status(status)
            .with_headers(headers_json().unwrap_or_default())
    })
}

async fn try_enqueue(env: &Env, msg: &QueueMsg) -> bool {
    match env.queue(dispatch::INGEST_QUEUE_BINDING) {
        Ok(queue) => match queue.send(msg.clone()).await {
            Ok(()) => true,
            Err(_) => {
                emit(
                    Level::Error,
                    &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                    "ingest.queue.enqueue_failed",
                    serde_json::json!({"build_sha": build_sha_from_env(env)}),
                );
                false
            }
        },
        Err(_) => {
            emit(
                Level::Error,
                &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                "ingest.queue.binding_missing",
                serde_json::json!({"build_sha": build_sha_from_env(env)}),
            );
            false
        }
    }
}

fn meter_entry_stage(source: JobSource) -> &'static str {
    match source {
        JobSource::IndexerSearch => "search",
        JobSource::NzbUpload => "parse",
    }
}

struct EdgeMeterSink<'a> {
    env: &'a Env,
}

impl MeterSink for EdgeMeterSink<'_> {
    fn send(
        &mut self,
        dataset: &str,
        body: serde_json::Value,
    ) -> Result<u16, MeterTransportReason> {
        debug_assert_eq!(dataset, METER_DATASET);
        let dataset = MeterTransportReason::BindingMissing
            .redact(self.env.analytics_engine(METER_DATASET_BINDING))?;
        let stage = body.get("stage").and_then(|v| v.as_str()).unwrap_or("");
        let attempt = body.get("attempt").and_then(|v| v.as_u64()).unwrap_or(0) as f64;
        let job_id = body.get("job_id").and_then(|v| v.as_str()).unwrap_or("");
        let user_id = body.get("user_id").and_then(|v| v.as_str()).unwrap_or("");
        let outcome = body.get("outcome").and_then(|v| v.as_str()).unwrap_or("");
        let event_json = body.to_string();
        let point = worker::AnalyticsEngineDataPointBuilder::new()
            .indexes([stage])
            .blobs([event_json.as_str(), job_id, user_id, outcome])
            .doubles([attempt])
            .build();
        MeterTransportReason::WriteFailed.redact(dataset.write_data_point(&point))?;
        Ok(200)
    }
}

pub fn meter_failure_fields(err: &MeterWriteError, build_sha: String) -> serde_json::Value {
    serde_json::json!({"build_sha": build_sha, "reason": err.reason_code()})
}

enum MeterStage {
    Entry,
    Match,
    Transcode,
    Write(checkpoint::WriteEvent),
}

fn try_meter(
    env: &Env,
    msg: &QueueMsg,
    stage: MeterStage,
    outcome: MeterOutcome,
) -> Result<(), MeterWriteError> {
    let stage = match stage {
        MeterStage::Entry => meter_entry_stage(msg.source),
        MeterStage::Match => "match",
        MeterStage::Transcode => "transcode",
        MeterStage::Write(event) if event.for_job(&msg.job_id) => "write",
        MeterStage::Write(_) => return Err(MeterWriteError::InvalidEvent),
    };
    let mut sink = EdgeMeterSink { env };
    match emit_meter(&mut sink, msg, stage, outcome) {
        Ok(()) => Ok(()),
        Err(err @ MeterWriteError::Transport(MeterTransportReason::BindingMissing)) => {
            emit(
                Level::Error,
                &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                "ingest.meter.binding_missing",
                meter_failure_fields(&err, build_sha_from_env(env)),
            );
            Err(err)
        }
        Err(err) => {
            emit(
                Level::Error,
                &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                "ingest.meter.write_failed",
                meter_failure_fields(&err, build_sha_from_env(env)),
            );
            Err(err)
        }
    }
}

fn meter_failure_http(err: &MeterWriteError) -> http::Response<Vec<u8>> {
    let mut response = http::Response::builder().status(err.http_status()).header(
        http::header::CONTENT_TYPE,
        "application/json; charset=utf-8",
    );
    let api_error = if err.is_retryable() {
        response = response.header(http::header::RETRY_AFTER, "5");
        ApiError::service_unavailable("service unavailable")
    } else {
        ApiError::invalid_request("unknown meter stage")
    };
    response
        .body(api_error.body_json().into_bytes())
        .expect("fixed meter response is valid")
}

fn meter_failure_response(err: &MeterWriteError) -> Result<Response> {
    let (parts, body) = meter_failure_http(err).into_parts();
    Ok(Response::from_body(worker::ResponseBody::Body(body))?
        .with_status(parts.status.as_u16())
        .with_headers(parts.headers.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum AdmissionMark {
    Pending,
    Busy,
    Queued,
}

trait AdmissionLedger {
    async fn record_stage_once(
        &mut self,
        job_id: &str,
        stage: &str,
    ) -> Result<AdmissionMark, MeterWriteError>;
    async fn mark_queued(&mut self, job_id: &str, stage: &str) -> Result<(), MeterWriteError>;
    async fn release_claim(&mut self, job_id: &str, stage: &str);
}

const ADMISSION_CLAIM_LEASE_SECS: u64 = 30;

#[allow(dead_code, reason = "pinned by unit tests against admission_claim_sql")]
fn admission_claim_lease_secs() -> u64 {
    ADMISSION_CLAIM_LEASE_SECS
}

fn admission_ensure_sql() -> &'static str {
    "INSERT INTO metered_admission (job_id, stage, state) VALUES ($1, $2, 'pending') \
     ON CONFLICT (job_id, stage) DO NOTHING"
}

// One autocommit UPDATE per claim: Postgres's row lock lets one claimant win, and
// Hyperdrive's transaction pooling rules out session advisory locks.
// Queued rows reopen after 15 days because Cloudflare Queues keep a message 14 at most.
fn admission_claim_sql() -> &'static str {
    "UPDATE metered_admission SET state = 'claimed', claimed_at = now(), claim_epoch = claim_epoch + 1 \
     WHERE job_id = $1 AND stage = $2 \
     AND (state = 'pending' \
       OR (state = 'claimed' AND claimed_at < now() - INTERVAL '30 seconds') \
       OR (state = 'queued' AND queued_at < now() - INTERVAL '15 days')) \
     RETURNING claim_epoch"
}

fn admission_read_mark_sql() -> &'static str {
    // UPDATE ... RETURNING is not cacheable by Hyperdrive. A no-op assignment
    // gives a fresh conflict-state read after a failed claim.
    "UPDATE metered_admission SET state = state WHERE job_id = $1 AND stage = $2 RETURNING state"
}

fn admission_mark_queued_sql() -> &'static str {
    "UPDATE metered_admission SET state = 'queued', claimed_at = NULL, queued_at = now() \
     WHERE job_id = $1 AND stage = $2 AND state = 'claimed' AND claim_epoch = $3"
}

fn admission_release_sql() -> &'static str {
    "UPDATE metered_admission SET state = 'pending', claimed_at = NULL \
     WHERE job_id = $1 AND stage = $2 AND state = 'claimed' AND claim_epoch = $3"
}

/// The Debug/Display of `tokio_postgres::Error` can embed server detail
/// (constraint names, key values, connection context), so the commit path
/// logs this code only.
fn admission_commit_sqlstate(error: &tokio_postgres::Error) -> &str {
    error
        .as_db_error()
        .map(|db| db.code().code())
        .unwrap_or("none")
}

struct PgAdmissionLedger {
    env: Env,
    trace_id: String,
    claim_epoch: Option<i64>,
}

pub(crate) async fn library_db_client(
    env: &Env,
    trace_id: &str,
) -> Result<tokio_postgres::Client, ()> {
    let hyperdrive = env
        .hyperdrive(crate::library::LIBRARY_DB_BINDING)
        .map_err(|_| {
            emit(
                Level::Error,
                trace_id,
                "ingest.library_db.binding_missing",
                serde_json::json!({"build_sha": build_sha_from_env(env)}),
            );
        })?;
    let socket = worker::Socket::builder()
        .secure_transport(worker::SecureTransport::StartTls)
        .connect(hyperdrive.host(), hyperdrive.port())
        .map_err(|_| ())?;
    let config: tokio_postgres::Config = hyperdrive.connection_string().parse().map_err(|_| ())?;
    crate::library::with_db_deadline(
        async {
            let (client, connection) = config
                .connect_raw(socket, worker::postgres_tls::PassthroughTls)
                .await
                .map_err(|_| ())?;
            let trace_id = trace_id.to_string();
            let connection_build_sha = build_sha_from_env(env);
            wasm_bindgen_futures::spawn_local(async move {
                if connection.await.is_err() {
                    emit(
                        Level::Error,
                        &trace_id,
                        "ingest.library_db.connection_failed",
                        serde_json::json!({"build_sha": connection_build_sha}),
                    );
                }
            });
            Ok(client)
        },
        worker::Delay::from(std::time::Duration::from_millis(
            crate::library::LIBRARY_DB_DEADLINE_MS,
        )),
        || (),
    )
    .await
}

impl PgAdmissionLedger {
    fn from_env(env: &Env, trace_id: &str) -> Self {
        Self {
            env: env.clone(),
            trace_id: trace_id.to_string(),
            claim_epoch: None,
        }
    }

    async fn client(&self) -> Result<tokio_postgres::Client, MeterWriteError> {
        library_db_client(&self.env, &self.trace_id)
            .await
            .map_err(|()| MeterWriteError::AdmissionLedgerUnavailable)
    }
}

impl AdmissionLedger for PgAdmissionLedger {
    async fn record_stage_once(
        &mut self,
        job_id: &str,
        stage: &str,
    ) -> Result<AdmissionMark, MeterWriteError> {
        let unavailable = || MeterWriteError::AdmissionLedgerUnavailable;
        crate::library::with_db_deadline(
            async {
                let client = self.client().await?;
                client
                    .execute(admission_ensure_sql(), &[&job_id, &stage])
                    .await
                    .map_err(|_| unavailable())?;
                let claimed = client
                    .query_opt(admission_claim_sql(), &[&job_id, &stage])
                    .await
                    .map_err(|_| unavailable())?;
                if let Some(row) = claimed {
                    self.claim_epoch = Some(row.get(0));
                    Ok(AdmissionMark::Pending)
                } else {
                    let row = client
                        .query_opt(admission_read_mark_sql(), &[&job_id, &stage])
                        .await
                        .map_err(|_| unavailable())?;
                    match row {
                        Some(row) => {
                            let state: String = row.get(0);
                            if state == "queued" {
                                Ok(AdmissionMark::Queued)
                            } else {
                                Ok(AdmissionMark::Busy)
                            }
                        }
                        None => Err(unavailable()),
                    }
                }
            },
            worker::Delay::from(std::time::Duration::from_millis(
                crate::library::LIBRARY_DB_DEADLINE_MS,
            )),
            || MeterWriteError::AdmissionLedgerUnavailable,
        )
        .await
    }

    async fn mark_queued(&mut self, job_id: &str, stage: &str) -> Result<(), MeterWriteError> {
        let claim_epoch = self
            .claim_epoch
            .ok_or(MeterWriteError::AdmissionLedgerUnavailable)?;
        crate::library::with_db_deadline(
            async {
                let client = self.client().await?;
                let updated = client
                    .execute(
                        admission_mark_queued_sql(),
                        &[&job_id, &stage, &claim_epoch],
                    )
                    .await
                    .map_err(|e| {
                        emit(
                            Level::Error,
                            &self.trace_id,
                            "ingest.admission.commit_failed",
                            serde_json::json!({
                                "build_sha": build_sha_from_env(&self.env),
                                "sqlstate": admission_commit_sqlstate(&e),
                            }),
                        );
                        MeterWriteError::AdmissionLedgerUnavailable
                    })?;
                if updated != 1 {
                    Err(MeterWriteError::AdmissionLedgerUnavailable)
                } else {
                    Ok(())
                }
            },
            worker::Delay::from(std::time::Duration::from_millis(
                crate::library::LIBRARY_DB_DEADLINE_MS,
            )),
            || MeterWriteError::AdmissionLedgerUnavailable,
        )
        .await
    }

    async fn release_claim(&mut self, job_id: &str, stage: &str) {
        let Some(claim_epoch) = self.claim_epoch else {
            return;
        };
        let _ = crate::library::with_db_deadline(
            async {
                let client = self.client().await.map_err(|_| ())?;
                client
                    .execute(admission_release_sql(), &[&job_id, &stage, &claim_epoch])
                    .await
                    .map_err(|_| ())?;
                Ok::<(), ()>(())
            },
            worker::Delay::from(std::time::Duration::from_millis(
                crate::library::LIBRARY_DB_DEADLINE_MS,
            )),
            || (),
        )
        .await;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AdmissionDecision {
    AlreadyQueued,
    Busy,
    Admitted,
    QueueUnavailable,
    MeterUnavailable(MeterWriteError),
}

async fn drive_metered_admission<L, Q, QF, M, MF>(
    ledger: &mut L,
    msg: &QueueMsg,
    stage: &str,
    mut queue_send: Q,
    mut meter_emit: M,
) -> AdmissionDecision
where
    L: AdmissionLedger,
    Q: FnMut() -> QF,
    QF: core::future::Future<Output = bool>,
    M: FnMut(MeterOutcome) -> MF,
    MF: core::future::Future<Output = Result<(), MeterWriteError>>,
{
    if !crate::queue::WORKFLOW_STEPS.contains(&stage) {
        return AdmissionDecision::MeterUnavailable(MeterWriteError::UnknownStage);
    }
    let mark = match ledger.record_stage_once(&msg.job_id, stage).await {
        Ok(mark) => mark,
        Err(e) => return AdmissionDecision::MeterUnavailable(e),
    };
    if mark == AdmissionMark::Queued {
        return AdmissionDecision::AlreadyQueued;
    }
    if mark == AdmissionMark::Busy {
        return AdmissionDecision::Busy;
    }
    if !queue_send().await {
        ledger.release_claim(&msg.job_id, stage).await;
        return AdmissionDecision::QueueUnavailable;
    }
    if let Err(e) = meter_emit(MeterOutcome::Ok).await {
        ledger.release_claim(&msg.job_id, stage).await;
        return AdmissionDecision::MeterUnavailable(e);
    }
    if let Err(e) = ledger.mark_queued(&msg.job_id, stage).await {
        ledger.release_claim(&msg.job_id, stage).await;
        return AdmissionDecision::MeterUnavailable(e);
    }
    AdmissionDecision::Admitted
}

async fn ensure_admission_checkpoint(env: &Env, msg: &QueueMsg) {
    let (revision, existing) = match checkpoint::read(env, &msg.job_id).await {
        Ok(existing) => existing,
        Err(_) => {
            emit(
                Level::Error,
                &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                "ingest.admission_checkpoint.read_failed",
                serde_json::json!({"build_sha": build_sha_from_env(env)}),
            );
            return;
        }
    };
    let plan = checkpoint::admission_plan(existing.as_ref(), msg);
    if let Some(cp) = &plan.write {
        match checkpoint::put(env, &revision, cp).await {
            Ok(checkpoint::Commit::Saved) => {}
            Ok(checkpoint::Commit::Superseded) => return,
            Err(_) => {
                emit(
                    Level::Error,
                    &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                    "ingest.admission_checkpoint.write_failed",
                    serde_json::json!({"build_sha": build_sha_from_env(env)}),
                );
                return;
            }
        }
    }
    if plan.reenqueue_after_write && !try_enqueue(env, msg).await {
        emit(
            Level::Error,
            &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
            "ingest.admission_checkpoint.redrive_enqueue_failed",
            serde_json::json!({"build_sha": build_sha_from_env(env)}),
        );
    }
}

async fn admit_metered_job(
    env: &Env,
    ledger: &mut impl AdmissionLedger,
    msg: &QueueMsg,
    stage: &str,
    source: &str,
    extra: serde_json::Value,
) -> Result<Response> {
    match drive_metered_admission(
        ledger,
        msg,
        stage,
        || try_enqueue(env, msg),
        |outcome| async move { try_meter(env, msg, MeterStage::Entry, outcome) },
    )
    .await
    {
        AdmissionDecision::Admitted => {
            ensure_admission_checkpoint(env, msg).await;
            queued_envelope(msg, source, true, extra)
        }
        AdmissionDecision::AlreadyQueued => match checkpoint::get(env, &msg.job_id).await {
            Ok(cp)
                if checkpoint::replay_decision(cp.as_ref(), msg)
                    == checkpoint::ReplayDecision::Conflict =>
            {
                json_error(ApiError::conflict(
                    "this job previously failed; check its status before re-posting",
                ))
            }
            Ok(_) => queued_envelope(msg, source, true, extra),
            Err(_) => {
                emit(
                    Level::Error,
                    &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                    "ingest.replay_checkpoint.read_failed",
                    serde_json::json!({"build_sha": build_sha_from_env(env)}),
                );
                queued_envelope(msg, source, true, extra)
            }
        },
        AdmissionDecision::Busy => service_unavailable("admission is in progress; retry shortly"),
        AdmissionDecision::QueueUnavailable => queued_envelope(msg, source, false, extra),
        AdmissionDecision::MeterUnavailable(e) => meter_failure_response(&e),
    }
}

fn queued_body(
    msg: &QueueMsg,
    source: &str,
    queued: bool,
    extra: serde_json::Value,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "stage": "queued",
        "source": source,
        "status": if queued { "queued" } else { "retry" },
        "job_id": msg.job_id,
        "idempotency_key": msg.idempotency_key,
    });
    if !queued {
        body["code"] = serde_json::Value::String("service_unavailable".into());
        body["message"] = serde_json::Value::String(
            "Queue unavailable; nothing was accepted, retry shortly.".into(),
        );
        body["retryable"] = serde_json::Value::Bool(true);
        body["hint"] = body["message"].clone();
    }
    if let serde_json::Value::Object(map) = extra {
        if let serde_json::Value::Object(ref mut body_map) = body {
            body_map.extend(map);
        }
    }
    body
}

fn queued_envelope(
    msg: &QueueMsg,
    source: &str,
    queued: bool,
    extra: serde_json::Value,
) -> Result<Response> {
    let body = queued_body(msg, source, queued, extra);
    if !queued {
        let headers = headers_json().unwrap_or_default();
        headers.append("retry-after", "5")?;
        return Response::from_json(&body).map(|r| r.with_status(503).with_headers(headers));
    }
    accepted(body)
}

/// A failed write is confirmed with a read before giving up: KV rate-limits
/// same-key writes (1/s), and the key is the content hash, so a client retry
/// inside a second — or a retry racing its own first write — can 429 even
/// though the bytes are already stored.
async fn store_upload_payload(env: &Env, payload_ref: &str, nzb_xml: &str, trace_id: &str) -> bool {
    match env.kv(dispatch::PAYLOAD_KV_BINDING) {
        Ok(store) => match store.put(payload_ref, nzb_xml.to_string()) {
            Ok(put) => match put
                .expiration_ttl(dispatch::PAYLOAD_TTL_SECS)
                .execute()
                .await
            {
                Ok(()) => true,
                Err(_) => {
                    emit(
                        Level::Error,
                        trace_id,
                        "ingest.payload.write_failed",
                        serde_json::json!({"build_sha": build_sha_from_env(env)}),
                    );
                    matches!(store.get(payload_ref).text().await, Ok(Some(_)))
                }
            },
            Err(_) => {
                emit(
                    Level::Error,
                    trace_id,
                    "ingest.payload.put_failed",
                    serde_json::json!({"build_sha": build_sha_from_env(env)}),
                );
                false
            }
        },
        Err(_) => {
            emit(
                Level::Error,
                trace_id,
                "ingest.payload.binding_missing",
                serde_json::json!({"build_sha": build_sha_from_env(env)}),
            );
            false
        }
    }
}

async fn search(req: &mut Request, ctx: &RouteContext<String>, trace_id: &str) -> Result<Response> {
    let caller = match authenticate_caller(req, &ctx.env, trace_id) {
        Ok(caller) => caller,
        Err(refused) => return refused,
    };
    let text = match read_capped_text(req, MAX_SEARCH_BODY_BYTES).await {
        Ok(text) => text,
        Err(err) => return json_error(err),
    };
    let parsed = match parse_search(&text) {
        Ok(parsed) => parsed,
        Err(message) => return json_error(ApiError::invalid_request(message)),
    };
    if let Err(message) = check_search(&parsed) {
        return json_error(ApiError::invalid_request(message));
    }
    if let Err(message) = caller_auth::bind_body_user(&caller, parsed.user_id.as_deref()) {
        return json_error(ApiError::invalid_request(message));
    }
    if let rate_limit::SearchDecision::Deny { retry_after_secs } =
        check_search_attempt(req, &ctx.env, &caller.user_id)
    {
        return search_rate_limited_response(retry_after_secs);
    }
    let q = parsed.query.trim().to_string();
    let mut msg = match dispatch::build_search_dispatch(
        &caller.user_id,
        &q,
        &parsed.indexer_ref,
        &parsed.categories,
        parsed.limit,
        parsed.page,
    ) {
        Ok(msg) => msg,
        Err(message) => return json_error(ApiError::invalid_request(message)),
    };
    msg.trace_id = Some(trace_id.to_string());
    let build_sha = build_sha_from_env(&ctx.env);
    emit(
        Level::Info,
        trace_id,
        "ingest.search.received",
        serde_json::json!({"job_id": msg.job_id, "q_len": q.len(), "build_sha": build_sha}),
    );
    let mut ledger = PgAdmissionLedger::from_env(&ctx.env, trace_id);
    return admit_metered_job(
        &ctx.env,
        &mut ledger,
        &msg,
        meter_entry_stage(msg.source),
        "indexer_search",
        serde_json::json!({}),
    )
    .await;
}

async fn upload_nzb(
    req: &mut Request,
    ctx: &RouteContext<String>,
    trace_id: &str,
) -> Result<Response> {
    let caller = match authenticate_caller(req, &ctx.env, trace_id) {
        Ok(caller) => caller,
        Err(refused) => return refused,
    };
    let text = match read_capped_text(req, MAX_UPLOAD_BODY_BYTES).await {
        Ok(text) => text,
        Err(err) => return json_error(err),
    };
    let parsed = match parse_upload(&text) {
        Ok(parsed) => parsed,
        Err(message) => return json_error(ApiError::invalid_request(message)),
    };
    if let Err(message) = check_upload(&parsed) {
        return json_error(ApiError::invalid_request(message));
    }
    if let Err(message) = caller_auth::bind_body_user(&caller, parsed.user_id.as_deref()) {
        return json_error(ApiError::invalid_request(message));
    }
    match estimate_nzb(&parsed.nzb_xml) {
        Err(rejection) => intake_rejection_response(&rejection),
        Ok(est) => {
            match crate::parse::parse_upload(parsed.nzb_xml.as_bytes(), &est) {
                Ok(_) => {}
                Err(crate::parse::ParseRejection::Invalid(message)) => {
                    return json_error(ApiError::invalid_request(message))
                }
                Err(crate::parse::ParseRejection::TooLarge) => {
                    return json_error(ApiError::payload_too_large(
                        "nzb exceeds shared parser limits",
                    ))
                }
            }
            let mut msg = match dispatch::build_upload_dispatch(&caller.user_id, &parsed.nzb_xml) {
                Ok(msg) => msg,
                Err(message) => return json_error(ApiError::invalid_request(message)),
            };
            msg.trace_id = Some(trace_id.to_string());
            let build_sha = build_sha_from_env(&ctx.env);
            let payload_ref = msg.payload_ref.clone().unwrap_or_default();
            if payload_ref.is_empty()
                || !store_upload_payload(&ctx.env, &payload_ref, &parsed.nzb_xml, trace_id).await
            {
                emit(
                    Level::Error,
                    trace_id,
                    "ingest.payload.store_failed",
                    serde_json::json!({"source": "nzb_upload", "build_sha": build_sha}),
                );
                return service_unavailable("payload store unavailable; nothing was accepted");
            }
            emit(
                Level::Info,
                trace_id,
                "ingest.upload.received",
                serde_json::json!({
                    "job_id": msg.job_id,
                    "file_count": est.file_count,
                    "segment_count": est.segment_count,
                    "build_sha": build_sha,
                }),
            );
            let mut ledger = PgAdmissionLedger::from_env(&ctx.env, trace_id);
            return admit_metered_job(
                &ctx.env,
                &mut ledger,
                &msg,
                meter_entry_stage(msg.source),
                "nzb_upload",
                serde_json::json!({
                    "file_count": est.file_count,
                    "segment_count": est.segment_count,
                }),
            )
            .await;
        }
    }
}

fn healthz() -> Result<Response> {
    let health = health_response_parts();
    let headers = worker::Headers::new();
    for (name, value) in health.headers {
        headers.append(&name, &value)?;
    }
    Response::from_body(worker::ResponseBody::Body(health.body))
        .map(|response| response.with_status(health.status).with_headers(headers))
}

async fn job_status(req: &Request, ctx: &RouteContext<String>, trace_id: &str) -> Result<Response> {
    let caller = match authenticate_caller(req, &ctx.env, trace_id) {
        Ok(caller) => caller,
        Err(refused) => return refused,
    };
    let id = ctx.param("id").cloned().unwrap_or_default();
    if !validate_job_id(&id) {
        return json_error(ApiError::not_found("unknown job id"));
    }
    let build_sha = build_sha_from_env(&ctx.env);
    emit(
        Level::Info,
        trace_id,
        "ingest.job.status_checked",
        serde_json::json!({"job_id": id, "build_sha": build_sha}),
    );
    match owned_checkpoint(&caller, checkpoint::get(&ctx.env, &id).await) {
        Ok(Some(cp)) => Response::from_json(&cp.public_status()),
        Ok(None) => json_error(ApiError::not_found("unknown job id")),
        Err(()) => service_unavailable("checkpoint store unavailable"),
    }
}

fn owned_checkpoint<E>(
    caller: &Caller,
    loaded: core::result::Result<Option<jobs::JobCheckpoint>, E>,
) -> core::result::Result<Option<jobs::JobCheckpoint>, ()> {
    match loaded {
        Ok(Some(cp)) if caller_auth::owns_job(caller, &cp.user_id) => Ok(Some(cp)),
        Ok(_) => Ok(None),
        Err(_) => Err(()),
    }
}

pub mod admin_auto_publish;
pub mod admin_review;
pub mod catalogue_publication;
pub mod cleanup_dispatch;
pub mod multipart;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nzb_intake::{MAX_FILES, MAX_NZB_BYTES};

    fn search_body(
        query: &str,
        indexer_ref: &str,
        categories: &[u32],
        limit: u32,
        page: u32,
    ) -> String {
        serde_json::json!({
            "user_id": "user_01",
            "query": query,
            "indexer_ref": indexer_ref,
            "categories": categories,
            "limit": limit,
            "page": page,
        })
        .to_string()
    }

    #[test]
    fn health_response_is_uncached_json_without_dependencies() {
        let response = health_response_parts();
        assert_eq!(response.status, http::StatusCode::OK.as_u16());
        assert_eq!(response.headers.len(), 2);
        assert!(response
            .headers
            .contains(&("content-type".to_owned(), "application/json".to_owned())));
        assert!(response
            .headers
            .contains(&("cache-control".to_owned(), "no-store".to_owned())));
        assert_eq!(response.body, br#"{"ok":true}"#);
    }

    #[test]
    fn healthz_route_contract_precedes_the_catchall() {
        // Worker Response/Headers require wasm-bindgen.
        let source = include_str!("lib.rs");
        let router = source
            .split_once("\npub async fn main(")
            .expect("worker entrypoint must exist")
            .1;
        let route = router
            .find(".get_async(\"/healthz\", |_, _| async { healthz() })")
            .expect("GET /healthz must dispatch to its handler");
        let catchall = router
            .find(".or_else_any_method_async")
            .expect("router must retain its catch-all");
        assert!(
            route < catchall,
            "healthz must be registered before catch-all"
        );
        assert_eq!(router.matches("\"/healthz\"").count(), 1);

        let handler = source
            .split_once("fn healthz() -> Result<Response> {")
            .expect("healthz handler must exist")
            .1
            .split_once("\n}\n")
            .expect("healthz handler must close")
            .0;
        let compact = |text: &str| {
            text.chars()
                .filter(|ch| !ch.is_whitespace())
                .collect::<String>()
        };
        assert_eq!(
            compact(handler),
            compact(
                r#"let health = health_response_parts();
    let headers = worker::Headers::new();
    for (name, value) in health.headers {
        headers.append(&name, &value)?;
    }
    Response::from_body(worker::ResponseBody::Body(health.body))
        .map(|response| response.with_status(health.status).with_headers(headers))"#
            )
        );
    }

    #[test]
    fn search_source_ip_takes_only_a_clean_ip_literal() {
        assert_eq!(
            search_source_ip(Some("203.0.113.9".to_string())),
            "203.0.113.9"
        );
        assert_eq!(search_source_ip(None), "unknown");
        assert_eq!(
            search_source_ip(Some("203.0.113.9\nINJECTED".to_string())),
            "unknown"
        );
        assert_eq!(search_source_ip(Some("not-an-ip".to_string())), "unknown");
        assert_eq!(
            search_source_ip(Some("2001:db8:1:2:3:4:5:6".to_string())),
            search_source_ip(Some("2001:db8:1:2:ffff:ffff:ffff:ffff".to_string()))
        );
        assert_ne!(
            search_source_ip(Some("2001:db8:1:2::1".to_string())),
            search_source_ip(Some("2001:db8:1:3::1".to_string()))
        );
    }

    #[test]
    fn search_gate_glue_enforces_configured_cap_end_to_end() {
        use rate_limit::{SearchDecision, SearchRateLimitConfig, SearchThrottleStore};
        let only = |name: &'static str, value: &'static str| {
            SearchRateLimitConfig::from_vars(&search_throttle_vars_from_lookup(|key| {
                (key == name).then(|| value.to_string())
            }))
        };
        let defaults = SearchRateLimitConfig::default();
        assert_eq!(
            SearchRateLimitConfig::from_vars(&search_throttle_vars_from_lookup(|_| None)),
            defaults
        );
        assert_eq!(
            only("SEARCH_RATE_LIMIT_MAX", "3"),
            SearchRateLimitConfig {
                max_attempts: 3,
                ..defaults
            }
        );
        assert_eq!(
            only("SEARCH_RATE_LIMIT_WINDOW_SECS", "120"),
            SearchRateLimitConfig {
                window_secs: 120,
                ..defaults
            }
        );
        assert_eq!(SEARCH_RATE_LIMIT_VAR_NAMES.len(), 2);
        let get_var = |key: &str| match key {
            "SEARCH_RATE_LIMIT_MAX" => Some("2".to_string()),
            "SEARCH_RATE_LIMIT_WINDOW_SECS" => Some("120".to_string()),
            _ => None,
        };
        let at_ip = |ip: &'static str| {
            move |name: &str| (name == "cf-connecting-ip").then(|| ip.to_string())
        };
        let mut store = SearchThrottleStore::new();
        let attempt = |store: &mut SearchThrottleStore, ip: &'static str, user: &str| {
            check_search_attempt_in(store, at_ip(ip), get_var, user, 1_000)
        };
        assert_eq!(
            attempt(&mut store, "203.0.113.7", "user_a"),
            SearchDecision::Allow
        );
        assert_eq!(
            attempt(&mut store, "203.0.113.7", "user_a"),
            SearchDecision::Allow
        );
        assert_eq!(
            attempt(&mut store, "203.0.113.7", "user_a"),
            SearchDecision::Deny {
                retry_after_secs: 60
            }
        );
        assert!(matches!(
            attempt(&mut store, "203.0.113.7", "user_b"),
            SearchDecision::Deny { .. }
        ));
        assert_eq!(
            attempt(&mut store, "203.0.113.8", "user_b"),
            SearchDecision::Allow
        );
        assert!(matches!(
            attempt(&mut store, "203.0.113.8", "user_a"),
            SearchDecision::Deny { .. }
        ));
    }

    #[test]
    fn search_route_denial_short_circuits_before_dispatch() {
        // The route itself needs wasm-bindgen.
        let source = include_str!("lib.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        let route = production
            .split_once("async fn search(req: &mut Request")
            .expect("search route must exist")
            .1
            .split_once("\nasync fn ")
            .expect("a following route must bound the body")
            .0;
        let gate = route
            .find("check_search_attempt(req, &ctx.env, &caller.user_id)")
            .expect("search route must run the throttle gate");
        let denied = route
            .find("return search_rate_limited_response(retry_after_secs);")
            .expect("throttle denial must return the 429 response");
        let dispatch = route
            .find("build_search_dispatch(")
            .expect("search route must build a dispatch");
        assert!(gate < denied && denied < dispatch);
        let wrapper = production
            .split_once("fn check_search_attempt(req: &Request")
            .expect("check_search_attempt wrapper must exist")
            .1
            .split_once("\nfn ")
            .expect("a following fn must bound the wrapper body")
            .0;
        assert!(
            wrapper.contains("check_search_attempt_in("),
            "check_search_attempt must run the pinned glue"
        );
        assert!(
            wrapper.contains("SEARCH_THROTTLE.with("),
            "check_search_attempt must use the per-isolate store"
        );
        assert!(
            !wrapper.contains("SearchDecision::Allow"),
            "check_search_attempt must not short-circuit the glue with Allow"
        );
    }

    const AUTH_SECRET: &str = "test-secret-test-secret-test-secret!";
    const AUTH_NOW: u64 = 1_800_000_000;

    fn bearer_for(user_id: &str) -> String {
        format!(
            "Bearer {}",
            caller_auth::issue(
                user_id,
                caller_auth::INGEST_WRITE_SCOPE,
                AUTH_NOW + 600,
                AUTH_SECRET.as_bytes()
            )
        )
    }

    fn caller(user_id: &str) -> Caller {
        caller_auth_decision(Some(&bearer_for(user_id)), Some(AUTH_SECRET), AUTH_NOW).unwrap()
    }

    fn production_route(signature: &str) -> &'static str {
        let opening = signature.find('(').expect("missing route parameter list");
        let rest = include_str!("lib.rs")
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0
            .split_once(&signature[..=opening])
            .unwrap_or_else(|| panic!("route {signature} must exist"))
            .1;
        rest.split_once("\nasync fn ")
            .map_or(rest, |(body, _)| body)
    }

    #[test]
    fn unauthenticated_caller_gets_generic_401_and_missing_secret_fails_closed() {
        assert_eq!(caller("user_01").user_id, "user_01");
        for header in [None, Some("Bearer v1.00.00"), Some("user_01")] {
            let err = caller_auth_decision(header, Some(AUTH_SECRET), AUTH_NOW).unwrap_err();
            assert_eq!((err.status, err.code), (401, "unauthorized"), "{header:?}");
            assert_eq!(err.message, "authentication required");
        }
        let err = caller_auth_decision(Some(&bearer_for("user_01")), None, AUTH_NOW).unwrap_err();
        assert_eq!((err.status, err.code), (503, "service_unavailable"));
    }

    #[test]
    fn every_ingest_route_authenticates_before_any_side_effect() {
        // The routes need wasm-bindgen.
        for (signature, first_effect) in [
            ("async fn search(req: &mut Request", "read_capped_text("),
            ("async fn upload_nzb(req: &mut Request", "read_capped_text("),
            ("async fn job_status(req: &Request", "ctx.param(\"id\")"),
        ] {
            let route = production_route(signature);
            let auth = route
                .find("authenticate_caller(req, &ctx.env, trace_id)")
                .unwrap_or_else(|| panic!("{signature} must authenticate"));
            let refused = route
                .find("Err(refused) => return refused,")
                .unwrap_or_else(|| panic!("{signature} must return the refusal"));
            let effect = route.find(first_effect).unwrap();
            assert!(auth < refused && refused < effect, "{signature}");
        }
        let router = include_str!("lib.rs")
            .split_once("\npub async fn main(")
            .unwrap()
            .1;
        assert!(router.contains("job_status(&req, &ctx, &trace_id)"));
    }

    #[test]
    fn job_user_comes_from_the_caller_never_the_body() {
        for (signature, dispatch) in [
            (
                "async fn search(req: &mut Request",
                "build_search_dispatch(",
            ),
            (
                "async fn upload_nzb(req: &mut Request",
                "build_upload_dispatch(",
            ),
        ] {
            let route = production_route(signature);
            let bind = route
                .find("caller_auth::bind_body_user(&caller, parsed.user_id.as_deref())")
                .unwrap_or_else(|| panic!("{signature} must bind the body user"));
            let built = route.find(dispatch).unwrap();
            assert!(bind < built, "{signature}");
            assert!(
                !route.contains("&parsed.user_id"),
                "{signature} trusts the body"
            );
        }
        let me = caller("user_01");
        let spoofed = parse_search(
            &search_body("q", "vault_idx_01-ab", &[], 10, 0)
                .replace("\"user_id\":\"user_01\"", "\"user_id\":\"user_02\""),
        )
        .unwrap();
        assert_eq!(spoofed.user_id.as_deref(), Some("user_02"));
        assert!(check_search(&spoofed).is_ok());
        assert_eq!(
            caller_auth::bind_body_user(&me, spoofed.user_id.as_deref()),
            Err("user_id does not match the authenticated caller")
        );
        let spoofed_upload =
            parse_upload(r#"{"user_id":"user_02","filename":"r.nzb","nzb_xml":"<nzb></nzb>"}"#)
                .unwrap();
        assert!(caller_auth::bind_body_user(&me, spoofed_upload.user_id.as_deref()).is_err());
        let anonymous = parse_upload(r#"{"filename":"r.nzb","nzb_xml":"<nzb></nzb>"}"#).unwrap();
        assert!(check_upload(&anonymous).is_ok());
        assert_eq!(
            caller_auth::bind_body_user(&me, anonymous.user_id.as_deref()),
            Ok(())
        );
    }

    #[test]
    fn cross_user_job_lookup_reads_as_unknown() {
        let msg =
            dispatch::build_search_dispatch("user_01", "q", "vault_idx_01-ab", &[], 10, 0).unwrap();
        let cp = checkpoint::initial(&msg);
        let (owner, other) = (caller("user_01"), caller("user_02"));
        assert_eq!(
            owned_checkpoint::<()>(&owner, Ok(Some(cp.clone()))),
            Ok(Some(cp.clone()))
        );
        assert_eq!(owned_checkpoint::<()>(&other, Ok(Some(cp))), Ok(None));
        assert_eq!(owned_checkpoint::<()>(&other, Ok(None)), Ok(None));
        assert_eq!(owned_checkpoint(&owner, Err("kv down")), Err(()));
        let route = production_route("async fn job_status(req: &Request");
        assert!(route.contains("owned_checkpoint(&caller, checkpoint::get(&ctx.env, &id).await)"));
        assert!(route.contains("Ok(None) => json_error(ApiError::not_found(\"unknown job id\")),"));
    }

    #[test]
    fn upload_stores_the_payload_before_admission() {
        let route = production_route("async fn upload_nzb(req: &mut Request");
        let store = route
            .find("store_upload_payload(")
            .expect("upload must store the bytes");
        let admit = route
            .find("admit_metered_job(")
            .expect("upload must admit the job");
        assert!(store < admit);
    }

    #[test]
    fn search_validation_bounds_query_handle_and_window() {
        let ok = search_body("dark side", "vault_idx_01-ab", &[3000], 25, 0);
        assert!(check_search(&parse_search(&ok).unwrap()).is_ok());
        let bad_query = search_body("", "vault_idx_01-ab", &[], 25, 0);
        assert!(check_search(&parse_search(&bad_query).unwrap()).is_err());
        let bad_handle = search_body("x", "https://i.example?apikey=k", &[], 25, 0);
        assert!(check_search(&parse_search(&bad_handle).unwrap()).is_err());
        let bad_limit = search_body("x", "vault_idx_01-ab", &[], 0, 0);
        assert!(check_search(&parse_search(&bad_limit).unwrap()).is_err());
        let bad_page = search_body("x", "vault_idx_01-ab", &[], 25, MAX_PAGE + 1);
        assert!(check_search(&parse_search(&bad_page).unwrap()).is_err());
        let many: Vec<u32> = (0..(MAX_CATEGORIES as u32 + 1)).collect();
        let bad_cats = search_body("x", "vault_idx_01-ab", &many, 25, 0);
        assert!(check_search(&parse_search(&bad_cats).unwrap()).is_err());
    }

    #[test]
    fn search_validation_counts_query_scalars_not_utf8_bytes() {
        let exact = "\u{e9}".repeat(200);
        let over = "\u{e9}".repeat(201);
        assert_eq!(exact.chars().count(), 200);
        assert_eq!(exact.len(), 400);
        assert_eq!(over.chars().count(), 201);
        let check = |q: &str| {
            check_search(&parse_search(&search_body(q, "vault_idx_01-ab", &[], 25, 0)).unwrap())
        };
        assert_eq!(check(&exact), Ok(()));
        assert_eq!(check(&over), Err("query must be 1..=200 chars"));
        assert_eq!(check(&"x".repeat(200)), Ok(()));
        assert_eq!(check(&"x".repeat(201)), Err("query must be 1..=200 chars"));
        assert_eq!(check(&format!("  {exact}  ")), Ok(()));
        assert_eq!(
            check(&format!("  {over}  ")),
            Err("query must be 1..=200 chars")
        );
        assert_eq!(check("   "), Err("query must be 1..=200 chars"));
    }

    #[test]
    fn chunked_bodies_accumulate_under_a_running_cap() {
        let mut buf = Vec::new();
        assert!(push_chunk(&mut buf, b"hello", 16).is_ok());
        assert!(push_chunk(&mut buf, b" world!", 16).is_ok());
        assert_eq!(buf, b"hello world!");
        assert!(push_chunk(&mut buf, b"overflow", 16).is_err());
        assert_eq!(buf, b"hello world!");
        let mut exact = Vec::new();
        assert!(push_chunk(&mut exact, &[0u8; 16], 16).is_ok());
        assert!(push_chunk(&mut exact, &[0u8; 1], 16).is_err());
    }

    #[test]
    fn unqueued_body_carries_the_error_envelope_with_job_correlation() {
        let msg =
            dispatch::build_search_dispatch("user_01", "dark side", "vault_idx_01-ab", &[], 25, 0)
                .expect("dispatch");
        let body = queued_body(&msg, "indexer_search", false, serde_json::json!({}));
        assert_eq!(
            body["code"],
            serde_json::Value::String("service_unavailable".into())
        );
        assert_eq!(
            body["message"],
            serde_json::Value::String(
                "Queue unavailable; nothing was accepted, retry shortly.".into()
            )
        );
        assert_eq!(body["retryable"], serde_json::Value::Bool(true));
        assert_eq!(
            body["job_id"],
            serde_json::Value::String(msg.job_id.clone())
        );
        assert_eq!(body["status"], serde_json::Value::String("retry".into()));

        let ok = queued_body(&msg, "indexer_search", true, serde_json::json!({}));
        assert_eq!(ok["status"], serde_json::Value::String("queued".into()));
        assert_eq!(ok["job_id"], serde_json::Value::String(msg.job_id.clone()));
    }

    #[test]
    fn intake_corpus_maps_to_registered_envelopes_with_reason_fields() {
        let over_bytes = r#"<?xml version="1.0"?>
<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">
<file poster="a@b" date="1" subject="big.iso">
<groups><group>alt.binaries.music</group></groups>
<segments>
<segment bytes="42949672960" number="1">big-one@news</segment>
<segment bytes="42949672960" number="2">big-two@news</segment>
</segments>
</file>
</nzb>"#;
        let mut file_bomb = String::from("<?xml?><nzb>");
        for _ in 0..(MAX_FILES + 1) {
            file_bomb.push_str("<file></file>");
        }
        file_bomb.push_str("</nzb>");
        let mut segment_bomb = String::from("<?xml?><nzb>");
        for _ in 0..(crate::nzb_intake::MAX_SEGMENTS + 1) {
            segment_bomb.push_str("<segment></segment>");
        }
        segment_bomb.push_str("</nzb>");
        assert!(segment_bomb.len() < MAX_NZB_BYTES);
        let cases: &[(&str, u16, &str, &str)] = &[
            ("", 400, "invalid_request", "NZB_EMPTY"),
            (
                "<html><body>hi</body></html>",
                400,
                "invalid_request",
                "NZB_NOT_NZB",
            ),
            (
                "<?xml?><nzb><file>",
                400,
                "invalid_request",
                "NZB_MALFORMED",
            ),
            (
                over_bytes,
                413,
                "payload_too_large",
                "NZB_DECLARED_BYTES_OVER_CAP",
            ),
            (&file_bomb, 413, "payload_too_large", "NZB_TOO_MANY_FILES"),
            (
                &segment_bomb,
                413,
                "payload_too_large",
                "NZB_TOO_MANY_SEGMENTS",
            ),
            (
                &"x".repeat(MAX_NZB_BYTES + 1),
                413,
                "payload_too_large",
                "NZB_TOO_LARGE",
            ),
        ];
        for (body, status, api_code, intake_code) in cases {
            let rejection = estimate_nzb(body).unwrap_err();
            let (actual_status, actual_body) = intake_rejection_parts(&rejection);
            assert_eq!(actual_status, *status, "status for {intake_code}");
            assert_eq!(actual_body["code"], *api_code, "API code for {intake_code}");
            assert_eq!(actual_body["intake_code"], *intake_code);
            assert_eq!(actual_body["message"], ApiError::from(rejection).message);
            assert_eq!(actual_body["retryable"], false);
            assert_eq!(actual_body["error"], actual_body["message"]);
            assert_eq!(actual_status, rejection.http_status());
            assert_eq!(
                actual_body["intake_config_version"],
                crate::nzb_intake::INTAKE_CONFIG_VERSION
            );
        }
        let (_, over_bytes_body) = intake_rejection_parts(&estimate_nzb(over_bytes).unwrap_err());
        assert!(over_bytes_body["declared_bytes"].as_u64().unwrap() > 0);
        assert!(over_bytes_body["max_declared_bytes"].as_u64().unwrap() > 0);
        let (_, too_large_body) =
            intake_rejection_parts(&estimate_nzb(&"x".repeat(MAX_NZB_BYTES + 1)).unwrap_err());
        assert_eq!(
            too_large_body["max_bytes"].as_u64().unwrap(),
            MAX_NZB_BYTES as u64
        );
        let (_, too_many_files_body) =
            intake_rejection_parts(&estimate_nzb(&file_bomb).unwrap_err());
        assert_eq!(
            too_many_files_body["file_count"].as_u64().unwrap(),
            (MAX_FILES + 1) as u64
        );
        assert_eq!(
            too_many_files_body["max_files"].as_u64().unwrap(),
            MAX_FILES as u64
        );
        let (_, too_many_segments_body) =
            intake_rejection_parts(&estimate_nzb(&segment_bomb).unwrap_err());
        assert_eq!(
            too_many_segments_body["segment_count"].as_u64().unwrap(),
            (crate::nzb_intake::MAX_SEGMENTS + 1) as u64
        );
        assert_eq!(
            too_many_segments_body["max_segments"].as_u64().unwrap(),
            crate::nzb_intake::MAX_SEGMENTS as u64
        );
        assert!(estimate_nzb(crate::fixtures::SMALL_NZB).is_ok());
    }

    #[test]
    fn body_caps_stay_small_and_fit_escaped_nzbs() {
        const {
            assert!(MAX_SEARCH_BODY_BYTES <= 16 * 1024);
            assert!(MAX_UPLOAD_BODY_BYTES >= MAX_NZB_BYTES);
        }
    }

    struct MemLedger {
        marks: std::collections::BTreeMap<(String, String), AdmissionMark>,
        claimed: std::collections::BTreeSet<(String, String)>,
        fail_record: bool,
        fail_commit: bool,
        record_calls: usize,
    }

    impl MemLedger {
        fn new() -> Self {
            Self {
                marks: std::collections::BTreeMap::new(),
                claimed: std::collections::BTreeSet::new(),
                fail_record: false,
                fail_commit: false,
                record_calls: 0,
            }
        }

        fn mark_of(&self, job_id: &str, stage: &str) -> Option<AdmissionMark> {
            self.marks
                .get(&(job_id.to_string(), stage.to_string()))
                .copied()
        }
    }

    impl AdmissionLedger for MemLedger {
        async fn record_stage_once(
            &mut self,
            job_id: &str,
            stage: &str,
        ) -> Result<AdmissionMark, MeterWriteError> {
            self.record_calls += 1;
            if self.fail_record {
                return Err(MeterWriteError::AdmissionLedgerUnavailable);
            }
            let key = (job_id.to_string(), stage.to_string());
            if self.marks.get(&key) == Some(&AdmissionMark::Queued) {
                return Ok(AdmissionMark::Queued);
            }
            if self.claimed.contains(&key) {
                return Ok(AdmissionMark::Busy);
            }
            self.claimed.insert(key.clone());
            self.marks.entry(key).or_insert(AdmissionMark::Pending);
            Ok(AdmissionMark::Pending)
        }

        async fn mark_queued(&mut self, job_id: &str, stage: &str) -> Result<(), MeterWriteError> {
            if self.fail_commit {
                return Err(MeterWriteError::AdmissionLedgerUnavailable);
            }
            let key = (job_id.to_string(), stage.to_string());
            if !self.claimed.remove(&key) {
                return Err(MeterWriteError::AdmissionLedgerUnavailable);
            }
            self.marks.insert(key, AdmissionMark::Queued);
            Ok(())
        }

        async fn release_claim(&mut self, job_id: &str, stage: &str) {
            self.claimed
                .remove(&(job_id.to_string(), stage.to_string()));
        }
    }

    fn admission_msg() -> QueueMsg {
        crate::dispatch::build_upload_dispatch("user_01", crate::fixtures::SMALL_NZB)
            .expect("fixture dispatch")
    }

    fn drive_once(
        ledger: &mut impl AdmissionLedger,
        msg: &QueueMsg,
        stage: &str,
        queue_ok: bool,
        meter_fail: bool,
        queue_calls: &mut usize,
        meter_calls: &mut usize,
    ) -> AdmissionDecision {
        use futures_util::future::FutureExt as _;
        drive_metered_admission(
            ledger,
            msg,
            stage,
            || {
                *queue_calls += 1;
                async move { queue_ok }
            },
            |outcome| {
                assert_eq!(outcome, MeterOutcome::Ok);
                *meter_calls += 1;
                async move {
                    if meter_fail {
                        Err(MeterWriteError::Rejected { status: 500 })
                    } else {
                        Ok(())
                    }
                }
            },
        )
        .now_or_never()
        .expect("scripted admission resolves without yielding")
    }

    #[test]
    fn meter_failures_project_fixed_codes_without_upstream_details() {
        const CANARY: &str = "§~opaque-meter-canary~!";

        struct Sink(Option<Result<u16, MeterTransportReason>>);
        impl MeterSink for Sink {
            fn send(
                &mut self,
                _: &str,
                body: serde_json::Value,
            ) -> Result<u16, MeterTransportReason> {
                assert!(!body.to_string().contains(CANARY));
                self.0.take().expect("meter must call the sink only once")
            }
        }

        let mut msg = admission_msg();
        msg.query = Some(CANARY.to_owned());
        let run = |status, stage| {
            let mut sink = Sink(Some(status));
            let err = emit_meter(&mut sink, &msg, stage, MeterOutcome::Retry).unwrap_err();
            assert_eq!(sink.0.is_some(), stage == CANARY);
            err
        };
        let binding = MeterTransportReason::BindingMissing.redact(Err(CANARY));
        let write = MeterTransportReason::WriteFailed.redact(Err(CANARY));
        for (err, reason, status) in [
            (run(binding, "probe"), "meter_binding_missing", 503),
            (run(write, "probe"), "meter_write_failed", 503),
            (run(Ok(502), "probe"), "meter_write_rejected", 503),
            (run(binding, CANARY), "meter_unknown_stage", 400),
            (
                MeterWriteError::AdmissionLedgerUnavailable,
                "admission_ledger_unavailable",
                503,
            ),
        ] {
            assert_eq!(err.to_string(), reason);
            assert!(!format!("{err:?}").contains(CANARY));
            if err != MeterWriteError::AdmissionLedgerUnavailable {
                let event = if reason == "meter_binding_missing" {
                    "ingest.meter.binding_missing"
                } else {
                    "ingest.meter.write_failed"
                };
                let fields = meter_failure_fields(&err, "unknown".to_string());
                let trace = "0123456789abcdef0123456789abcdef";
                let line = log_record(Level::Error, trace, event, fields, 0)
                    .expect("meter diagnostic must survive log field validation")
                    .to_json_line();
                assert!(!line.contains(CANARY));
                let log: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!(log["event"], event);
                assert_eq!(
                    log["fields"],
                    serde_json::json!({"reason": reason, "build_sha": "unknown"})
                );
            }
            let response = meter_failure_http(&err);
            assert_eq!(response.status(), status);
            assert_eq!(
                response.headers().get(http::header::RETRY_AFTER),
                (status == 503).then_some(&http::HeaderValue::from_static("5"))
            );
            let body = std::str::from_utf8(response.body()).unwrap();
            assert!(!body.contains(CANARY));
            let expected = if status == 503 {
                r#"{"code":"service_unavailable","message":"service unavailable","retryable":true}"#
            } else {
                r#"{"code":"invalid_request","message":"unknown meter stage","retryable":false}"#
            };
            assert_eq!(body, expected);
        }
    }

    #[test]
    fn admission_sql_owns_concurrency_clauses() {
        for sql in [
            admission_ensure_sql(),
            admission_claim_sql(),
            admission_read_mark_sql(),
            admission_mark_queued_sql(),
            admission_release_sql(),
        ] {
            assert!(
                sql.contains("job_id") && sql.contains("stage"),
                "ledger statements are keyed by (job_id, stage): {sql}"
            );
        }
        for sql in [
            admission_ensure_sql(),
            admission_claim_sql(),
            admission_read_mark_sql(),
            admission_mark_queued_sql(),
            admission_release_sql(),
        ] {
            let lower = sql.to_lowercase();
            assert!(
                !lower.contains("pg_try_advisory")
                    && !lower.contains("pg_advisory")
                    && !lower.contains("begin")
                    && !lower.contains("savepoint"),
                "ledger statements must be single-statement autocommit: {sql}"
            );
        }
        assert!(
            admission_ensure_sql().contains("ON CONFLICT (job_id, stage) DO NOTHING"),
            "retries must converge on one durable row"
        );
        assert!(admission_ensure_sql().contains("pending"));
        let claim = admission_claim_sql();
        assert!(claim.contains("UPDATE metered_admission"));
        assert!(claim.contains("SET state = 'claimed'"));
        assert!(claim.contains("state = 'pending'"));
        assert!(claim.contains("state = 'queued' AND queued_at"));
        assert!(claim.contains("15 days"));
        assert!(claim.contains("claimed_at"));
        assert!(claim.contains("claim_epoch = claim_epoch + 1"));
        assert!(claim.contains("RETURNING claim_epoch"));
        assert_eq!(admission_claim_lease_secs(), 30);
        assert!(claim.contains("30 seconds"));
        let read_mark = admission_read_mark_sql().to_lowercase();
        assert!(read_mark.starts_with("update metered_admission"));
        assert!(read_mark.contains("returning state"));
        assert!(admission_mark_queued_sql().contains("queued_at = now()"));
        assert!(admission_mark_queued_sql().contains("state = 'claimed'"));
        assert!(admission_mark_queued_sql().contains("claim_epoch = $3"));
        assert!(admission_mark_queued_sql().contains("'queued'"));
        assert!(admission_release_sql().contains("state = 'claimed'"));
        assert!(admission_release_sql().contains("claim_epoch = $3"));
        assert!(admission_release_sql().contains("'pending'"));
    }

    #[test]
    fn admission_queue_failure_leaves_pending_without_meter() {
        let msg = admission_msg();
        let mut ledger = MemLedger::new();
        let (mut queue_calls, mut meter_calls) = (0usize, 0usize);
        let decision = drive_once(
            &mut ledger,
            &msg,
            "parse",
            false,
            false,
            &mut queue_calls,
            &mut meter_calls,
        );
        assert_eq!(decision, AdmissionDecision::QueueUnavailable);
        assert_eq!((queue_calls, meter_calls), (1, 0));
        assert_eq!(
            ledger.mark_of(&msg.job_id, "parse"),
            Some(AdmissionMark::Pending)
        );
        let decision = drive_once(
            &mut ledger,
            &msg,
            "parse",
            true,
            false,
            &mut queue_calls,
            &mut meter_calls,
        );
        assert_eq!(decision, AdmissionDecision::Admitted);
        assert_eq!((queue_calls, meter_calls), (2, 1));
        assert_eq!(
            ledger.mark_of(&msg.job_id, "parse"),
            Some(AdmissionMark::Queued)
        );
    }

    #[test]
    fn admission_commit_failure_is_fail_closed_without_side_effects() {
        let msg = admission_msg();
        let mut ledger = MemLedger::new();
        ledger.fail_record = true;
        let (mut queue_calls, mut meter_calls) = (0usize, 0usize);
        let decision = drive_once(
            &mut ledger,
            &msg,
            "parse",
            true,
            false,
            &mut queue_calls,
            &mut meter_calls,
        );
        match &decision {
            AdmissionDecision::MeterUnavailable(e) => {
                assert!(e.is_retryable());
                assert_eq!(e.http_status(), 503);
            }
            other => panic!("ledger outage must be fail-closed, got {other:?}"),
        }
        assert_eq!((queue_calls, meter_calls), (0, 0));
    }

    #[test]
    fn admission_mark_commit_failure_stays_retryable() {
        let msg = admission_msg();
        let mut ledger = MemLedger::new();
        ledger.fail_commit = true;
        let (mut queue_calls, mut meter_calls) = (0usize, 0usize);
        let decision = drive_once(
            &mut ledger,
            &msg,
            "parse",
            true,
            false,
            &mut queue_calls,
            &mut meter_calls,
        );
        match &decision {
            AdmissionDecision::MeterUnavailable(e) => assert_eq!(e.http_status(), 503),
            other => panic!("commit failure must stay retryable, got {other:?}"),
        }
        assert_eq!((queue_calls, meter_calls), (1, 1));
        assert_eq!(
            ledger.mark_of(&msg.job_id, "parse"),
            Some(AdmissionMark::Pending)
        );
    }

    #[test]
    fn admission_meters_pending_retry_but_not_queued_replay() {
        let search = crate::dispatch::build_search_dispatch(
            "user_01",
            "synthetic query",
            "vault_idx_01-ab",
            &[],
            10,
            0,
        )
        .unwrap();
        for (msg, expected_stage) in [(admission_msg(), "parse"), (search, "search")] {
            let stage = meter_entry_stage(msg.source);
            assert_eq!(stage, expected_stage);
            let mut ledger = MemLedger::new();
            let (mut queue_calls, mut meter_calls) = (0usize, 0usize);

            let failure = drive_once(
                &mut ledger,
                &msg,
                stage,
                true,
                true,
                &mut queue_calls,
                &mut meter_calls,
            );
            let AdmissionDecision::MeterUnavailable(err) = failure else {
                panic!("{stage} meter failure must stay retryable, got {failure:?}");
            };
            assert_eq!(err, MeterWriteError::Rejected { status: 500 });
            assert_eq!(meter_failure_http(&err).status(), 503);
            assert_eq!((queue_calls, meter_calls), (1, 1));
            assert_eq!(
                ledger.mark_of(&msg.job_id, stage),
                Some(AdmissionMark::Pending)
            );

            for expected in [
                AdmissionDecision::Admitted,
                AdmissionDecision::AlreadyQueued,
            ] {
                assert_eq!(
                    drive_once(
                        &mut ledger,
                        &msg,
                        stage,
                        true,
                        false,
                        &mut queue_calls,
                        &mut meter_calls,
                    ),
                    expected,
                    "{stage} admission must converge after the meter recovers",
                );
                assert_eq!((queue_calls, meter_calls), (2, 2));
                assert_eq!(
                    ledger.mark_of(&msg.job_id, stage),
                    Some(AdmissionMark::Queued)
                );
            }
        }
    }

    #[test]
    fn admission_unknown_stage_never_touches_ledger_or_queue() {
        let msg = admission_msg();
        let mut ledger = MemLedger::new();
        let (mut queue_calls, mut meter_calls) = (0usize, 0usize);
        let decision = drive_once(
            &mut ledger,
            &msg,
            "teleport",
            true,
            false,
            &mut queue_calls,
            &mut meter_calls,
        );
        match &decision {
            AdmissionDecision::MeterUnavailable(MeterWriteError::UnknownStage) => {}
            other => panic!("unknown stage is a caller bug, got {other:?}"),
        }
        assert_eq!(ledger.record_calls, 0);
        assert_eq!((queue_calls, meter_calls), (0, 0));
    }

    struct ClaimLedger {
        mark: std::sync::Arc<std::sync::atomic::AtomicU8>,
        claimed: std::sync::Arc<std::sync::atomic::AtomicBool>,
        claim_epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
        own_epoch: Option<u64>,
    }

    impl ClaimLedger {
        fn new_shared(
            mark: std::sync::Arc<std::sync::atomic::AtomicU8>,
            claimed: std::sync::Arc<std::sync::atomic::AtomicBool>,
            claim_epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
        ) -> Self {
            Self {
                mark,
                claimed,
                claim_epoch,
                own_epoch: None,
            }
        }
    }

    impl AdmissionLedger for ClaimLedger {
        async fn record_stage_once(
            &mut self,
            _job_id: &str,
            _stage: &str,
        ) -> Result<AdmissionMark, MeterWriteError> {
            use std::sync::atomic::Ordering;
            if self.mark.load(Ordering::SeqCst) == 1 {
                return Ok(AdmissionMark::Queued);
            }
            match self
                .claimed
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => {
                    self.own_epoch = Some(self.claim_epoch.fetch_add(1, Ordering::SeqCst) + 1);
                    Ok(AdmissionMark::Pending)
                }
                Err(_) => {
                    if self.mark.load(Ordering::SeqCst) == 1 {
                        Ok(AdmissionMark::Queued)
                    } else {
                        Ok(AdmissionMark::Busy)
                    }
                }
            }
        }

        async fn mark_queued(
            &mut self,
            _job_id: &str,
            _stage: &str,
        ) -> Result<(), MeterWriteError> {
            use std::sync::atomic::Ordering;
            if self.own_epoch != Some(self.claim_epoch.load(Ordering::SeqCst))
                || !self.claimed.swap(false, Ordering::SeqCst)
            {
                return Err(MeterWriteError::AdmissionLedgerUnavailable);
            }
            self.mark.store(1, Ordering::SeqCst);
            Ok(())
        }

        async fn release_claim(&mut self, _job_id: &str, _stage: &str) {
            use std::sync::atomic::Ordering;
            if self.own_epoch == Some(self.claim_epoch.load(Ordering::SeqCst)) {
                self.claimed.store(false, Ordering::SeqCst);
            }
        }
    }

    #[test]
    fn admission_competing_requests_claim_before_queue_or_meter() {
        use std::sync::{
            atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering},
            Arc, Barrier,
        };
        let mark = Arc::new(AtomicU8::new(0));
        let claimed = Arc::new(AtomicBool::new(false));
        let claim_epoch = Arc::new(AtomicU64::new(0));
        let start = Arc::new(Barrier::new(8));
        let meter_calls = Arc::new(AtomicUsize::new(0));
        let queued_calls = Arc::new(AtomicUsize::new(0));
        let msg = admission_msg();
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let mark = Arc::clone(&mark);
                let claimed = Arc::clone(&claimed);
                let claim_epoch = Arc::clone(&claim_epoch);
                let start = Arc::clone(&start);
                let meter_calls = Arc::clone(&meter_calls);
                let queued_calls = Arc::clone(&queued_calls);
                let msg = msg.clone();
                std::thread::spawn(move || {
                    use futures_util::future::FutureExt as _;
                    let mut ledger = ClaimLedger::new_shared(mark, claimed, claim_epoch);
                    start.wait();
                    drive_metered_admission(
                        &mut ledger,
                        &msg,
                        "parse",
                        || {
                            queued_calls.fetch_add(1, Ordering::SeqCst);
                            async {
                                std::thread::sleep(std::time::Duration::from_millis(20));
                                true
                            }
                        },
                        |outcome| {
                            assert_eq!(outcome, MeterOutcome::Ok);
                            meter_calls.fetch_add(1, Ordering::SeqCst);
                            async move { Ok(()) }
                        },
                    )
                    .now_or_never()
                    .expect("scripted admission resolves without yielding")
                })
            })
            .collect();
        let decisions: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().expect("admission thread"))
            .collect();
        assert_eq!(
            decisions
                .iter()
                .filter(|d| **d == AdmissionDecision::Admitted)
                .count(),
            1
        );
        assert_eq!(
            decisions
                .iter()
                .filter(|d| matches!(
                    d,
                    AdmissionDecision::Busy | AdmissionDecision::AlreadyQueued
                ))
                .count(),
            7
        );
        assert_eq!(queued_calls.load(Ordering::SeqCst), 1);
        assert_eq!(meter_calls.load(Ordering::SeqCst), 1);
        assert_eq!(mark.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn stale_admission_claim_cannot_commit_or_release_newer_claim() {
        use futures_util::future::FutureExt as _;
        use std::sync::{
            atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
            Arc,
        };

        let mark = Arc::new(AtomicU8::new(0));
        let claimed = Arc::new(AtomicBool::new(false));
        let claim_epoch = Arc::new(AtomicU64::new(0));
        let mut stale = ClaimLedger::new_shared(
            Arc::clone(&mark),
            Arc::clone(&claimed),
            Arc::clone(&claim_epoch),
        );
        assert_eq!(
            stale
                .record_stage_once("job", "parse")
                .now_or_never()
                .unwrap()
                .unwrap(),
            AdmissionMark::Pending
        );

        claimed.store(false, Ordering::SeqCst);
        let mut current = ClaimLedger::new_shared(
            Arc::clone(&mark),
            Arc::clone(&claimed),
            Arc::clone(&claim_epoch),
        );
        assert_eq!(
            current
                .record_stage_once("job", "parse")
                .now_or_never()
                .unwrap()
                .unwrap(),
            AdmissionMark::Pending
        );

        assert!(stale
            .mark_queued("job", "parse")
            .now_or_never()
            .unwrap()
            .is_err());
        stale.release_claim("job", "parse").now_or_never().unwrap();

        let mut competitor = ClaimLedger::new_shared(
            Arc::clone(&mark),
            Arc::clone(&claimed),
            Arc::clone(&claim_epoch),
        );
        assert_eq!(
            competitor
                .record_stage_once("job", "parse")
                .now_or_never()
                .unwrap()
                .unwrap(),
            AdmissionMark::Busy
        );
        assert!(current
            .mark_queued("job", "parse")
            .now_or_never()
            .unwrap()
            .is_ok());
        assert_eq!(mark.load(Ordering::SeqCst), 1);
    }
}

fn route_label(path: &str) -> &str {
    match path {
        "/healthz" | "/v1/ingest/search" | "/v1/ingest/nzb" => path,
        path if path.starts_with("/v1/ingest/jobs/") => "/v1/ingest/jobs/{id}",
        _ => "unknown",
    }
}

#[cfg_attr(feature = "worker-entry", worker::event(fetch))]
pub async fn main(req: Request, env: Env, _ctx: worker::Context) -> Result<Response> {
    let start_ms = worker::Date::now().as_millis();
    let trace_id = inbound_trace_id(&req);
    let build_sha = build_sha_from_env(&env);
    let path = req.path();
    let response = Router::with_data(trace_id.clone())
        .get_async("/healthz", |_, _| async { healthz() })
        .post_async("/v1/ingest/search", |mut req, ctx| async move {
            let trace_id = ctx.data.clone();
            search(&mut req, &ctx, &trace_id)
                .await
                .map(|r| with_trace(r, &trace_id))
        })
        .post_async("/v1/ingest/nzb", |mut req, ctx| async move {
            let trace_id = ctx.data.clone();
            upload_nzb(&mut req, &ctx, &trace_id)
                .await
                .map(|r| with_trace(r, &trace_id))
        })
        .get_async("/v1/ingest/jobs/:id", |req, ctx| async move {
            let trace_id = ctx.data.clone();
            job_status(&req, &ctx, &trace_id)
                .await
                .map(|r| with_trace(r, &trace_id))
        })
        .or_else_any_method_async("/*catchall", |_, ctx| async move {
            let trace_id = ctx.data;
            json_error(ApiError::not_found("not found")).map(|r| with_trace(r, &trace_id))
        })
        .run(req, env)
        .await
        .or_else(|_| json_error(ApiError::internal_error("internal error")))?;
    let route = route_label(&path);
    finish_worker_request!(response, Ingest, &trace_id, route, &build_sha, start_ms)
}

#[cfg(test)]
mod logging_trace_tests {
    use super::*;

    const TRACE: &str = "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c";

    #[test]
    fn structured_received_lines_conform_to_the_standard() {
        for (event, value) in [
            (
                "ingest.search.received",
                serde_json::json!({"job_id": "job_01", "q_len": 9}),
            ),
            (
                "ingest.upload.received",
                serde_json::json!({"job_id": "job_01", "file_count": 1, "segment_count": 2}),
            ),
            (
                "ingest.job.status_checked",
                serde_json::json!({"job_id": "job_01"}),
            ),
        ] {
            let fields = nntune_logging::fields_from_json(value).unwrap();
            let record = LogRecord::new(
                LogWorker::Ingest,
                Level::Info,
                TRACE,
                event,
                fields,
                1_792_094_400_123,
            )
            .unwrap();
            let parsed: serde_json::Value = serde_json::from_str(&record.to_json_line()).unwrap();
            let object = parsed.as_object().unwrap();
            assert_eq!(object.len(), 6);
            assert_eq!(object["worker"], "ingest");
            assert_eq!(object["trace_id"], TRACE);
            assert_eq!(object["event"], event);
            assert_eq!(object["ts"], "2026-10-15T20:00:00.123Z");
            assert_eq!(record.trace_id(), TRACE);
        }
    }

    #[test]
    fn invalid_inbound_trace_is_replaced_never_trusted() {
        assert_eq!(
            nntune_logging::resolve_trace_id(Some(TRACE)),
            TRACE,
            "a valid inbound ID must survive unchanged"
        );
        for bad in [
            "",
            "short",
            "9F3A4C2E1B5D4F6A8C7E9D0B1A2F4E6C",
            "Bearer abc",
        ] {
            let resolved = nntune_logging::resolve_trace_id(Some(bad));
            assert!(nntune_logging::is_valid_trace_id(&resolved));
            assert_ne!(resolved, bad);
        }
    }
}

#[cfg(test)]
mod build_sha_tests {
    use super::*;

    const TRACE: &str = "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c";
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn emitted_lines_carry_build_sha_known_or_unknown() {
        for sha in [SHA, nntune_logging::BUILD_SHA_UNKNOWN] {
            let normalized = nntune_logging::parse_build_sha(Some(sha));
            let record = LogRecord::new(
                LogWorker::Ingest,
                Level::Info,
                TRACE,
                "ingest.search.received",
                nntune_logging::fields_from_json(serde_json::json!({
                    "job_id": "job_01",
                    "q_len": 9,
                    "build_sha": normalized,
                }))
                .unwrap(),
                1_792_094_400_123,
            )
            .expect("ingest line with build_sha must render");
            let parsed: serde_json::Value = serde_json::from_str(&record.to_json_line())
                .expect("record must be one JSON object");
            let object = parsed.as_object().expect("record must be an object");
            assert_eq!(object.len(), 6, "exactly the six envelope keys");
            assert_eq!(object["fields"]["build_sha"], sha);
        }
    }

    #[test]
    fn every_emit_site_wires_build_sha() {
        // `build_sha_from_env` needs a wasm Env.
        let source = include_str!("lib.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        assert!(
            production.contains("fn build_sha_from_env("),
            "the BUILD_SHA reader must exist"
        );
        assert!(
            production.contains("nntune_logging::parse_build_sha"),
            "the reader must normalize through the shared validator"
        );
        for event in [
            "ingest.search.received",
            "ingest.payload.store_failed",
            "ingest.upload.received",
            "ingest.job.status_checked",
            "ingest.auth.not_configured",
        ] {
            assert!(production.contains(event), "fetch entry must emit {event}");
        }
        assert_eq!(
            production.matches("\"build_sha\": build_sha").count(),
            17,
            "all seventeen field constructors must carry the build_sha key"
        );
        assert_eq!(
            production
                .matches("\"build_sha\": connection_build_sha")
                .count(),
            1,
            "the detached connection-failure line must carry the build_sha key"
        );
        let consumer = include_str!("queue_consumer.rs");
        let consumer_production = consumer
            .split_once("#[cfg(test)]")
            .expect("consumer test module must exist")
            .0;
        assert!(
            consumer_production.contains("ingest.job.consumed"),
            "consumer must emit ingest.job.consumed"
        );
        assert_eq!(
            consumer_production
                .matches("\"build_sha\": build_sha")
                .count(),
            1,
            "the consumed line must carry the build_sha key"
        );
    }
}
