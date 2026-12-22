use std::collections::BTreeMap;
use std::future::Future;
use std::time::Duration;

use worker::{wasm_bindgen::JsValue, Delay, Env, Headers, Method, Request, RequestInit};

use futures_util::StreamExt;

use nntune_core::par2::scratch::sha256_hex;
use nntune_core::transcode::{canonical_sha256_hex, validate_transcode_input_key};

use crate::dispatch::validate_user_id;
use crate::jobs::validate_job_id;
use crate::parse::ParsedFile;
use crate::verify::{StagedFile, VerifyProgress};

pub const TRANSCODE_SERVICE_BINDING: &str = "TRANSCODE_CONTAINER";
pub const TRANSCODE_ENDPOINT: &str = "/transcode";
/// Internal URL for the service-binding fetch (host is a placeholder;
/// the binding routes it).
pub const TRANSCODE_URL: &str = "https://transcode-worker/transcode";
pub const TRANSCODE_CALL_DEADLINE_MS: u64 = 660_000;
pub const AUDIO_PUBLISH_BINDING: &str = "AUDIO_PUBLISH";
pub const AUDIO_BUCKET_NAME_VAR: &str = "AUDIO_BUCKET_NAME";
pub const MAX_TRANSCODE_REPLY_BYTES: usize = 64 << 10;
pub const MAX_ARTIFACT_BYTES: u64 = 32 << 20;
pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 768;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TranscodeRequest {
    pub job_id: String,
    pub user_id: String,
    pub idempotency_key: String,
    pub input_key: String,
    pub source_sha256: String,
    pub scratch_prefix: String,
    pub staging_id: String,
}

pub fn validate_transcode_prefix(prefix: &str, job_id: &str) -> bool {
    validate_job_id(job_id)
        && prefix
            .rsplit('/')
            .nth(1)
            .and_then(|dir| dir.strip_prefix('r'))
            .and_then(|round| round.parse::<u32>().ok())
            .is_some_and(|round| {
                round > 0 && prefix == VerifyProgress::scratch_prefix(job_id, round)
            })
}

pub fn decide_transcode(
    job_id: &str,
    user_id: &str,
    idempotency_key: &str,
    input_key: &str,
    source_sha256_hex: &str,
    scratch_prefix: &str,
    staging_id: &str,
) -> Result<TranscodeRequest, &'static str> {
    if !validate_job_id(job_id) {
        return Err("job id outside the pipeline alphabet");
    }
    if !validate_user_id(user_id) {
        return Err("user id outside the pipeline alphabet");
    }
    if idempotency_key.is_empty()
        || idempotency_key.len() > MAX_IDEMPOTENCY_KEY_BYTES
        || !idempotency_key.starts_with("ingest:")
        || idempotency_key.contains('\0')
    {
        return Err("idempotency key outside the ingest key shape");
    }
    if !validate_transcode_input_key(input_key) {
        return Err("input key is not a staged object key");
    }
    let Ok(source_sha256) = canonical_sha256_hex(source_sha256_hex) else {
        return Err("source sha256 must be 64 hex chars");
    };
    if !validate_transcode_prefix(scratch_prefix, job_id) {
        return Err("scratch prefix outside the job round dir");
    }
    if staging_id != transcode_staging_id(&source_sha256, input_key, job_id, scratch_prefix) {
        return Err("staging id does not match the encode input");
    }
    Ok(TranscodeRequest {
        job_id: job_id.to_string(),
        user_id: user_id.to_string(),
        idempotency_key: idempotency_key.to_string(),
        input_key: input_key.to_string(),
        source_sha256,
        scratch_prefix: scratch_prefix.to_string(),
        staging_id: staging_id.to_string(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscodeCall {
    Completed {
        artifact_sha256: String,
        byte_size: u64,
    },
    Untranscodable,
    Retry,
}

pub fn classify_transcode_reply(status: u16, body: &[u8]) -> TranscodeCall {
    if body.len() > MAX_TRANSCODE_REPLY_BYTES {
        return TranscodeCall::Retry;
    }
    match status {
        200 if body.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{') => {
            match serde_json::from_slice::<TranscodeReply>(body) {
                Ok(TranscodeReply::Transcoded {
                    artifact_sha256,
                    byte_size,
                }) if (1..=MAX_ARTIFACT_BYTES).contains(&byte_size) => {
                    match canonical_sha256_hex(&artifact_sha256) {
                        Ok(artifact_sha256) => TranscodeCall::Completed {
                            artifact_sha256,
                            byte_size,
                        },
                        Err(_) => TranscodeCall::Retry,
                    }
                }
                Ok(TranscodeReply::Untranscodable) => TranscodeCall::Untranscodable,
                _ => TranscodeCall::Retry,
            }
        }
        400 | 401 | 403 | 404 | 409 | 413 => TranscodeCall::Untranscodable,
        _ => TranscodeCall::Retry,
    }
}

fn push_transcode_chunk(buf: &mut Vec<u8>, chunk: &[u8], cap: usize) -> bool {
    if buf.len().saturating_add(chunk.len()) > cap {
        return false;
    }
    buf.extend_from_slice(chunk);
    true
}

async fn drain_transcode_stream<S, C, E>(
    mut stream: S,
    cap: usize,
) -> Result<Vec<u8>, TranscodeCall>
where
    S: futures_util::Stream<Item = Result<C, E>> + Unpin,
    C: AsRef<[u8]>,
{
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(_) => return Err(TranscodeCall::Retry),
        };
        if !push_transcode_chunk(&mut buf, chunk.as_ref(), cap) {
            return Err(TranscodeCall::Retry);
        }
    }
    Ok(buf)
}

pub async fn call_transcode(env: &Env, req: &TranscodeRequest) -> TranscodeCall {
    call_transcode_with_deadline(env, req, TRANSCODE_CALL_DEADLINE_MS).await
}

pub async fn settle_transcode_call<F, S, D, C, E>(fetch: F, mut deadline: D) -> TranscodeCall
where
    F: Future<Output = Result<(u16, S), ()>> + Unpin,
    S: futures_util::Stream<Item = Result<C, E>> + Unpin,
    C: AsRef<[u8]>,
    D: Future<Output = ()> + Unpin,
{
    use crate::pool_deadline::race_against_deadline;

    let (status, stream) = match race_against_deadline(fetch, &mut deadline).await {
        Some(Ok(reply)) => reply,
        Some(Err(())) | None => return TranscodeCall::Retry,
    };
    let drain = Box::pin(drain_transcode_stream(stream, MAX_TRANSCODE_REPLY_BYTES));
    let body = match race_against_deadline(drain, &mut deadline).await {
        Some(Ok(body)) => body,
        Some(Err(_)) | None => return TranscodeCall::Retry,
    };
    classify_transcode_reply(status, &body)
}

pub async fn call_transcode_with_deadline(
    env: &Env,
    req: &TranscodeRequest,
    deadline_ms: u64,
) -> TranscodeCall {
    let Ok(body) = serde_json::to_string(req) else {
        return TranscodeCall::Retry;
    };
    let fetcher = match env.service(TRANSCODE_SERVICE_BINDING) {
        Ok(fetcher) => fetcher,
        Err(_) => {
            crate::emit(
                nntune_logging::Level::Error,
                &nntune_logging::resolve_trace_id(None),
                "ingest.transcode.binding_missing",
                serde_json::json!({
                    "job_id": req.job_id,
                    "build_sha": crate::build_sha_from_env(env),
                }),
            );
            return TranscodeCall::Retry;
        }
    };
    let headers = Headers::new();
    if headers.set("content-type", "application/json").is_err() {
        return TranscodeCall::Retry;
    }
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(JsValue::from_str(&body)));
    let request = match Request::new_with_init(TRANSCODE_URL, &init) {
        Ok(request) => request,
        Err(_) => return TranscodeCall::Retry,
    };
    // Delay registers on first poll: the settlement polls it before the
    // lazy fetch, then reuses it through the capped HTTP body drain. Dropping
    // the owned Delay cancels its local timer, not necessarily remote work.
    let deadline = Box::pin(Delay::from(Duration::from_millis(deadline_ms)));
    let fetch = Box::pin(async {
        let response = fetcher.fetch_request(request).await.map_err(|_| {
            crate::emit(
                nntune_logging::Level::Error,
                &nntune_logging::resolve_trace_id(None),
                "ingest.transcode.call_failed",
                serde_json::json!({
                    "job_id": req.job_id,
                    "build_sha": crate::build_sha_from_env(env),
                }),
            );
        })?;
        Ok((response.status().as_u16(), response.into_body()))
    });
    settle_transcode_call(fetch, deadline).await
}

pub const CACHE_OBJECT_PARAM_ORDER: [&str; 5] = [
    "content_hash",
    "byte_size",
    "r2_bucket",
    "r2_key",
    "last_verified_at",
];

pub fn upsert_cache_object_sql() -> &'static str {
    "INSERT INTO cache_objects (content_hash, byte_size, r2_bucket, r2_key, last_verified_at) VALUES ($1, $2, $3, $4, $5) ON CONFLICT (content_hash) DO NOTHING"
}

pub const TRACK_MEDIA_PARAM_ORDER: [&str; 5] = [
    "user_id",
    "track_id",
    "source_job_id",
    "content_hash",
    "verified_at",
];

pub fn upsert_track_media_sql() -> &'static str {
    "INSERT INTO track_media (user_id, track_id, source_job_id, content_hash, format, bitrate, verified_at) SELECT $1, $2, $3, $4, 'opus', 64, $5 FROM (SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE) AS writer_fence ON CONFLICT (user_id, track_id, source_job_id, content_hash) DO NOTHING"
}

pub fn select_track_media_by_pk_sql() -> &'static str {
    "SELECT user_id, track_id, source_job_id, content_hash, format, bitrate FROM track_media WHERE user_id = $1 AND track_id = $2 AND source_job_id = $3 AND content_hash = $4"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishOutcome {
    Published,
    Duplicate,
    AccountDeleting,
}

pub const fn classify_publish_zero_rows(row_exists: bool) -> PublishOutcome {
    if row_exists {
        PublishOutcome::Duplicate
    } else {
        PublishOutcome::AccountDeleting
    }
}

pub const fn classify_cache_object_rows(affected: u64) -> PublishOutcome {
    if affected == 1 {
        PublishOutcome::Published
    } else {
        PublishOutcome::Duplicate
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum TranscodeReply {
    Transcoded {
        artifact_sha256: String,
        byte_size: u64,
    },
    Untranscodable,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TranscodeInput {
    pub file_index: usize,
    pub key: String,
    pub sha256: String,
    pub size: u64,
    pub scratch_prefix: String,
}

pub const AUDIO_EXTENSIONS: [&str; 16] = [
    "flac", "mp3", "m4a", "mp4", "aac", "ogg", "oga", "opus", "wav", "wave", "aiff", "aif", "wma",
    "ape", "mpc", "wv",
];

pub fn is_audio_name(name: &str) -> bool {
    if !name.contains('.') {
        return false;
    }
    let ext = name.rsplit('.').next().unwrap_or("");
    if ext.is_empty() {
        return false;
    }
    AUDIO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
}

pub fn select_transcode_inputs(
    files: &[ParsedFile],
    staged: &BTreeMap<usize, StagedFile>,
    job_id: &str,
    round: u32,
) -> Result<Vec<TranscodeInput>, &'static str> {
    if staged.keys().any(|&index| index >= files.len()) {
        return Err("staged index outside parsed files");
    }
    let mut inputs = Vec::new();
    for (index, file) in files.iter().enumerate() {
        if file.is_par2 || !is_audio_name(&file.name) {
            continue;
        }
        let rec = staged
            .get(&index)
            .ok_or("audio file missing from staged inputs")?;
        if rec.key != VerifyProgress::file_key(job_id, round, index, &file.name) {
            return Err("staged key outside derived layout");
        }
        if rec.missing || rec.missing_blocks != 0 || rec.size_refused_blocks != 0 {
            return Err("damaged file reached transcode selection");
        }
        if !rec.spool.is_empty() {
            return Err("spooled audio has no single-object encode input");
        }
        let sha256 = canonical_sha256_hex(&rec.sha256)
            .map_err(|_| "staged hash outside content identity")?;
        if rec.size == 0 {
            return Err("empty staged audio file");
        }
        inputs.push(TranscodeInput {
            file_index: index,
            key: rec.key.clone(),
            sha256,
            size: rec.size,
            scratch_prefix: VerifyProgress::scratch_prefix(job_id, round),
        });
    }
    Ok(inputs)
}

pub fn record_transcode_inputs(
    cp: &mut crate::jobs::JobCheckpoint,
    files: &[ParsedFile],
    staged: &BTreeMap<usize, StagedFile>,
    job_id: &str,
    round: u32,
) -> Result<(), &'static str> {
    cp.transcode_inputs = select_transcode_inputs(files, staged, job_id, round)?;
    cp.transcode_next = 0;
    Ok(())
}

pub fn derive_transcode_staging(
    source_sha256_hex: &str,
    input_key: &str,
    job_id: &str,
    scratch_prefix: &str,
) -> Result<String, &'static str> {
    if !validate_job_id(job_id) {
        return Err("job id outside the pipeline alphabet");
    }
    if !validate_transcode_prefix(scratch_prefix, job_id) {
        return Err("scratch prefix outside the job round dir");
    }
    if !validate_transcode_input_key(input_key) {
        return Err("input key is not a staged object key");
    }
    let sha = canonical_sha256_hex(source_sha256_hex)
        .map_err(|_| "source sha256 must be 64 hex chars")?;
    Ok(transcode_staging_id(
        &sha,
        input_key,
        job_id,
        scratch_prefix,
    ))
}

fn transcode_staging_id(sha: &str, input_key: &str, job_id: &str, scratch_prefix: &str) -> String {
    sha256_hex(format!("opus-64:v2:{job_id}:{scratch_prefix}:{sha}:{input_key}").as_bytes())
}

pub fn verify_transcode_artifact(
    bytes: &[u8],
    artifact_sha256_hex: &str,
    byte_size: u64,
) -> Result<(), &'static str> {
    if bytes.len() as u64 != byte_size || !(1..=MAX_ARTIFACT_BYTES).contains(&byte_size) {
        return Err("artifact size mismatch");
    }
    let claimed =
        canonical_sha256_hex(artifact_sha256_hex).map_err(|_| "artifact hash mismatch")?;
    if sha256_hex(bytes) != claimed {
        return Err("artifact hash mismatch");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactFetchError {
    Missing,
    Oversize,
    Transport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishError {
    Deterministic,
    Transient,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscodePublication {
    pub content_hash: String,
    pub byte_size: u64,
    pub r2_bucket: String,
    pub r2_key: String,
    pub verified_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    const JOB: &str = "job_01J9ZQ8K2M";
    const USER: &str = "user_01";
    const KEY: &str =
        "ingest:user_01:9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734:upload";
    const INPUT: &str = "0007-9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734";
    const SOURCE_SHA: &str = "1b0b44a2c0f2e9d5b6a7c8d9e0f1a2b31b0b44a2c0f2e9d5b6a7c8d9e0f1a2b3";
    const PREFIX: &str = "ingest-scratch/job_01J9ZQ8K2M/r1/";
    const STAGING: &str = "e5471eb2f5864bfdec0674e9c35f39aeb741e29b3329266c526f54d467715e1a";

    fn decide() -> Result<TranscodeRequest, &'static str> {
        decide_transcode(JOB, USER, KEY, INPUT, SOURCE_SHA, PREFIX, STAGING)
    }

    #[test]
    fn request_json_shape_is_pinned_for_the_front() {
        let req = decide().unwrap();
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(
            json,
            format!(
                "{{\"job_id\":\"{JOB}\",\"user_id\":\"{USER}\",\"idempotency_key\":\"{KEY}\",\
                 \"input_key\":\"{INPUT}\",\"source_sha256\":\"{SOURCE_SHA}\",\
                 \"scratch_prefix\":\"{PREFIX}\",\"staging_id\":\"{STAGING}\"}}"
            )
        );
    }

    #[test]
    fn decide_rejects_each_bad_field() {
        assert!(
            decide_transcode("bad job!", USER, KEY, INPUT, SOURCE_SHA, PREFIX, STAGING).is_err()
        );
        assert!(
            decide_transcode(JOB, "bad:user", KEY, INPUT, SOURCE_SHA, PREFIX, STAGING).is_err()
        );
        assert!(decide_transcode(JOB, USER, "nope", INPUT, SOURCE_SHA, PREFIX, STAGING).is_err());
        assert!(decide_transcode(JOB, USER, KEY, "ZZZ", SOURCE_SHA, PREFIX, STAGING).is_err());
        assert!(decide_transcode(
            JOB,
            USER,
            KEY,
            "9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734",
            SOURCE_SHA,
            PREFIX,
            STAGING
        )
        .is_err());
        assert!(decide_transcode(JOB, USER, KEY, INPUT, "short", PREFIX, STAGING).is_err());
        let upper = decide_transcode(
            JOB,
            USER,
            KEY,
            INPUT,
            &SOURCE_SHA.to_ascii_uppercase(),
            PREFIX,
            STAGING,
        )
        .unwrap();
        assert_eq!(upper.source_sha256, SOURCE_SHA);
        assert!(decide_transcode(
            JOB,
            USER,
            KEY,
            INPUT,
            SOURCE_SHA,
            "ingest-scratch/job_OTHER/r1/",
            STAGING,
        )
        .is_err());
        assert!(decide_transcode(
            JOB,
            USER,
            KEY,
            INPUT,
            SOURCE_SHA,
            "ingest-scratch/",
            STAGING
        )
        .is_err());
        assert!(decide_transcode(
            JOB,
            USER,
            KEY,
            INPUT,
            SOURCE_SHA,
            "ingest-scratch/job_01J9ZQ8K2M/r1",
            STAGING,
        )
        .is_err());
        assert!(decide_transcode(JOB, USER, KEY, INPUT, SOURCE_SHA, PREFIX, "short").is_err());
    }

    #[test]
    fn classify_completes_only_on_well_formed_success() {
        let ok = serde_json::json!({
            "status": "transcoded",
            "artifact_sha256": SOURCE_SHA,
            "byte_size": 2326,
        });
        assert_eq!(
            classify_transcode_reply(200, &serde_json::to_vec(&ok).unwrap()),
            TranscodeCall::Completed {
                artifact_sha256: SOURCE_SHA.to_string(),
                byte_size: 2326,
            }
        );
        let upper = serde_json::json!({
            "status": "transcoded",
            "artifact_sha256": SOURCE_SHA.to_ascii_uppercase(),
            "byte_size": 2326,
        });
        assert_eq!(
            classify_transcode_reply(200, &serde_json::to_vec(&upper).unwrap()),
            TranscodeCall::Completed {
                artifact_sha256: SOURCE_SHA.to_string(),
                byte_size: 2326,
            }
        );
        for body in [
            b"not json".to_vec(),
            b"{}".to_vec(),
            serde_json::to_vec(&serde_json::json!({"status": "transcoded"})).unwrap(),
            serde_json::to_vec(&serde_json::json!({
                "status": "transcoded",
                "artifact_sha256": "zzz",
                "byte_size": 10,
            }))
            .unwrap(),
            serde_json::to_vec(&serde_json::json!({
                "status": "transcoded",
                "artifact_sha256": SOURCE_SHA,
                "byte_size": 0,
            }))
            .unwrap(),
            serde_json::to_vec(&serde_json::json!({
                "status": "transcoded",
                "artifact_sha256": SOURCE_SHA,
                "byte_size": MAX_ARTIFACT_BYTES + 1,
            }))
            .unwrap(),
            serde_json::to_vec(&serde_json::json!({"status": "mystery"})).unwrap(),
            vec![0u8; MAX_TRANSCODE_REPLY_BYTES + 1],
        ] {
            assert_eq!(classify_transcode_reply(200, &body), TranscodeCall::Retry);
        }
    }

    #[test]
    fn classify_maps_front_faults() {
        let err = serde_json::to_vec(&serde_json::json!({"status": "untranscodable"})).unwrap();
        assert_eq!(
            classify_transcode_reply(200, &err),
            TranscodeCall::Untranscodable
        );
        for status in [400, 401, 403, 404, 409, 413] {
            assert_eq!(
                classify_transcode_reply(status, b"{}"),
                TranscodeCall::Untranscodable,
                "status {status}"
            );
        }
        for status in [429, 500, 503] {
            assert_eq!(
                classify_transcode_reply(status, b"{}"),
                TranscodeCall::Retry,
                "status {status}"
            );
        }
    }

    #[test]
    fn publication_statements_are_pinned() {
        assert_eq!(
            upsert_cache_object_sql(),
            "INSERT INTO cache_objects (content_hash, byte_size, r2_bucket, r2_key, last_verified_at) VALUES ($1, $2, $3, $4, $5) ON CONFLICT (content_hash) DO NOTHING"
        );
        assert_eq!(
            upsert_track_media_sql(),
            "INSERT INTO track_media (user_id, track_id, source_job_id, content_hash, format, bitrate, verified_at) SELECT $1, $2, $3, $4, 'opus', 64, $5 FROM (SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE) AS writer_fence ON CONFLICT (user_id, track_id, source_job_id, content_hash) DO NOTHING"
        );
        assert_eq!(
            select_track_media_by_pk_sql(),
            "SELECT user_id, track_id, source_job_id, content_hash, format, bitrate FROM track_media WHERE user_id = $1 AND track_id = $2 AND source_job_id = $3 AND content_hash = $4"
        );
        assert!(upsert_track_media_sql().contains("'opus', 64"));
        assert_eq!(
            TRACK_MEDIA_PARAM_ORDER,
            [
                "user_id",
                "track_id",
                "source_job_id",
                "content_hash",
                "verified_at"
            ]
        );
        assert_eq!(
            CACHE_OBJECT_PARAM_ORDER,
            [
                "content_hash",
                "byte_size",
                "r2_bucket",
                "r2_key",
                "last_verified_at"
            ]
        );
    }

    #[test]
    fn publish_zero_rows_classify_by_row_existence() {
        assert_eq!(classify_publish_zero_rows(true), PublishOutcome::Duplicate);
        assert_eq!(
            classify_publish_zero_rows(false),
            PublishOutcome::AccountDeleting
        );
    }

    fn transcoded_body_of_len(total_len: usize) -> Vec<u8> {
        let prefix = format!(
            "{{\"status\":\"transcoded\",\"artifact_sha256\":\"{SOURCE_SHA}\",\"byte_size\":2326,\"pad\":\""
        );
        const SUFFIX: &[u8] = br#""}"#;
        assert!(
            total_len >= prefix.len() + SUFFIX.len(),
            "body must fit the transcoded envelope"
        );
        let mut body = Vec::with_capacity(total_len);
        body.extend_from_slice(prefix.as_bytes());
        body.extend_from_slice(&vec![b'x'; total_len - prefix.len() - SUFFIX.len()]);
        body.extend_from_slice(SUFFIX);
        body
    }

    #[tokio::test]
    async fn transcode_stream_pins_exact_ceiling_across_chunks() {
        use futures_util::stream::{self};
        let body = transcoded_body_of_len(MAX_TRANSCODE_REPLY_BYTES);
        assert_eq!(body.len(), 65_536);
        let mid = body.len() / 2;
        let chunks = vec![
            Ok::<Vec<u8>, ()>(body[..mid].to_vec()),
            Ok(body[mid..].to_vec()),
        ];
        let drained = drain_transcode_stream(stream::iter(chunks), MAX_TRANSCODE_REPLY_BYTES)
            .await
            .expect("exact ceiling across chunks must drain");
        assert_eq!(drained.len(), MAX_TRANSCODE_REPLY_BYTES);
        assert_eq!(
            classify_transcode_reply(200, &drained),
            TranscodeCall::Completed {
                artifact_sha256: SOURCE_SHA.to_string(),
                byte_size: 2326,
            },
            "a well-formed transcoded reply at exactly 65,536 bytes must stay Completed"
        );
    }

    #[tokio::test]
    async fn transcode_stream_rejects_ceiling_plus_one_from_length() {
        use futures_util::stream::{self};
        let body = transcoded_body_of_len(MAX_TRANSCODE_REPLY_BYTES + 1);
        assert_eq!(body.len(), 65_537);
        let value: serde_json::Value =
            serde_json::from_slice(&body).expect("body must stay well-formed JSON");
        assert_eq!(
            value.get("status").and_then(|s| s.as_str()),
            Some("transcoded"),
            "body must keep status=transcoded so only the byte ceiling flips the verdict"
        );
        let mid = body.len() / 2;
        let chunks = vec![
            Ok::<Vec<u8>, ()>(body[..mid].to_vec()),
            Ok(body[mid..].to_vec()),
        ];
        assert_eq!(
            drain_transcode_stream(stream::iter(chunks), MAX_TRANSCODE_REPLY_BYTES).await,
            Err(TranscodeCall::Retry),
            "the 65,537th byte must fail closed from its length without retaining it"
        );
    }

    #[tokio::test]
    async fn transcode_stream_chunk_error_fails_closed() {
        use futures_util::stream::{self};
        let chunks = vec![
            Ok::<Vec<u8>, ()>(br#"{"status":"transcoded"}"#.to_vec()),
            Err(()),
        ];
        assert_eq!(
            drain_transcode_stream(stream::iter(chunks), MAX_TRANSCODE_REPLY_BYTES).await,
            Err(TranscodeCall::Retry),
            "a chunk error after a complete prefix must fail closed to Retry"
        );
    }

    #[test]
    fn transcode_request_serializes_for_the_front_post() {
        let req = decide().unwrap();
        let body = serde_json::to_value(&req).unwrap();
        assert_eq!(body["input_key"], INPUT);
        assert_eq!(body["staging_id"], STAGING);
        assert_eq!(TRANSCODE_ENDPOINT, "/transcode");
        assert_eq!(TRANSCODE_SERVICE_BINDING, "TRANSCODE_CONTAINER");
    }

    #[test]
    fn audio_names_match_the_pinned_extension_list() {
        for name in [
            "track01.flac",
            "track02.MP3",
            "a.m4a",
            "b.mp4",
            "c.aac",
            "d.ogg",
            "e.oga",
            "f.opus",
            "g.wav",
            "h.WAVE",
            "i.aiff",
            "j.aif",
            "k.wma",
            "l.ape",
            "m.mpc",
            "n.wv",
            "deep.name.with.dots.flac",
        ] {
            assert!(is_audio_name(name), "{name} must be audio");
        }
        for name in [
            "track01.nfo",
            "track01.sfv",
            "cover.jpg",
            "set.par2",
            "noextension",
            "trailing-dot.",
            ".",
            "",
        ] {
            assert!(!is_audio_name(name), "{name} must not be audio");
        }
        assert_eq!(AUDIO_EXTENSIONS.len(), 16);
    }

    fn parsed_file(name: &str, is_par2: bool) -> ParsedFile {
        ParsedFile {
            name: name.to_string(),
            is_par2,
            segment_ids: Vec::new(),
            segment_bytes: Vec::new(),
        }
    }

    fn staged_audio(key: String, sha256: &str, size: u64) -> StagedFile {
        StagedFile {
            key,
            size,
            sha256: sha256.to_string(),
            missing_blocks: 0,
            size_refused_blocks: 0,
            par2_set_id: None,
            spool: Vec::new(),
            crc32: 0,
            missing: false,
        }
    }

    #[test]
    fn selection_picks_intact_audio_in_file_order() {
        const SHA: &str = "9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734";
        let files = vec![
            parsed_file("track02.mp3", false),
            parsed_file("release.nfo", false),
            parsed_file("track01.flac", false),
            parsed_file("set.par2", true),
        ];
        let staged: BTreeMap<usize, StagedFile> = [0, 1, 2, 3]
            .into_iter()
            .map(|index| {
                (
                    index,
                    staged_audio(
                        VerifyProgress::file_key(JOB, 1, index, &files[index].name),
                        SHA,
                        512,
                    ),
                )
            })
            .collect();
        let inputs = select_transcode_inputs(&files, &staged, JOB, 1).unwrap();
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[0].file_index, 0);
        assert_eq!(inputs[1].file_index, 2);
        assert_eq!(inputs[0].sha256, SHA);
        assert_eq!(inputs[0].size, 512);
        assert_eq!(inputs[0].scratch_prefix, PREFIX);
        assert_eq!(
            inputs[0].key,
            VerifyProgress::file_key(JOB, 1, 0, "track02.mp3")
        );
    }

    #[test]
    fn selection_fails_each_corrupt_shape() {
        const SHA: &str = "9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734";
        let files = vec![parsed_file("track01.flac", false)];
        let staged_one = |rec: StagedFile| BTreeMap::from([(0usize, rec)]);
        let key = VerifyProgress::file_key(JOB, 1, 0, "track01.flac");
        let mut staged = staged_one(staged_audio(key.clone(), SHA, 512));
        staged.insert(7, staged_audio(key.clone(), SHA, 512));
        assert!(select_transcode_inputs(&files, &staged, JOB, 1).is_err());
        assert!(select_transcode_inputs(
            &files,
            &staged_one(staged_audio(
                "ingest-scratch/job_01J9ZQ8K2M/r1/in/0000-evil".to_string(),
                SHA,
                512
            )),
            JOB,
            1
        )
        .is_err());
        let mut damaged = staged_audio(key.clone(), SHA, 512);
        damaged.missing_blocks = 2;
        assert!(select_transcode_inputs(&files, &staged_one(damaged), JOB, 1).is_err());
        let mut spooled = staged_audio(key.clone(), SHA, 512);
        spooled.spool = vec![crate::verify::StagedSpoolSegment {
            key: "seg".to_string(),
            size: 1,
            crc32: 0,
            missing: false,
            size_refused: false,
        }];
        assert!(select_transcode_inputs(&files, &staged_one(spooled), JOB, 1).is_err());
        assert!(select_transcode_inputs(
            &files,
            &staged_one(staged_audio(key.clone(), "xyz", 512)),
            JOB,
            1
        )
        .is_err());
        assert!(select_transcode_inputs(
            &files,
            &staged_one(staged_audio(key.clone(), SHA, 0)),
            JOB,
            1
        )
        .is_err());
    }

    #[test]
    fn selection_without_audio_selects_nothing() {
        let files = vec![
            parsed_file("release.nfo", false),
            parsed_file("set.par2", true),
        ];
        let staged: BTreeMap<usize, StagedFile> = [0, 1]
            .into_iter()
            .map(|index| {
                (
                    index,
                    staged_audio(
                        VerifyProgress::file_key(JOB, 1, index, &files[index].name),
                        "9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734",
                        512,
                    ),
                )
            })
            .collect();
        assert!(select_transcode_inputs(&files, &staged, JOB, 1)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn record_stores_inputs_and_resets_the_cursor() {
        use crate::jobs::{JobCheckpoint, JobSource, JobState};

        const SHA: &str = "9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734";
        let files = vec![parsed_file("track01.flac", false)];
        let staged = BTreeMap::from([(
            0usize,
            staged_audio(
                VerifyProgress::file_key(JOB, 2, 0, "track01.flac"),
                SHA,
                512,
            ),
        )]);
        let mut cp = JobCheckpoint {
            job_id: JOB.to_string(),
            user_id: USER.to_string(),
            idempotency_key: KEY.to_string(),
            source: JobSource::NzbUpload,
            state: JobState::Verifying,
            attempt: 1,
            repair_rounds: 1,
            probe_tally: None,
            par2_set_id: None,
            missing_blocks: 0,
            failure_code: None,
            failure_reason: None,
            provider_id: None,
            transcode_inputs: Vec::new(),
            transcode_next: 7,
            accepted_audio_manifest_v1: None,
        };
        record_transcode_inputs(&mut cp, &files, &staged, JOB, 2).unwrap();
        assert_eq!(cp.transcode_inputs.len(), 1);
        assert_eq!(cp.transcode_next, 0);
        assert_eq!(
            cp.transcode_inputs[0].scratch_prefix,
            "ingest-scratch/job_01J9ZQ8K2M/r2/"
        );
    }

    #[test]
    fn staging_id_is_deterministic_and_content_sensitive() {
        const SHA: &str = "9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734";
        let first = derive_transcode_staging(SHA, INPUT, JOB, PREFIX).unwrap();
        assert_eq!(
            first,
            "64e7ca9681a8c87e6d2acc5629774dcdfd27387c9b64b71d81273e075f923a9e"
        );
        assert_eq!(
            derive_transcode_staging(SHA, INPUT, JOB, PREFIX).unwrap(),
            first
        );
        assert_eq!(
            derive_transcode_staging(&SHA.to_ascii_uppercase(), INPUT, JOB, PREFIX).unwrap(),
            first
        );
        assert_ne!(
            derive_transcode_staging(
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                INPUT,
                JOB,
                PREFIX,
            )
            .unwrap(),
            first
        );
        assert_ne!(
            derive_transcode_staging(
                SHA,
                "0008-9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734",
                JOB,
                PREFIX,
            )
            .unwrap(),
            first
        );
    }

    #[test]
    fn staging_id_separates_jobs_with_valid_matching_prefixes_and_rounds() {
        const SHA: &str = "9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734";
        let first = derive_transcode_staging(SHA, INPUT, JOB, PREFIX).unwrap();
        let other_job =
            derive_transcode_staging(SHA, INPUT, "job_OTHER", "ingest-scratch/job_OTHER/r1/")
                .unwrap();
        assert_eq!(
            other_job,
            "1dde7b664004ae89588f5a23862a6c0bb5dbd4d9d6b1a25ecec95487bee1bee2"
        );
        let other_round =
            derive_transcode_staging(SHA, INPUT, JOB, "ingest-scratch/job_01J9ZQ8K2M/r2/").unwrap();
        assert_eq!(
            other_round,
            "e1e734e2df252e228387255e6008ff79cf1b6c84d2d66b1c29d92827bd991cde"
        );
        assert_ne!(first, other_job);
        assert_ne!(first, other_round);
        assert_ne!(other_job, other_round);
    }

    #[test]
    fn staging_id_rejects_invalid_source_key_job_and_prefix() {
        for sha in ["", "short", &"z".repeat(64)] {
            assert!(derive_transcode_staging(sha, INPUT, JOB, PREFIX).is_err());
        }
        for key in ["", "../input", "0007-short", "0007/invalid", STAGING] {
            assert!(
                derive_transcode_staging(SOURCE_SHA, key, JOB, PREFIX).is_err(),
                "key {key}"
            );
        }
        for job in ["", "bad job!", "../job", "job/other"] {
            assert!(
                derive_transcode_staging(SOURCE_SHA, INPUT, job, PREFIX).is_err(),
                "job {job}"
            );
        }
        for prefix in [
            "",
            "ingest-scratch/",
            "ingest-scratch/job_OTHER/r1/",
            "ingest-scratch/job_01J9ZQ8K2M/r1",
            "ingest-scratch/job_01J9ZQ8K2M/r1:/",
            "ingest-scratch/job_01J9ZQ8K2M/r1 /",
        ] {
            assert!(
                derive_transcode_staging(SOURCE_SHA, INPUT, JOB, prefix).is_err(),
                "prefix {prefix}"
            );
        }
    }

    #[test]
    fn queue_derives_staging_from_the_recorded_job_and_verify_round() {
        let source = include_str!("queue_consumer.rs");
        let start = source.find("async fn run_transcode_step_with<").unwrap();
        let function = &source[start..];
        let end = function[10..]
            .find("async fn ")
            .map(|offset| offset + 10)
            .unwrap_or(function.len());
        let function = function[..end]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            function.contains("crate::transcode::derive_transcode_staging( &input.sha256, input_key, &msg.job_id, &input.scratch_prefix, )"),
            "queue caller must derive from the recorded job and scratch prefix, not a reconstructed default round"
        );
    }

    #[test]
    fn stored_marker_fault_retries_but_request_size_fault_is_permanent() {
        assert_eq!(
            classify_transcode_reply(500, br#"{"error":"transcode_unavailable"}"#),
            TranscodeCall::Retry,
        );
        assert_eq!(
            classify_transcode_reply(413, br#"{"error":"payload_too_large"}"#),
            TranscodeCall::Untranscodable,
        );
    }

    #[test]
    fn artifact_verification_checks_size_then_hash() {
        use nntune_core::par2::scratch::sha256_hex;

        let bytes = b"artifact-bytes";
        let sha = sha256_hex(bytes);
        assert!(verify_transcode_artifact(bytes, &sha, bytes.len() as u64).is_ok());
        assert!(
            verify_transcode_artifact(bytes, &sha.to_ascii_uppercase(), bytes.len() as u64).is_ok()
        );
        assert_eq!(
            verify_transcode_artifact(bytes, &sha, bytes.len() as u64 + 1),
            Err("artifact size mismatch")
        );
        assert_eq!(
            verify_transcode_artifact(
                bytes,
                "9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734",
                bytes.len() as u64
            ),
            Err("artifact hash mismatch")
        );
        assert_eq!(
            verify_transcode_artifact(bytes, "xyz", bytes.len() as u64),
            Err("artifact hash mismatch")
        );
    }

    #[test]
    fn cache_object_rows_classify_first_writer_vs_replay() {
        assert_eq!(classify_cache_object_rows(1), PublishOutcome::Published);
        assert_eq!(classify_cache_object_rows(0), PublishOutcome::Duplicate);
    }
}
