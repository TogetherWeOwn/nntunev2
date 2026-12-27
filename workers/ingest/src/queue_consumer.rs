use futures_util::{Stream, StreamExt};
use worker::{Date, Env, MessageBuilder, MessageExt, QueueRetryOptionsBuilder};

use crate::checkpoint::{Commit, Revision};
use crate::dispatch::{
    content_sha256_hex, make_job_id, validate_user_id, INGEST_QUEUE_BINDING, PAYLOAD_KEY_PREFIX,
    PAYLOAD_KV_BINDING,
};
use crate::jobs::{
    advance_checkpoint, validate_job_id, JobCheckpoint, JobSource, JobState, MAX_ATTEMPTS,
    MAX_REPAIR_ROUNDS,
};
use crate::newznab::{MAX_CATEGORIES, MAX_LIMIT, MAX_PAGE};
use crate::parse::{ParsedFile, ParsedNzb};
use crate::pool_body::{build_body_request, call_pool_body, BodyFetch, PoolBodyError};
use crate::pool_probe::{call_pool_probe, check_outcome, PoolProbeError};
use crate::probe::{
    apply_probe_batch, build_probe_request_with_ranges, ProbeOutcome, ProbeRequest, ProbeTally,
};
use crate::queue::{validate_indexer_ref, validate_provider_id, QueueMsg};
use crate::retry::{
    decide_checkpoint, Disposition, DlqEntry, JobError, DLQ_QUEUE_BINDING, ERR_MATCH_FAILED,
    ERR_PARSE_FAILED, ERR_PAYLOAD_MISSING, ERR_PROBE_FAILED, ERR_REPAIR_FAILED, ERR_SEARCH_FAILED,
    ERR_TRANSCODE_FAILED, ERR_VERIFY_FAILED, ERR_WRITE_FAILED,
};
use crate::verify::{
    BodySource, ScratchStore, StagedFile, VerifyCaps, VerifyError, VerifyOutcome, VerifyProgress,
    SCRATCH_BINDING,
};

/// Payload reads use KV's minimum `cacheTtl` (30 s) so an edge-cached miss
/// expires before the later payload-lag retries (see `dispatch`).
const PAYLOAD_CACHE_TTL_SECS: u64 = 30;
const UNPERSISTED_RETRY_SECS: u32 = 5;
const MAX_PROBE_BATCHES_PER_DELIVERY: usize = 4;
const PROBE_DELIVERY_BUDGET_MS: u64 = 30_000;
const PROBE_CONTINUATION_DELAY_SECS: u32 = 5;

const _: () = assert!(
    MAX_PROBE_BATCHES_PER_DELIVERY as u64 * crate::probe::MAX_PROBE_SEGMENTS as u64 * 15
        == PROBE_DELIVERY_BUDGET_MS
);
// A full consumer invocation stays inside the 15-minute invocation limit.
const _: () = assert!(PROBE_DELIVERY_BUDGET_MS * 10 < 15 * 60 * 1_000);
const _: () = assert!(crate::repair::REPAIR_CALL_DEADLINE_MS < 15 * 60 * 1_000);
const _: () = assert!(crate::transcode::TRANSCODE_CALL_DEADLINE_MS < 15 * 60 * 1_000);

const VERIFY_WALL_CLOCK_BUDGET_MS: u64 = 20_000;

fn verify_budget_elapsed(started_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(started_ms) > VERIFY_WALL_CLOCK_BUDGET_MS
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Settlement {
    Ack,
    Continue,
    RetryAfter(u32),
    Quarantine(Box<DlqEntry>),
}

fn validate_queue_msg(msg: &QueueMsg) -> Result<(), &'static str> {
    if !validate_job_id(&msg.job_id) || !validate_user_id(&msg.user_id) {
        return Err("invalid job or user id");
    }
    if msg.state != JobState::Queued || msg.attempt != 1 || msg.repair_rounds != 0 {
        return Err("invalid initial queue state");
    }
    if let Some(provider_id) = msg.provider_id.as_deref() {
        if !validate_provider_id(provider_id) {
            return Err("invalid provider id");
        }
    }

    match msg.source {
        JobSource::IndexerSearch => {
            let query = msg.query.as_deref().ok_or("missing search query")?;
            let indexer_ref = msg.indexer_ref.as_deref().ok_or("missing indexer handle")?;
            let limit = msg.limit.ok_or("missing search limit")?;
            let page = msg.page.ok_or("missing search page")?;
            if msg.payload_ref.is_some()
                || query.trim().is_empty()
                || !validate_indexer_ref(indexer_ref)
                || limit == 0
                || limit > MAX_LIMIT
                || page > MAX_PAGE
                || msg.categories.len() > MAX_CATEGORIES
            {
                return Err("invalid search input");
            }
            let mut expected = crate::dispatch::build_search_dispatch(
                &msg.user_id,
                query,
                indexer_ref,
                &msg.categories,
                limit,
                page,
            )
            .map_err(|_| "invalid search input")?;
            expected.trace_id = msg.trace_id.clone();
            if expected != *msg {
                return Err("search fields do not match job identity");
            }
        }
        JobSource::NzbUpload => {
            let payload_ref = msg.payload_ref.as_deref().ok_or("missing payload handle")?;
            let sha = payload_ref
                .strip_prefix(PAYLOAD_KEY_PREFIX)
                .ok_or("invalid payload handle")?;
            if sha.len() != 64
                || !sha.bytes().all(|b| b.is_ascii_hexdigit())
                || sha != sha.to_ascii_lowercase()
                || msg.query.is_some()
                || msg.indexer_ref.is_some()
                || !msg.categories.is_empty()
                || msg.limit.is_some()
                || msg.page.is_some()
            {
                return Err("invalid upload input");
            }
            let key = crate::jobs::derive_idempotency_key(&msg.user_id, sha, "upload")
                .map_err(|_| "invalid upload identity")?;
            if msg.idempotency_key != key || msg.job_id != make_job_id(&msg.user_id, sha, "upload")
            {
                return Err("upload fields do not match job identity");
            }
        }
    }
    Ok(())
}

fn checkpoint_matches(msg: &QueueMsg, cp: &JobCheckpoint) -> bool {
    cp.job_id == msg.job_id
        && cp.user_id == msg.user_id
        && cp.idempotency_key == msg.idempotency_key
        && cp.source == msg.source
        && (1..=MAX_ATTEMPTS).contains(&cp.attempt)
        && cp.repair_rounds <= MAX_REPAIR_ROUNDS
}

fn unavailable_code(state: JobState) -> &'static str {
    match state {
        JobState::Searching => ERR_SEARCH_FAILED,
        JobState::Parsing => ERR_PARSE_FAILED,
        JobState::Verifying => ERR_VERIFY_FAILED,
        JobState::Repairing => ERR_REPAIR_FAILED,
        JobState::Matching => ERR_MATCH_FAILED,
        JobState::Transcoding => ERR_TRANSCODE_FAILED,
        JobState::Writing => ERR_WRITE_FAILED,
        _ => ERR_PROBE_FAILED,
    }
}

async fn run_repair_step(env: &Env, cp: &mut JobCheckpoint) -> Result<(), JobError> {
    use crate::repair::RepairCall;

    let Some(par2_set_id) = cp.par2_set_id.clone() else {
        return Err(JobError::permanent(
            ERR_REPAIR_FAILED,
            "repair inputs missing from checkpoint",
        ));
    };
    let req = match crate::repair::decide_repair(
        &cp.job_id,
        &cp.user_id,
        &cp.idempotency_key,
        &par2_set_id,
        cp.missing_blocks,
        cp.repair_rounds,
    ) {
        Ok(Some(req)) => req,
        Ok(None) => {
            advance_checkpoint(cp, false);
            return Err(JobError::progress(
                ERR_VERIFY_FAILED,
                "ingest runtime boundary unavailable",
            ));
        }
        Err(_) => {
            return Err(JobError::permanent(
                ERR_REPAIR_FAILED,
                "repair request cannot be built from checkpoint",
            ))
        }
    };
    match crate::repair::call_repair(env, &req).await {
        RepairCall::Repaired => {
            advance_checkpoint(cp, false);
            Err(JobError::progress(
                ERR_VERIFY_FAILED,
                "ingest runtime boundary unavailable",
            ))
        }
        RepairCall::Unrepairable => Err(JobError::permanent(
            ERR_REPAIR_FAILED,
            "par2 repair reported the set unrepairable",
        )),
        RepairCall::Retry => Err(JobError::transient(
            ERR_REPAIR_FAILED,
            "repair runtime unavailable",
        )),
    }
}

fn pool_probe_job_error(error: PoolProbeError) -> JobError {
    match error {
        PoolProbeError::Retry { after_secs } => {
            JobError::transient_after(ERR_PROBE_FAILED, "pool probe unavailable", after_secs)
        }
        PoolProbeError::Rejected => {
            JobError::permanent(ERR_PROBE_FAILED, "pool probe rejected the request")
        }
    }
}

fn prepare_probe_tally<T>(cp: &mut JobCheckpoint, batches: &[Vec<T>]) -> Result<(), JobError> {
    let inconsistent = || {
        JobError::permanent(
            ERR_PROBE_FAILED,
            "probe tally disagrees with the parsed NZB",
        )
    };
    match cp.probe_tally.as_ref() {
        None => {
            cp.probe_tally = Some(ProbeTally::new(batches.len()));
            Ok(())
        }
        Some(tally) if tally.total_batches != batches.len() => Err(inconsistent()),
        Some(tally) => {
            for (batch_index, missing) in &tally.missing_by_batch {
                match batches.get(*batch_index) {
                    Some(batch) if (*missing as usize) <= batch.len() => {}
                    _ => return Err(inconsistent()),
                }
            }
            Ok(())
        }
    }
}

async fn run_probing_batches<C, Fut>(
    msg: &QueueMsg,
    cp: &mut JobCheckpoint,
    batches: &[Vec<(String, Option<u64>)>],
    max_batches: usize,
    budget_expired: &dyn Fn() -> bool,
    mut call: C,
) -> Result<u32, JobError>
where
    C: FnMut(ProbeRequest) -> Fut,
    Fut: core::future::Future<Output = Result<ProbeOutcome, PoolProbeError>>,
{
    if cp.state != JobState::Probing {
        return Err(JobError::transient(
            unavailable_code(cp.state),
            "ingest runtime boundary unavailable",
        ));
    }
    if batches.is_empty() {
        return Err(JobError::permanent(
            ERR_PARSE_FAILED,
            "NZB has no segments to probe",
        ));
    }
    prepare_probe_tally(cp, batches)?;
    let (folded_at_start, pending): (usize, Vec<usize>) = {
        let tally = cp.probe_tally.as_ref().expect("tally prepared above");
        (
            tally.missing_by_batch.len(),
            (0..tally.total_batches)
                .filter(|batch_index| !tally.missing_by_batch.contains_key(batch_index))
                .collect(),
        )
    };
    let stop_error = |cp: &JobCheckpoint| {
        let grew = cp
            .probe_tally
            .as_ref()
            .is_some_and(|tally| tally.missing_by_batch.len() > folded_at_start);
        if grew {
            JobError::progress(ERR_PROBE_FAILED, "pool probe continuing")
        } else {
            JobError::transient(ERR_PROBE_FAILED, "pool probe incomplete")
        }
    };
    let max_batches = max_batches.max(1);
    for (asked, batch_index) in pending.into_iter().enumerate() {
        if asked >= max_batches || (asked > 0 && budget_expired()) {
            return Err(stop_error(cp));
        }
        let segments: Vec<(&str, Option<u64>)> = batches[batch_index]
            .iter()
            .map(|(id, bytes)| (id.as_str(), *bytes))
            .collect();
        let request = build_probe_request_with_ranges(msg, batch_index, &segments)
            .map_err(|_| pool_probe_job_error(PoolProbeError::Rejected))?;
        let outcome = call(request.clone()).await.map_err(pool_probe_job_error)?;
        check_outcome(&request, &outcome).map_err(pool_probe_job_error)?;
        let tally = cp.probe_tally.as_mut().expect("tally prepared above");
        let (next, _) = apply_probe_batch(cp.state, tally, &outcome);
        cp.state = next;
    }
    let tally = cp.probe_tally.as_ref().expect("tally prepared above");
    if !tally.is_complete() {
        return Err(stop_error(cp));
    }
    cp.state = JobState::Verifying;
    Ok(tally.missing_segments())
}

async fn load_upload_parse(
    env: &Env,
    msg: &QueueMsg,
) -> Result<(ParsedNzb, Vec<ParsedFile>), JobError> {
    let Some(payload_ref) = msg.payload_ref.as_deref() else {
        return Err(JobError::permanent(
            ERR_PAYLOAD_MISSING,
            "upload payload handle missing",
        ));
    };
    let unavailable = || JobError::transient(ERR_PAYLOAD_MISSING, "upload payload unavailable");
    let payload = match env.kv(PAYLOAD_KV_BINDING) {
        Ok(store) => match store
            .get(payload_ref)
            .cache_ttl(PAYLOAD_CACHE_TTL_SECS)
            .text()
            .await
        {
            Ok(Some(payload)) => payload,
            Ok(None) => return Err(unavailable()),
            Err(_) => {
                crate::emit(
                    nntune_logging::Level::Error,
                    &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                    "ingest.payload.read_failed",
                    serde_json::json!({"build_sha": crate::build_sha_from_env(env)}),
                );
                return Err(unavailable());
            }
        },
        Err(_) => {
            crate::emit(
                nntune_logging::Level::Error,
                &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                "ingest.payload.binding_missing",
                serde_json::json!({"build_sha": crate::build_sha_from_env(env)}),
            );
            return Err(unavailable());
        }
    };
    if payload_ref
        != format!(
            "{PAYLOAD_KEY_PREFIX}{}",
            content_sha256_hex(payload.as_bytes())
        )
    {
        return Err(JobError::permanent(
            ERR_PARSE_FAILED,
            "upload payload digest mismatch",
        ));
    }
    let estimate = crate::nzb_intake::estimate_nzb(&payload).map_err(|_| {
        JobError::permanent(ERR_PARSE_FAILED, "upload payload failed intake validation")
    })?;
    let parsed = crate::parse::parse_upload(payload.as_bytes(), &estimate)
        .map_err(|_| JobError::permanent(ERR_PARSE_FAILED, "shared NZB parser rejected payload"))?;
    let files = crate::parse::parse_upload_files(payload.as_bytes(), &estimate)
        .map_err(|_| JobError::permanent(ERR_PARSE_FAILED, "shared NZB parser rejected payload"))?;
    Ok((parsed, files))
}

async fn run_step(
    env: &Env,
    msg: &QueueMsg,
    cp: &mut JobCheckpoint,
    revision: &Revision,
) -> Result<(), JobError> {
    if cp.state == JobState::Queued {
        advance_checkpoint(cp, false);
    }
    if cp.state == JobState::Repairing {
        return run_repair_step(env, cp).await;
    }
    if cp.state == JobState::Transcoding {
        return run_transcode_step(env, msg, cp).await;
    }
    if matches!(cp.state, JobState::Matching | JobState::Writing) {
        return run_match_write(env, msg, cp, revision).await;
    }
    if !(cp.source == JobSource::NzbUpload
        && matches!(
            cp.state,
            JobState::Parsing | JobState::Probing | JobState::Verifying
        ))
    {
        return Err(JobError::transient(
            unavailable_code(cp.state),
            "ingest runtime boundary unavailable",
        ));
    }
    let (parsed, files) = load_upload_parse(env, msg).await?;
    match cp.state {
        JobState::Parsing | JobState::Probing => {
            if cp.state == JobState::Parsing {
                advance_checkpoint(cp, false);
            }
            let batches = crate::parse::probe_batches_with_ranges(&parsed);
            let probing_started_ms = Date::now().as_millis();
            run_probing_batches(
                msg,
                cp,
                &batches,
                MAX_PROBE_BATCHES_PER_DELIVERY,
                &|| {
                    Date::now().as_millis().saturating_sub(probing_started_ms)
                        >= PROBE_DELIVERY_BUDGET_MS
                },
                |request| async move { call_pool_probe(env, &request).await },
            )
            .await?;
            Err(JobError::progress(ERR_VERIFY_FAILED, "verifying pending"))
        }
        JobState::Verifying => run_verifying(env, msg, cp, &files).await,
        _ => unreachable!("state filtered above"),
    }
}

fn apply_verify_outcome(
    msg: &QueueMsg,
    cp: &mut JobCheckpoint,
    outcome: VerifyOutcome,
    made_progress: bool,
) -> Result<(), JobError> {
    match outcome {
        VerifyOutcome::Complete => {
            match crate::repair::decide_repair(
                &msg.job_id,
                &msg.user_id,
                &msg.idempotency_key,
                "",
                0,
                cp.repair_rounds.saturating_add(1),
            ) {
                Ok(None) => {}
                _ => {
                    return Err(JobError::permanent(
                        ERR_VERIFY_FAILED,
                        "repair decision rejected a complete verify",
                    ))
                }
            }
            cp.probe_tally = None;
            advance_checkpoint(cp, false);
            Err(JobError::progress(ERR_MATCH_FAILED, "matching pending"))
        }
        VerifyOutcome::RepairNeeded {
            par2_set_id,
            missing_blocks,
        } => {
            if cp.repair_rounds >= MAX_REPAIR_ROUNDS {
                return Err(JobError::permanent(
                    ERR_REPAIR_FAILED,
                    "repair budget exhausted",
                ));
            }
            match crate::repair::decide_repair(
                &msg.job_id,
                &msg.user_id,
                &msg.idempotency_key,
                &par2_set_id,
                missing_blocks,
                cp.repair_rounds.saturating_add(1),
            ) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    return Err(JobError::permanent(
                        ERR_VERIFY_FAILED,
                        "repair decision skipped missing blocks",
                    ))
                }
                Err(detail) => {
                    return Err(JobError::permanent(ERR_VERIFY_FAILED, detail));
                }
            }
            cp.par2_set_id = Some(par2_set_id);
            cp.missing_blocks = missing_blocks;
            cp.probe_tally = None;
            advance_checkpoint(cp, true);
            Err(JobError::progress(ERR_REPAIR_FAILED, "repair pending"))
        }
        VerifyOutcome::Unrecoverable {
            size_refused_blocks,
            ..
        } => {
            if size_refused_blocks > 0 {
                return Err(JobError::permanent(
                    ERR_VERIFY_FAILED,
                    "release has size-refused blocks beyond repair",
                ));
            }
            Err(JobError::permanent(
                ERR_VERIFY_FAILED,
                "release is missing blocks beyond par2 recovery",
            ))
        }
        VerifyOutcome::Incomplete if made_progress => Err(JobError::progress(
            ERR_VERIFY_FAILED,
            "verifying in progress",
        )),
        VerifyOutcome::Incomplete => Err(JobError::transient(
            ERR_VERIFY_FAILED,
            "verifying in progress",
        )),
    }
}

async fn run_verifying(
    env: &Env,
    msg: &QueueMsg,
    cp: &mut JobCheckpoint,
    files: &[ParsedFile],
) -> Result<(), JobError> {
    let loaded = match crate::checkpoint::get_verify(env, &msg.job_id).await {
        Ok(loaded) => loaded,
        Err(_) => {
            crate::emit(
                nntune_logging::Level::Error,
                &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                "ingest.verify_progress.read_failed",
                serde_json::json!({"build_sha": crate::build_sha_from_env(env)}),
            );
            return Err(JobError::transient(
                ERR_VERIFY_FAILED,
                "verify progress unavailable",
            ));
        }
    };
    let round = cp.repair_rounds.saturating_add(1);
    let mut progress = match loaded {
        Some(progress) if progress.round == round => progress,
        _ => VerifyProgress::new(round),
    };
    let bucket = match env.bucket(SCRATCH_BINDING) {
        Ok(bucket) => bucket,
        Err(_) => {
            crate::emit(
                nntune_logging::Level::Error,
                &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                "ingest.scratch.binding_missing",
                serde_json::json!({"build_sha": crate::build_sha_from_env(env)}),
            );
            return Err(JobError::transient(
                ERR_VERIFY_FAILED,
                "scratch storage unavailable",
            ));
        }
    };
    let scratch = R2Scratch { bucket };
    let mut source = PoolBodySource { env, msg };
    let started_ms = worker::Date::now().as_millis();
    let deadline = move || verify_budget_elapsed(started_ms, worker::Date::now().as_millis());
    let staged_before = progress.staged.len();
    let spooled_before: usize = progress.spool.values().map(Vec::len).sum();
    let judged_before: u64 = progress.judging.values().map(|c| c.pos).sum();
    let outcome = crate::verify::run_verifying_step(
        &msg.job_id,
        files,
        &mut progress,
        &mut source,
        &scratch,
        &VerifyCaps::default(),
        &deadline,
    )
    .await;
    let spooled_after: usize = progress.spool.values().map(Vec::len).sum();
    let judged_after: u64 = progress.judging.values().map(|c| c.pos).sum();
    let made_progress = progress.staged.len() > staged_before
        || spooled_after > spooled_before
        || judged_after > judged_before;
    if crate::checkpoint::put_verify(env, &msg.job_id, &progress)
        .await
        .is_err()
    {
        crate::emit(
            nntune_logging::Level::Error,
            &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
            "ingest.verify_progress.write_failed",
            serde_json::json!({"build_sha": crate::build_sha_from_env(env)}),
        );
        return Err(JobError::transient(
            ERR_VERIFY_FAILED,
            "verify progress unavailable",
        ));
    }
    if matches!(outcome, Ok(VerifyOutcome::Complete)) {
        if let Err(reason) = crate::transcode::record_transcode_inputs(
            cp,
            files,
            &progress.staged,
            &msg.job_id,
            round,
        ) {
            return Err(JobError::permanent(ERR_VERIFY_FAILED, reason));
        }
    }
    match outcome {
        Ok(outcome) => {
            if let VerifyOutcome::Unrecoverable {
                size_refused_blocks,
                ..
            } = &outcome
            {
                if *size_refused_blocks > 0 {
                    crate::emit(
                        nntune_logging::Level::Error,
                        &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                        "ingest.verify.size_refused_terminal",
                        serde_json::json!({
                            "build_sha": crate::build_sha_from_env(env),
                            "size_refused_blocks": size_refused_blocks,
                        }),
                    );
                }
            }
            apply_verify_outcome(msg, cp, outcome, made_progress)
        }
        Err(VerifyError::Transient(detail)) => Err(JobError::transient(ERR_VERIFY_FAILED, detail)),
        Err(VerifyError::Permanent(detail)) => Err(JobError::permanent(ERR_VERIFY_FAILED, detail)),
    }
}

struct PoolBodySource<'a> {
    env: &'a Env,
    msg: &'a QueueMsg,
}

impl BodySource for PoolBodySource<'_> {
    async fn fetch_body(
        &mut self,
        segment_id: &str,
    ) -> Result<crate::verify::ArticleFetch, VerifyError> {
        let req = build_body_request(self.msg, segment_id)
            .map_err(|_| VerifyError::Permanent("invalid segment id".into()))?;
        match call_pool_body(self.env, &req).await {
            Ok(BodyFetch::Bytes(bytes)) => Ok(crate::verify::ArticleFetch::Present(bytes)),
            Ok(BodyFetch::Missing) => Ok(crate::verify::ArticleFetch::Missing),
            Ok(BodyFetch::TooLarge) => Ok(crate::verify::ArticleFetch::TooLarge),
            Err(PoolBodyError::Retry { .. }) => {
                Err(VerifyError::Transient("pool body fetch unavailable".into()))
            }
            Err(PoolBodyError::Rejected) => {
                Err(VerifyError::Permanent("pool body fetch rejected".into()))
            }
        }
    }
}

const MAX_SCRATCH_OBJECT_BYTES: u64 = 32 << 20;

struct R2Scratch {
    bucket: worker::Bucket,
}

fn staged_from_metadata(
    key: &str,
    size: u64,
    meta: &std::collections::HashMap<String, String>,
) -> Option<StagedFile> {
    Some(StagedFile {
        key: key.to_string(),
        size: meta
            .get("size")
            .and_then(|v| v.parse().ok())
            .unwrap_or(size),
        sha256: meta.get("sha256")?.clone(),
        missing_blocks: meta.get("missing_blocks")?.parse().ok()?,
        size_refused_blocks: meta
            .get("size_refused_blocks")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        par2_set_id: meta.get("par2_set_id").cloned(),
        spool: Vec::new(),
        crc32: meta.get("crc32").and_then(|v| v.parse().ok()).unwrap_or(0),
        missing: meta.get("missing").is_some_and(|v| v == "1"),
    })
}

fn staged_to_metadata(meta: &StagedFile) -> std::collections::HashMap<String, String> {
    let mut md = std::collections::HashMap::new();
    md.insert("sha256".to_string(), meta.sha256.clone());
    md.insert("size".to_string(), meta.size.to_string());
    md.insert("crc32".to_string(), meta.crc32.to_string());
    if meta.missing {
        md.insert("missing".to_string(), "1".to_string());
    }
    md.insert(
        "missing_blocks".to_string(),
        meta.missing_blocks.to_string(),
    );
    md.insert(
        "size_refused_blocks".to_string(),
        meta.size_refused_blocks.to_string(),
    );
    if let Some(set_id) = &meta.par2_set_id {
        md.insert("par2_set_id".to_string(), set_id.clone());
    }
    md
}

impl ScratchStore for R2Scratch {
    async fn head(&self, key: &str) -> Result<Option<StagedFile>, VerifyError> {
        let object = self
            .bucket
            .head(key.to_string())
            .await
            .map_err(|_| VerifyError::Transient("scratch head failed".into()))?;
        let Some(object) = object else {
            return Ok(None);
        };
        let meta = object
            .custom_metadata()
            .map_err(|_| VerifyError::Transient("scratch metadata unreadable".into()))?;
        Ok(staged_from_metadata(key, object.size(), &meta))
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, VerifyError> {
        let object = self
            .bucket
            .get(key.to_string())
            .execute()
            .await
            .map_err(|_| VerifyError::Transient("scratch read failed".into()))?;
        let Some(object) = object else {
            return Ok(None);
        };
        if object.size() > MAX_SCRATCH_OBJECT_BYTES {
            return Err(VerifyError::Transient("scratch object oversize".into()));
        }
        let Some(body) = object.body() else {
            return Ok(None);
        };
        body.bytes()
            .await
            .map(Some)
            .map_err(|_| VerifyError::Transient("scratch read failed".into()))
    }

    async fn put(&self, key: &str, bytes: Vec<u8>, meta: &StagedFile) -> Result<(), VerifyError> {
        let md = staged_to_metadata(meta);
        self.bucket
            .put(key.to_string(), bytes)
            .custom_metadata(md)
            .execute()
            .await
            .map_err(|_| VerifyError::Transient("scratch write failed".into()))?;
        Ok(())
    }

    async fn list_keys(&self, prefix: &str) -> Result<Vec<String>, VerifyError> {
        let mut keys = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut list = self.bucket.list().prefix(prefix.to_string());
            if let Some(cursor) = cursor {
                list = list.cursor(cursor);
            }
            let page = list
                .execute()
                .await
                .map_err(|_| VerifyError::Transient("scratch list failed".into()))?;
            keys.extend(page.objects().iter().map(|object| object.key()));
            if !page.truncated() {
                return Ok(keys);
            }
            let Some(next) = page.cursor() else {
                return Err(VerifyError::Transient("scratch list failed".into()));
            };
            cursor = Some(next);
        }
    }
}

const MAX_MB_RESPONSE_BYTES: usize = 64 * 1024;

const MAX_MB_RECORDINGS_RESPONSE_BYTES: usize = 1024 * 1024;

pub const MB_FETCH_DEADLINE_MS: u64 = 15_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MbFetchFailure {
    Deadline,
    Oversize,
    NonUtf8,
    Transport,
}

impl MbFetchFailure {
    pub fn match_failure(self) -> crate::matching::MatchFailure {
        match self {
            MbFetchFailure::Deadline
            | MbFetchFailure::Oversize
            | MbFetchFailure::NonUtf8
            | MbFetchFailure::Transport => crate::matching::MatchFailure::Transient,
        }
    }
}

async fn load_payload_for_match(env: &Env, msg: &QueueMsg) -> Result<String, JobError> {
    let unavailable = || JobError::transient(ERR_MATCH_FAILED, "upload payload unavailable");
    let payload_ref = msg.payload_ref.as_deref().ok_or_else(unavailable)?;
    let store = env.kv(PAYLOAD_KV_BINDING).map_err(|_| unavailable())?;
    let payload = store
        .get(payload_ref)
        .cache_ttl(PAYLOAD_CACHE_TTL_SECS)
        .text()
        .await
        .map_err(|_| {
            crate::emit(
                nntune_logging::Level::Error,
                &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                "ingest.match_payload.read_failed",
                serde_json::json!({"build_sha": crate::build_sha_from_env(env)}),
            );
            unavailable()
        })?;
    validate_match_payload(msg, payload)
}

pub fn validate_match_payload(msg: &QueueMsg, payload: Option<String>) -> Result<String, JobError> {
    let payload = payload
        .ok_or_else(|| JobError::transient(ERR_MATCH_FAILED, "upload payload unavailable"))?;
    if !msg.matches_upload_payload(payload.as_bytes()) {
        return Err(JobError::permanent(
            ERR_MATCH_FAILED,
            "upload payload digest mismatch",
        ));
    }
    Ok(payload)
}

async fn match_query(env: &Env, msg: &QueueMsg) -> Result<Option<String>, JobError> {
    match msg.source {
        JobSource::IndexerSearch => Ok(crate::matching::validate_match_query(
            msg.query.as_deref().unwrap_or(""),
        )),
        JobSource::NzbUpload => {
            let payload = load_payload_for_match(env, msg).await?;
            let subjects: Vec<String> = match nntune_core::nzb::parse(payload.as_bytes()) {
                Ok(document) => document
                    .files
                    .into_iter()
                    .map(|file| file.subject)
                    .collect(),
                Err(_) => return Ok(None),
            };
            Ok(crate::matching::derive_upload_query(&subjects))
        }
    }
}

async fn fetch_mb_body(
    env: &Env,
    url: String,
    max_bytes: usize,
    trace_id: &str,
) -> Result<(u16, String), ()> {
    // `worker::Delay` arms its `setTimeout` on first `poll`, so it is raced from the
    // start and reused for the body drain: one 15 s budget spans headers and body.
    let mut deadline = Box::pin(worker::Delay::from(std::time::Duration::from_millis(
        MB_FETCH_DEADLINE_MS,
    )));
    let fetcher = env
        .service(crate::matching::MB_API_BINDING)
        .map_err(|_| ())?;
    let headers = worker::Headers::new();
    headers
        .set(nntune_logging::TRACE_HEADER, trace_id)
        .map_err(|_| ())?;
    let mut init = worker::RequestInit::new();
    init.with_headers(headers);
    let mut fetch = Box::pin(fetcher.fetch(url, Some(init)));
    let response = std::future::poll_fn(|cx| {
        use std::task::Poll;
        if std::future::Future::poll(deadline.as_mut(), cx).is_ready() {
            return Poll::Ready(None);
        }
        match std::future::Future::poll(fetch.as_mut(), cx) {
            Poll::Ready(response) => Poll::Ready(Some(response)),
            Poll::Pending => Poll::Pending,
        }
    })
    .await;
    let response = match response {
        Some(Ok(response)) => response,
        Some(Err(_)) | None => return Err(()),
    };
    let status = response.status().as_u16();
    let body = response
        .into_body()
        .map(|chunk| chunk.map(|bytes| bytes.to_vec()).map_err(|_| ()));
    let text = match collect_mb_body(Box::pin(body), max_bytes, deadline).await {
        Ok(text) => text,
        Err(_) => {
            return Err(());
        }
    };
    Ok((status, text))
}

pub async fn collect_mb_body<S, D>(
    body: S,
    max_bytes: usize,
    deadline: D,
) -> Result<String, MbFetchFailure>
where
    S: Stream<Item = Result<Vec<u8>, ()>> + Unpin,
    D: std::future::Future<Output = ()> + Unpin,
{
    use std::task::Poll;
    let mut body = body;
    let mut deadline = deadline;
    let mut bytes = Vec::new();
    loop {
        enum Turn {
            Chunk(Option<Result<Vec<u8>, ()>>),
            Deadline,
        }
        let turn = std::future::poll_fn(|cx| {
            if std::pin::Pin::new(&mut deadline).poll(cx).is_ready() {
                return Poll::Ready(Turn::Deadline);
            }
            match Stream::poll_next(std::pin::Pin::new(&mut body), cx) {
                Poll::Ready(chunk) => Poll::Ready(Turn::Chunk(chunk)),
                Poll::Pending => Poll::Pending,
            }
        })
        .await;
        match turn {
            Turn::Deadline => return Err(MbFetchFailure::Deadline),
            Turn::Chunk(None) => break,
            Turn::Chunk(Some(Ok(chunk))) => {
                if bytes.len() + chunk.len() > max_bytes {
                    return Err(MbFetchFailure::Oversize);
                }
                bytes.extend_from_slice(&chunk);
            }
            Turn::Chunk(Some(Err(()))) => return Err(MbFetchFailure::Transport),
        }
    }
    String::from_utf8(bytes).map_err(|_| MbFetchFailure::NonUtf8)
}

async fn fetch_release_match(
    env: &Env,
    query: &str,
    trace_id: &str,
) -> Result<Option<String>, JobError> {
    let unavailable = |detail: &'static str| JobError::transient(ERR_MATCH_FAILED, detail);
    let (status, text) = fetch_mb_body(
        env,
        crate::matching::mb_search_url(query),
        MAX_MB_RESPONSE_BYTES,
        trace_id,
    )
    .await
    .map_err(|()| unavailable("musicbrainz lookup unavailable"))?;
    let hits =
        crate::matching::parse_mb_search_response(status, &text).map_err(
            |failure| match failure {
                crate::matching::MatchFailure::Transient => {
                    unavailable("musicbrainz lookup unavailable")
                }
                crate::matching::MatchFailure::Permanent => {
                    JobError::permanent(ERR_MATCH_FAILED, "musicbrainz rejected the match query")
                }
            },
        )?;
    Ok(crate::matching::pick_release_mbid(query, &hits))
}

async fn fetch_release_recordings(
    env: &Env,
    release_mbid: &str,
    trace_id: &str,
) -> Result<Vec<String>, crate::matching::MatchFailure> {
    let (status, text) = fetch_mb_body(
        env,
        crate::matching::mb_release_recordings_url(release_mbid),
        MAX_MB_RECORDINGS_RESPONSE_BYTES,
        trace_id,
    )
    .await
    .map_err(|()| crate::matching::MatchFailure::Transient)?;
    crate::matching::parse_mb_recordings_response(status, &text)
}

async fn resolve_library_write(
    env: &Env,
    msg: &QueueMsg,
    trace_id: &str,
) -> Result<crate::queue::LibraryWrite, JobError> {
    let release_mbid = match match_query(env, msg).await? {
        Some(query) => fetch_release_match(env, &query, trace_id).await?,
        None => None,
    };
    let recording_mbids = match release_mbid.as_deref() {
        Some(release_mbid) => crate::matching::recording_mbids_or_fallback(
            fetch_release_recordings(env, release_mbid, trace_id).await,
        )
        .map_err(|_| JobError::transient(ERR_MATCH_FAILED, "musicbrainz lookup unavailable"))?,
        None => Vec::new(),
    };
    Ok(crate::matching::library_write_for(
        msg,
        release_mbid,
        recording_mbids,
    ))
}

trait MatchWriteRuntime {
    async fn resolve(&self, msg: &QueueMsg) -> Result<crate::queue::LibraryWrite, JobError>;
    async fn meter_match(&self, msg: &QueueMsg) -> Result<(), ()>;
    type Receipt;
    async fn upsert(&self, write: &crate::queue::LibraryWrite) -> Result<Self::Receipt, JobError>;
    async fn meter_write(&self, msg: &QueueMsg, receipt: Self::Receipt) -> Result<(), ()>;
    fn artwork_enabled(&self) -> bool {
        false
    }
    async fn prewarm(&self, _release: &str) {}
}

struct EdgeMatchWrite<'a> {
    revision: &'a Revision,
    env: &'a Env,
    trace_id: &'a str,
}

impl MatchWriteRuntime for EdgeMatchWrite<'_> {
    async fn resolve(&self, msg: &QueueMsg) -> Result<crate::queue::LibraryWrite, JobError> {
        resolve_library_write(self.env, msg, self.trace_id).await
    }

    async fn meter_match(&self, msg: &QueueMsg) -> Result<(), ()> {
        crate::try_meter(
            self.env,
            msg,
            crate::MeterStage::Match,
            crate::metering::MeterOutcome::Ok,
        )
        .map_err(|_| ())
    }

    fn artwork_enabled(&self) -> bool {
        self.env
            .var("ART_ENABLED")
            .is_ok_and(|value| value.to_string() == "1")
    }

    async fn prewarm(&self, id: &str) {
        if let Ok(mirror) = self.env.service(crate::matching::MB_API_BINDING) {
            let warm = mirror.fetch(
                format!("https://nntune-mb/internal/art/release/{id}?warm=1"),
                None,
            );
            let timeout = worker::Delay::from(std::time::Duration::from_secs(2));
            let _ = futures_util::future::select(Box::pin(warm), timeout).await;
        }
    }

    type Receipt = (tokio_postgres::Client, crate::checkpoint::WriteReceipt);

    async fn upsert(&self, write: &crate::queue::LibraryWrite) -> Result<Self::Receipt, JobError> {
        crate::library::with_db_deadline(
            async {
                let unavailable =
                    || JobError::transient(ERR_WRITE_FAILED, "library database unavailable");
                let mut client = crate::library_db_client(self.env, self.trace_id)
                    .await
                    .map_err(|()| unavailable())?;
                let tx = client.transaction().await.map_err(|_| unavailable())?;
                let params = crate::library::upsert_params(write);
                let affected = tx
                    .execute(
                        crate::library::upsert_library_sql(),
                        &[
                            &params.job_id,
                            &params.user_id,
                            &params.idempotency_key,
                            &params.release_mbid,
                            &params.recording_mbids,
                        ],
                    )
                    .await
                    .map_err(|error| {
                        let sqlstate = error.as_db_error().map(|db| db.code().code());
                        crate::emit(
                            nntune_logging::Level::Error,
                            self.trace_id,
                            "ingest.library.upsert_failed",
                            serde_json::json!({
                                "build_sha": crate::build_sha_from_env(self.env),
                                "sqlstate": sqlstate.unwrap_or("none"),
                            }),
                        );
                        if crate::library::is_deterministic_sqlstate(sqlstate) {
                            JobError::permanent(
                                ERR_WRITE_FAILED,
                                "library database schema mismatch",
                            )
                        } else {
                            JobError::transient(ERR_WRITE_FAILED, "library database unavailable")
                        }
                    })?;
                crate::library::upsert_job_result(affected)?;
                let receipt = self
                    .revision
                    .commit_write(tx, params.job_id)
                    .await
                    .map_err(|_| unavailable())?
                    .ok_or_else(unavailable)?;
                Ok((client, receipt))
            },
            worker::Delay::from(std::time::Duration::from_millis(
                crate::library::LIBRARY_DB_DEADLINE_MS,
            )),
            || JobError::transient(ERR_WRITE_FAILED, "library database unavailable"),
        )
        .await
    }

    async fn meter_write(
        &self,
        msg: &QueueMsg,
        (client, receipt): Self::Receipt,
    ) -> Result<(), ()> {
        receipt
            .deliver(&client, |stage| {
                crate::try_meter(self.env, msg, stage, crate::metering::MeterOutcome::Ok)
            })
            .await
    }
}

async fn execute_write_with<R: MatchWriteRuntime>(
    runtime: &R,
    msg: &QueueMsg,
    cp: &mut JobCheckpoint,
    write: &crate::queue::LibraryWrite,
) -> Result<(), JobError> {
    crate::library::validate_library_write(write)
        .map_err(|_| JobError::permanent(ERR_WRITE_FAILED, "library write failed validation"))?;
    let receipt = runtime.upsert(write).await?;
    runtime
        .meter_write(msg, receipt)
        .await
        .map_err(|()| JobError::transient(ERR_WRITE_FAILED, "meter write unavailable"))?;
    advance_checkpoint(cp, false);
    Ok(())
}

async fn run_match_write_with<R: MatchWriteRuntime>(
    runtime: &R,
    msg: &QueueMsg,
    cp: &mut JobCheckpoint,
) -> Result<(), JobError> {
    let write = runtime.resolve(msg).await?;
    if cp.state == JobState::Matching {
        runtime
            .meter_match(msg)
            .await
            .map_err(|()| JobError::transient(ERR_MATCH_FAILED, "meter write unavailable"))?;
        advance_checkpoint(cp, false);
        debug_assert_eq!(cp.state, JobState::Transcoding);
        return Err(JobError::progress(
            ERR_TRANSCODE_FAILED,
            "transcoding pending",
        ));
    }
    execute_write_with(runtime, msg, cp, &write).await?;
    if let Some(id) = write
        .release_mbid
        .as_deref()
        .filter(|id| crate::queue::validate_mbid(id) && runtime.artwork_enabled())
    {
        runtime.prewarm(id).await;
    }
    Ok(())
}

async fn run_match_write(
    env: &Env,
    msg: &QueueMsg,
    cp: &mut JobCheckpoint,
    revision: &Revision,
) -> Result<(), JobError> {
    let trace_id = nntune_logging::resolve_trace_id(msg.trace_id.as_deref());
    run_match_write_with(
        &EdgeMatchWrite {
            revision,
            env,
            trace_id: &trace_id,
        },
        msg,
        cp,
    )
    .await
}

trait TranscodeRuntime {
    async fn call_front(
        &self,
        req: &crate::transcode::TranscodeRequest,
    ) -> crate::transcode::TranscodeCall;
    async fn fetch_artifact(
        &self,
        key: &str,
    ) -> Result<Vec<u8>, crate::transcode::ArtifactFetchError>;
    async fn put_audio(&self, key: &str, bytes: Vec<u8>) -> Result<(), ()>;
    async fn publish_cache_object(
        &self,
        publication: &crate::transcode::TranscodePublication,
    ) -> Result<crate::transcode::PublishOutcome, crate::transcode::PublishError>;
    async fn meter_transcode(&self, msg: &QueueMsg) -> Result<(), ()>;
    fn audio_bucket(&self) -> Result<String, ()>;
    fn now_unix_secs(&self) -> i64;
}

struct EdgeTranscode<'a> {
    env: &'a Env,
    trace_id: &'a str,
}

impl TranscodeRuntime for EdgeTranscode<'_> {
    async fn call_front(
        &self,
        req: &crate::transcode::TranscodeRequest,
    ) -> crate::transcode::TranscodeCall {
        crate::transcode::call_transcode(self.env, req).await
    }

    async fn fetch_artifact(
        &self,
        key: &str,
    ) -> Result<Vec<u8>, crate::transcode::ArtifactFetchError> {
        use crate::transcode::ArtifactFetchError;

        let bucket = match self.env.bucket(SCRATCH_BINDING) {
            Ok(bucket) => bucket,
            Err(_) => return Err(ArtifactFetchError::Transport),
        };
        let object = match bucket.get(key.to_string()).execute().await {
            Ok(object) => object,
            Err(_) => return Err(ArtifactFetchError::Transport),
        };
        let Some(object) = object else {
            return Err(ArtifactFetchError::Missing);
        };
        if object.size() > crate::transcode::MAX_ARTIFACT_BYTES {
            return Err(ArtifactFetchError::Oversize);
        }
        let Some(body) = object.body() else {
            return Err(ArtifactFetchError::Missing);
        };
        body.bytes()
            .await
            .map_err(|_| ArtifactFetchError::Transport)
    }

    async fn put_audio(&self, key: &str, bytes: Vec<u8>) -> Result<(), ()> {
        let bucket = match self.env.bucket(crate::transcode::AUDIO_PUBLISH_BINDING) {
            Ok(bucket) => bucket,
            Err(_) => return Err(()),
        };
        bucket
            .put(key.to_string(), bytes)
            .execute()
            .await
            .map(|_| ())
            .map_err(|_| ())
    }

    async fn publish_cache_object(
        &self,
        publication: &crate::transcode::TranscodePublication,
    ) -> Result<crate::transcode::PublishOutcome, crate::transcode::PublishError> {
        use crate::transcode::PublishError;

        crate::library::with_db_deadline(
            async {
                let client = crate::library_db_client(self.env, self.trace_id)
                    .await
                    .map_err(|()| PublishError::Transient)?;
                let byte_size = i64::try_from(publication.byte_size)
                    .map_err(|_| PublishError::Deterministic)?;
                let affected = client
                    .execute(
                        crate::transcode::upsert_cache_object_sql(),
                        &[
                            &publication.content_hash,
                            &byte_size,
                            &publication.r2_bucket,
                            &publication.r2_key,
                            &publication.verified_at,
                        ],
                    )
                    .await
                    .map_err(|error| {
                        let sqlstate = error.as_db_error().map(|db| db.code().code());
                        crate::emit(
                            nntune_logging::Level::Error,
                            self.trace_id,
                            "ingest.transcode.publish_failed",
                            serde_json::json!({
                                "build_sha": crate::build_sha_from_env(self.env),
                                "sqlstate": sqlstate.unwrap_or("none"),
                            }),
                        );
                        if crate::library::is_deterministic_sqlstate(sqlstate) {
                            PublishError::Deterministic
                        } else {
                            PublishError::Transient
                        }
                    })?;
                Ok(crate::transcode::classify_cache_object_rows(affected))
            },
            worker::Delay::from(std::time::Duration::from_millis(
                crate::library::LIBRARY_DB_DEADLINE_MS,
            )),
            || PublishError::Transient,
        )
        .await
    }

    async fn meter_transcode(&self, msg: &QueueMsg) -> Result<(), ()> {
        crate::try_meter(
            self.env,
            msg,
            crate::MeterStage::Transcode,
            crate::metering::MeterOutcome::Ok,
        )
        .map_err(|_| ())
    }

    fn audio_bucket(&self) -> Result<String, ()> {
        crate::audio_bucket_from_env(self.env).ok_or(())
    }

    fn now_unix_secs(&self) -> i64 {
        (Date::now().as_millis() / 1000) as i64
    }
}

async fn run_transcode_step_with<R: TranscodeRuntime>(
    runtime: &R,
    msg: &QueueMsg,
    cp: &mut JobCheckpoint,
) -> Result<(), JobError> {
    use crate::transcode::{ArtifactFetchError, PublishError, TranscodeCall};

    if cp.transcode_inputs.is_empty() {
        return Err(JobError::permanent(
            ERR_TRANSCODE_FAILED,
            "no verified audio file to transcode",
        ));
    }
    let Some(input) = cp.transcode_inputs.get(cp.transcode_next).cloned() else {
        advance_checkpoint(cp, false);
        return Err(JobError::progress(ERR_WRITE_FAILED, "writing pending"));
    };
    let input_key = input.key.rsplit('/').next().unwrap_or("");
    let staging_id = match crate::transcode::derive_transcode_staging(
        &input.sha256,
        input_key,
        &msg.job_id,
        &input.scratch_prefix,
    ) {
        Ok(staging_id) => staging_id,
        Err(reason) => return Err(JobError::permanent(ERR_TRANSCODE_FAILED, reason)),
    };
    let req = match crate::transcode::decide_transcode(
        &msg.job_id,
        &msg.user_id,
        &msg.idempotency_key,
        input_key,
        &input.sha256,
        &input.scratch_prefix,
        &staging_id,
    ) {
        Ok(req) => req,
        Err(reason) => return Err(JobError::permanent(ERR_TRANSCODE_FAILED, reason)),
    };
    let (artifact_sha256, byte_size) = match runtime.call_front(&req).await {
        TranscodeCall::Completed {
            artifact_sha256,
            byte_size,
        } => (artifact_sha256, byte_size),
        TranscodeCall::Untranscodable => {
            return Err(JobError::permanent(
                ERR_TRANSCODE_FAILED,
                "transcode front reported the input untranscodable",
            ))
        }
        TranscodeCall::Retry => {
            return Err(JobError::transient(
                ERR_TRANSCODE_FAILED,
                "transcode runtime unavailable",
            ))
        }
    };
    let artifact_key = format!("{}out/artifact.ogg", input.scratch_prefix);
    let bytes = match runtime.fetch_artifact(&artifact_key).await {
        Ok(bytes) => bytes,
        Err(ArtifactFetchError::Missing | ArtifactFetchError::Transport) => {
            return Err(JobError::transient(
                ERR_TRANSCODE_FAILED,
                "transcode artifact unavailable",
            ))
        }
        Err(ArtifactFetchError::Oversize) => {
            return Err(JobError::permanent(
                ERR_TRANSCODE_FAILED,
                "transcode artifact outside profile ceiling",
            ))
        }
    };
    if crate::transcode::verify_transcode_artifact(&bytes, &artifact_sha256, byte_size).is_err() {
        return Err(JobError::permanent(
            ERR_TRANSCODE_FAILED,
            "transcode artifact failed verification",
        ));
    }
    let r2_key = match nntune_core::transcode::artifact_r2_key(&artifact_sha256) {
        Ok(key) => key,
        Err(_) => {
            return Err(JobError::permanent(
                ERR_TRANSCODE_FAILED,
                "transcode artifact hash outside key shape",
            ))
        }
    };
    let bucket = match runtime.audio_bucket() {
        Ok(bucket) => bucket,
        Err(()) => {
            return Err(JobError::transient(
                ERR_TRANSCODE_FAILED,
                "audio bucket not configured",
            ))
        }
    };
    if runtime.put_audio(&r2_key, bytes).await.is_err() {
        return Err(JobError::transient(
            ERR_TRANSCODE_FAILED,
            "audio publication unavailable",
        ));
    }
    match runtime
        .publish_cache_object(&crate::transcode::TranscodePublication {
            content_hash: artifact_sha256,
            byte_size,
            r2_bucket: bucket,
            r2_key,
            verified_at: runtime.now_unix_secs(),
        })
        .await
    {
        Ok(_) => {}
        Err(PublishError::Deterministic) => {
            return Err(JobError::permanent(
                ERR_TRANSCODE_FAILED,
                "artifact publication rejected",
            ))
        }
        Err(PublishError::Transient) => {
            return Err(JobError::transient(
                ERR_TRANSCODE_FAILED,
                "artifact publication unavailable",
            ))
        }
    }
    if runtime.meter_transcode(msg).await.is_err() {
        return Err(JobError::transient(
            ERR_TRANSCODE_FAILED,
            "meter transcode unavailable",
        ));
    }
    cp.transcode_next += 1;
    if cp.transcode_next >= cp.transcode_inputs.len() {
        advance_checkpoint(cp, false);
        Err(JobError::progress(ERR_WRITE_FAILED, "writing pending"))
    } else {
        Err(JobError::progress(
            ERR_TRANSCODE_FAILED,
            "transcoding pending",
        ))
    }
}

async fn run_transcode_step(
    env: &Env,
    msg: &QueueMsg,
    cp: &mut JobCheckpoint,
) -> Result<(), JobError> {
    let trace_id = nntune_logging::resolve_trace_id(msg.trace_id.as_deref());
    run_transcode_step_with(
        &EdgeTranscode {
            env,
            trace_id: &trace_id,
        },
        msg,
        cp,
    )
    .await
}

fn plan_settlement(
    msg: &QueueMsg,
    cp: &mut JobCheckpoint,
    step: Result<(), JobError>,
    step_ran: bool,
) -> (bool, Settlement) {
    let persist = step_ran || !matches!(cp.state, JobState::Done | JobState::Failed);
    match decide_checkpoint(msg, cp, step) {
        Ok(Disposition::Ack) => (persist, Settlement::Ack),
        Ok(Disposition::Continue) => (true, Settlement::Continue),
        Ok(Disposition::Retry { delay_secs }) => (true, Settlement::RetryAfter(delay_secs)),
        Ok(Disposition::Quarantine(entry)) => (persist, Settlement::Quarantine(entry)),
        Err(_) => (false, Settlement::RetryAfter(UNPERSISTED_RETRY_SECS)),
    }
}

fn persist_retry_delay_ms(failed_attempts: u32) -> Option<u64> {
    match failed_attempts {
        1 => Some(crate::checkpoint::KV_SAME_KEY_WRITE_WINDOW_MS + 100),
        _ => None,
    }
}

async fn persist(
    env: &Env,
    revision: &Revision,
    cp: &JobCheckpoint,
    trace_id: &str,
) -> Option<Commit> {
    let mut failed_attempts = 0;
    loop {
        match crate::checkpoint::put(env, revision, cp).await {
            Ok(commit) => return Some(commit),
            Err(_) => {
                failed_attempts += 1;
                crate::emit(
                    nntune_logging::Level::Error,
                    trace_id,
                    "ingest.checkpoint.write_failed",
                    serde_json::json!({"build_sha": crate::build_sha_from_env(env)}),
                );
                match persist_retry_delay_ms(failed_attempts) {
                    Some(delay_ms) => {
                        worker::Delay::from(std::time::Duration::from_millis(delay_ms)).await;
                    }
                    None => return None,
                }
            }
        }
    }
}

async fn process_message(env: &Env, msg: &QueueMsg) -> Settlement {
    let (revision, mut cp) = match crate::checkpoint::read(env, &msg.job_id).await {
        Ok((revision, Some(cp))) => {
            if !checkpoint_matches(msg, &cp) {
                return Settlement::RetryAfter(UNPERSISTED_RETRY_SECS);
            }
            (revision, cp)
        }
        Ok((revision, None)) => (revision, crate::checkpoint::initial(msg)),
        Err(_) => {
            crate::emit(
                nntune_logging::Level::Error,
                &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                "ingest.checkpoint.read_failed",
                serde_json::json!({"build_sha": crate::build_sha_from_env(env)}),
            );
            return Settlement::RetryAfter(UNPERSISTED_RETRY_SECS);
        }
    };

    let step_ran = !matches!(cp.state, JobState::Done | JobState::Failed);
    let step = if step_ran {
        run_step(env, msg, &mut cp, &revision).await
    } else {
        Ok(())
    };
    let (must_persist, settlement) = plan_settlement(msg, &mut cp, step, step_ran);
    if must_persist {
        match persist(
            env,
            &revision,
            &cp,
            &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
        )
        .await
        {
            Some(Commit::Saved) => {}
            // Admission may have created Queued while the first delivery ran.
            // Re-read on retry so losing that race cannot strand the job.
            Some(Commit::Superseded) if matches!(settlement, Settlement::Continue) => {
                return Settlement::RetryAfter(UNPERSISTED_RETRY_SECS);
            }
            Some(Commit::Superseded) => return Settlement::Ack,
            None => return Settlement::RetryAfter(UNPERSISTED_RETRY_SECS),
        }
    }
    match settlement {
        Settlement::Continue => {
            if send_continuation(env, msg).await {
                Settlement::Ack
            } else {
                Settlement::RetryAfter(UNPERSISTED_RETRY_SECS)
            }
        }
        other => other,
    }
}

async fn send_continuation(env: &Env, msg: &QueueMsg) -> bool {
    match env.queue(INGEST_QUEUE_BINDING) {
        Ok(queue) => {
            match queue
                .send(
                    MessageBuilder::new(msg.clone())
                        .delay_seconds(PROBE_CONTINUATION_DELAY_SECS)
                        .build(),
                )
                .await
            {
                Ok(()) => true,
                Err(_) => {
                    crate::emit(
                        nntune_logging::Level::Error,
                        &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                        "ingest.continuation.enqueue_failed",
                        serde_json::json!({"build_sha": crate::build_sha_from_env(env)}),
                    );
                    false
                }
            }
        }
        Err(_) => {
            crate::emit(
                nntune_logging::Level::Error,
                &nntune_logging::resolve_trace_id(msg.trace_id.as_deref()),
                "ingest.continuation.binding_missing",
                serde_json::json!({"build_sha": crate::build_sha_from_env(env)}),
            );
            false
        }
    }
}

async fn send_to_dlq(env: &Env, entry: &DlqEntry, trace_id: &str) -> bool {
    match env.queue(DLQ_QUEUE_BINDING) {
        Ok(queue) => match queue.send(entry.clone()).await {
            Ok(()) => true,
            Err(_) => {
                crate::emit(
                    nntune_logging::Level::Error,
                    trace_id,
                    "ingest.dlq.send_failed",
                    serde_json::json!({"build_sha": crate::build_sha_from_env(env)}),
                );
                false
            }
        },
        Err(_) => {
            crate::emit(
                nntune_logging::Level::Error,
                trace_id,
                "ingest.dlq.binding_missing",
                serde_json::json!({"build_sha": crate::build_sha_from_env(env)}),
            );
            false
        }
    }
}

fn retry_raw(raw: &worker::RawMessage, seconds: u32) {
    let options = QueueRetryOptionsBuilder::new()
        .with_delay_seconds(seconds)
        .build();
    raw.retry_with_options(&options);
}

async fn process_raw_message(env: &Env, raw: worker::RawMessage) {
    let value = match serde_wasm_bindgen::from_value::<serde_json::Value>(raw.body()) {
        Ok(value) => value,
        Err(_) => {
            retry_raw(&raw, UNPERSISTED_RETRY_SECS);
            return;
        }
    };
    let mut msg = match serde_json::from_value::<QueueMsg>(value) {
        Ok(msg) => msg,
        Err(_) => {
            retry_raw(&raw, UNPERSISTED_RETRY_SECS);
            return;
        }
    };
    if validate_queue_msg(&msg).is_err() {
        retry_raw(&raw, UNPERSISTED_RETRY_SECS);
        return;
    }
    let trace_id = nntune_logging::resolve_trace_id(msg.trace_id.as_deref());
    msg.trace_id = Some(trace_id.clone());
    let build_sha = crate::build_sha_from_env(env);
    crate::emit(
        nntune_logging::Level::Info,
        &trace_id,
        "ingest.job.consumed",
        serde_json::json!({"job_id": msg.job_id, "build_sha": build_sha}),
    );
    match process_message(env, &msg).await {
        Settlement::Ack => raw.ack(),
        Settlement::Continue => retry_raw(&raw, UNPERSISTED_RETRY_SECS),
        Settlement::RetryAfter(seconds) => retry_raw(&raw, seconds),
        Settlement::Quarantine(entry) => {
            if send_to_dlq(env, &entry, &trace_id).await {
                raw.ack()
            } else {
                retry_raw(&raw, UNPERSISTED_RETRY_SECS)
            }
        }
    }
}

#[cfg_attr(feature = "worker-entry", worker::event(queue))]
pub async fn ingest_queue(
    batch: worker::MessageBatch<serde_json::Value>,
    env: Env,
    _ctx: worker::Context,
) -> worker::Result<()> {
    for raw in batch.raw_iter() {
        process_raw_message(&env, raw).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    include!("../tests/fixtures/artwork_prewarm.rs");
    use super::*;
    use crate::dispatch::{build_search_dispatch, build_upload_dispatch};

    fn search_message() -> QueueMsg {
        build_search_dispatch("user_01", "dark side", "vault_idx_01", &[3000], 25, 0).unwrap()
    }

    #[test]
    fn validates_message_identity_and_source_inputs_before_checkpointing() {
        let valid = search_message();
        assert!(validate_queue_msg(&valid).is_ok());

        let mut wrong_user = valid.clone();
        wrong_user.user_id = "other_user".into();
        assert!(validate_queue_msg(&wrong_user).is_err());

        let mut wrong_state = valid.clone();
        wrong_state.state = JobState::Done;
        assert!(validate_queue_msg(&wrong_state).is_err());

        let mut incomplete_search = valid;
        incomplete_search.indexer_ref = None;
        assert!(validate_queue_msg(&incomplete_search).is_err());

        let upload = build_upload_dispatch("user_01", crate::fixtures::SMALL_NZB).unwrap();
        let mut malformed_attribution = upload.clone();
        malformed_attribution.provider_id = Some("not-a-uuid".into());
        assert!(validate_queue_msg(&malformed_attribution).is_err());

        let mut incomplete_upload = upload;
        incomplete_upload.payload_ref = None;
        assert!(validate_queue_msg(&incomplete_upload).is_err());
    }

    #[test]
    fn traced_search_messages_keep_their_identity() {
        let mut traced = search_message();
        traced.trace_id = Some("9f3a1b2c4d5e6f708192a3b4c5d64e6f".into());
        assert!(validate_queue_msg(&traced).is_ok());

        let mut tampered = traced.clone();
        tampered.query = Some("other query".into());
        assert!(validate_queue_msg(&tampered).is_err());

        let mut legacy = search_message();
        assert!(legacy.trace_id.is_none());
        let trace_id = nntune_logging::resolve_trace_id(legacy.trace_id.as_deref());
        legacy.trace_id = Some(trace_id);
        assert!(validate_queue_msg(&legacy).is_ok());
    }

    #[test]
    fn checkpoint_identity_must_match_the_redelivered_message() {
        let msg = search_message();
        let cp = crate::checkpoint::initial(&msg);
        assert!(checkpoint_matches(&msg, &cp));

        let mut other = msg.clone();
        other.job_id = "job_other".into();
        assert!(!checkpoint_matches(&other, &cp));
    }

    #[test]
    fn terminal_replays_settle_without_a_checkpoint_write() {
        let msg = search_message();
        let mut done = crate::checkpoint::initial(&msg);
        done.state = JobState::Done;
        let (persist, settlement) = plan_settlement(&msg, &mut done, Ok(()), false);
        assert!(!persist);
        assert_eq!(settlement, Settlement::Ack);

        let mut failed = crate::checkpoint::initial(&msg);
        failed.state = JobState::Failed;
        failed.failure_code = Some(ERR_PROBE_FAILED.into());
        failed.failure_reason = Some("pool probe unavailable".into());
        let (persist, settlement) = plan_settlement(&msg, &mut failed, Ok(()), false);
        assert!(!persist);
        match settlement {
            Settlement::Quarantine(entry) => assert_eq!(entry.error_code, ERR_PROBE_FAILED),
            other => panic!("failed replay must re-quarantine, got {other:?}"),
        }
    }

    fn verifying_checkpoint(msg: &QueueMsg) -> JobCheckpoint {
        let mut cp = crate::checkpoint::initial(msg);
        cp.state = JobState::Verifying;
        cp
    }

    #[test]
    fn verify_complete_advances_to_matching_and_clears_the_tally() {
        let msg = search_message();
        let mut cp = verifying_checkpoint(&msg);
        cp.probe_tally = Some(crate::probe::ProbeTally::new(1));
        let step =
            apply_verify_outcome(&msg, &mut cp, crate::verify::VerifyOutcome::Complete, true);
        let err = step.expect_err("matching runs on the next delivery");
        assert!(err.transient);
        assert!(err.made_progress);
        assert_eq!(err.code, ERR_MATCH_FAILED);
        assert_eq!(cp.state, JobState::Matching);
        assert!(cp.probe_tally.is_none());
    }

    #[test]
    fn verify_repair_needed_dispatches_through_decide_repair() {
        let msg = search_message();
        let mut cp = verifying_checkpoint(&msg);
        let step = apply_verify_outcome(
            &msg,
            &mut cp,
            crate::verify::VerifyOutcome::RepairNeeded {
                par2_set_id: "ab".repeat(16),
                missing_blocks: 2,
            },
            true,
        );
        let err = step.expect_err("repair runs on the next delivery");
        assert!(err.transient);
        assert!(err.made_progress);
        assert_eq!(err.code, ERR_REPAIR_FAILED);
        assert_eq!(cp.state, JobState::Repairing);
        assert_eq!(cp.repair_rounds, 1);
    }

    #[test]
    fn verify_repair_at_the_round_cap_fails_permanently_without_advancing() {
        let msg = search_message();
        let mut cp = verifying_checkpoint(&msg);
        cp.repair_rounds = MAX_REPAIR_ROUNDS;
        let step = apply_verify_outcome(
            &msg,
            &mut cp,
            crate::verify::VerifyOutcome::RepairNeeded {
                par2_set_id: "ab".repeat(16),
                missing_blocks: 1,
            },
            true,
        );
        let err = step.expect_err("budget spent");
        assert!(!err.transient);
        assert_eq!(err.code, ERR_REPAIR_FAILED);
        assert_eq!(cp.state, JobState::Verifying);
    }

    #[test]
    fn verify_unrecoverable_and_incomplete_never_advance() {
        let msg = search_message();
        let mut cp = verifying_checkpoint(&msg);
        let err = apply_verify_outcome(
            &msg,
            &mut cp,
            crate::verify::VerifyOutcome::Unrecoverable {
                par2_set_id: None,
                missing_blocks: 3,
                size_refused_blocks: 0,
            },
            true,
        )
        .expect_err("unrecoverable");
        assert!(!err.transient);
        assert_eq!(err.code, ERR_VERIFY_FAILED);
        assert_eq!(cp.state, JobState::Verifying);

        let refused = apply_verify_outcome(
            &msg,
            &mut cp,
            crate::verify::VerifyOutcome::Unrecoverable {
                par2_set_id: None,
                missing_blocks: 3,
                size_refused_blocks: 2,
            },
            true,
        )
        .expect_err("size-refused");
        assert!(!refused.transient);
        assert_ne!(
            refused.detail, err.detail,
            "size refusals keep their own reason"
        );
        assert_eq!(cp.state, JobState::Verifying);

        let err = apply_verify_outcome(
            &msg,
            &mut cp,
            crate::verify::VerifyOutcome::Incomplete,
            false,
        )
        .expect_err("incomplete");
        assert!(err.transient);
        assert!(!err.made_progress);
        assert_eq!(err.code, ERR_VERIFY_FAILED);
        assert_eq!(cp.state, JobState::Verifying);

        let err = apply_verify_outcome(
            &msg,
            &mut cp,
            crate::verify::VerifyOutcome::Incomplete,
            true,
        )
        .expect_err("incomplete with progress");
        assert!(err.transient);
        assert!(err.made_progress);
        assert_eq!(err.code, ERR_VERIFY_FAILED);
        assert_eq!(cp.state, JobState::Verifying);
    }

    #[test]
    fn step_completed_done_persists_once_and_acks() {
        let msg = search_message();
        let mut cp = crate::checkpoint::initial(&msg);
        cp.state = JobState::Done;
        let (persist, settlement) = plan_settlement(&msg, &mut cp, Ok(()), true);
        assert!(persist);
        assert_eq!(settlement, Settlement::Ack);
    }

    struct FakeMatchWrite {
        calls: std::cell::RefCell<Vec<&'static str>>,
        fail_meter_stage: Option<&'static str>,
    }

    impl FakeMatchWrite {
        fn new(fail_meter_stage: Option<&'static str>) -> Self {
            Self {
                calls: std::cell::RefCell::new(Vec::new()),
                fail_meter_stage,
            }
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.borrow().clone()
        }
    }

    impl MatchWriteRuntime for FakeMatchWrite {
        async fn resolve(&self, msg: &QueueMsg) -> Result<crate::queue::LibraryWrite, JobError> {
            self.calls.borrow_mut().push("resolve");
            Ok(crate::matching::library_write_for(msg, None, Vec::new()))
        }

        async fn meter_match(&self, _msg: &QueueMsg) -> Result<(), ()> {
            self.calls.borrow_mut().push("meter:match");
            if self.fail_meter_stage == Some("match") {
                return Err(());
            }
            Ok(())
        }

        type Receipt = ();

        async fn upsert(&self, _write: &crate::queue::LibraryWrite) -> Result<(), JobError> {
            self.calls.borrow_mut().push("upsert");
            Ok(())
        }

        async fn meter_write(&self, _msg: &QueueMsg, (): ()) -> Result<(), ()> {
            self.calls.borrow_mut().push("meter:write");
            if self.fail_meter_stage == Some("write") {
                return Err(());
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn matching_entry_meters_match_then_yields_to_transcoding() {
        let msg = search_message();
        let mut cp = crate::checkpoint::initial(&msg);
        cp.state = JobState::Matching;
        let runtime = FakeMatchWrite::new(None);
        let err = run_match_write_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("matching delivery yields to transcoding");
        assert_eq!(err.code, ERR_TRANSCODE_FAILED);
        assert!(err.transient);
        assert!(err.made_progress);
        assert_eq!(runtime.calls(), ["resolve", "meter:match"]);
        assert_eq!(cp.state, JobState::Transcoding);
    }

    #[tokio::test]
    async fn writing_entry_re_resolves_without_re_emitting_match() {
        let msg = search_message();
        let mut cp = crate::checkpoint::initial(&msg);
        cp.state = JobState::Writing;
        let runtime = FakeMatchWrite::new(None);
        run_match_write_with(&runtime, &msg, &mut cp)
            .await
            .expect("writing delivery succeeds");
        assert_eq!(runtime.calls(), ["resolve", "upsert", "meter:write"]);
        assert_eq!(cp.state, JobState::Done);
    }

    #[tokio::test]
    async fn meter_failures_stop_before_the_advance_they_guard() {
        let msg = search_message();
        let mut cp = crate::checkpoint::initial(&msg);
        cp.state = JobState::Matching;
        let runtime = FakeMatchWrite::new(Some("match"));
        let err = run_match_write_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("match meter failure must fail the step");
        assert_eq!(err.code, ERR_MATCH_FAILED);
        assert!(err.transient);
        assert_eq!(runtime.calls(), ["resolve", "meter:match"]);
        assert_eq!(cp.state, JobState::Matching);

        let mut cp = crate::checkpoint::initial(&msg);
        cp.state = JobState::Writing;
        let runtime = FakeMatchWrite::new(Some("write"));
        let err = run_match_write_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("write meter failure must fail the step");
        assert_eq!(err.code, ERR_WRITE_FAILED);
        assert!(err.transient);
        assert_eq!(runtime.calls(), ["resolve", "upsert", "meter:write"]);
        assert_eq!(cp.state, JobState::Writing);
    }

    struct FakeTranscode {
        calls: std::cell::RefCell<Vec<&'static str>>,
        front: crate::transcode::TranscodeCall,
        artifact: Result<Vec<u8>, crate::transcode::ArtifactFetchError>,
        put_ok: bool,
        publish: Result<crate::transcode::PublishOutcome, crate::transcode::PublishError>,
        meter_ok: bool,
        bucket: Result<String, ()>,
    }

    impl FakeTranscode {
        fn succeeding(front: crate::transcode::TranscodeCall, artifact: Vec<u8>) -> Self {
            Self {
                calls: std::cell::RefCell::new(Vec::new()),
                front,
                artifact: Ok(artifact),
                put_ok: true,
                publish: Ok(crate::transcode::PublishOutcome::Published),
                meter_ok: true,
                bucket: Ok("nntunev2-audio-staging".to_string()),
            }
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.borrow().clone()
        }
    }

    impl TranscodeRuntime for FakeTranscode {
        async fn call_front(
            &self,
            _req: &crate::transcode::TranscodeRequest,
        ) -> crate::transcode::TranscodeCall {
            self.calls.borrow_mut().push("front");
            self.front.clone()
        }

        async fn fetch_artifact(
            &self,
            _key: &str,
        ) -> Result<Vec<u8>, crate::transcode::ArtifactFetchError> {
            self.calls.borrow_mut().push("fetch");
            self.artifact.clone()
        }

        async fn put_audio(&self, _key: &str, _bytes: Vec<u8>) -> Result<(), ()> {
            self.calls.borrow_mut().push("put");
            if self.put_ok {
                Ok(())
            } else {
                Err(())
            }
        }

        async fn publish_cache_object(
            &self,
            _publication: &crate::transcode::TranscodePublication,
        ) -> Result<crate::transcode::PublishOutcome, crate::transcode::PublishError> {
            self.calls.borrow_mut().push("publish");
            self.publish
        }

        async fn meter_transcode(&self, _msg: &QueueMsg) -> Result<(), ()> {
            self.calls.borrow_mut().push("meter");
            if self.meter_ok {
                Ok(())
            } else {
                Err(())
            }
        }

        fn audio_bucket(&self) -> Result<String, ()> {
            self.bucket.clone()
        }

        fn now_unix_secs(&self) -> i64 {
            1_721_000_000
        }
    }

    fn transcode_input(msg: &QueueMsg, index: usize) -> crate::transcode::TranscodeInput {
        let component = format!("{index:04}-{}", "a".repeat(64));
        crate::transcode::TranscodeInput {
            file_index: index,
            key: format!("ingest-scratch/{}/r1/in/{component}", msg.job_id),
            sha256: "b".repeat(64),
            size: 512,
            scratch_prefix: format!("ingest-scratch/{}/r1/", msg.job_id),
        }
    }

    fn transcoding_checkpoint(msg: &QueueMsg, inputs: usize) -> JobCheckpoint {
        let mut cp = crate::checkpoint::initial(msg);
        cp.state = JobState::Transcoding;
        cp.transcode_inputs = (0..inputs)
            .map(|index| transcode_input(msg, index))
            .collect();
        cp
    }

    fn completed_call_for(bytes: &[u8]) -> crate::transcode::TranscodeCall {
        crate::transcode::TranscodeCall::Completed {
            artifact_sha256: nntune_core::par2::scratch::sha256_hex(bytes),
            byte_size: bytes.len() as u64,
        }
    }

    #[tokio::test]
    async fn transcode_entry_publishes_one_input_then_yields() {
        let msg = search_message();
        let mut cp = transcoding_checkpoint(&msg, 2);
        let artifact = b"artifact-bytes".to_vec();
        let runtime = FakeTranscode::succeeding(completed_call_for(&artifact), artifact);
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("mid-list delivery yields for the next input");
        assert_eq!(err.code, ERR_TRANSCODE_FAILED);
        assert!(err.transient);
        assert!(err.made_progress);
        assert_eq!(
            runtime.calls(),
            ["front", "fetch", "put", "publish", "meter"]
        );
        assert_eq!(cp.transcode_next, 1);
        assert_eq!(cp.state, JobState::Transcoding);
    }

    #[tokio::test]
    async fn transcode_last_input_advances_to_writing() {
        let msg = search_message();
        let mut cp = transcoding_checkpoint(&msg, 1);
        let artifact = b"artifact-bytes".to_vec();
        let runtime = FakeTranscode::succeeding(completed_call_for(&artifact), artifact);
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("final input advances to writing");
        assert_eq!(err.code, ERR_WRITE_FAILED);
        assert!(err.transient);
        assert!(err.made_progress);
        assert_eq!(cp.transcode_next, 1);
        assert_eq!(cp.state, JobState::Writing);
    }

    #[tokio::test]
    async fn transcode_without_inputs_fails_permanent() {
        let msg = search_message();
        let mut cp = transcoding_checkpoint(&msg, 0);
        let artifact = b"artifact-bytes".to_vec();
        let runtime = FakeTranscode::succeeding(completed_call_for(&artifact), artifact);
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("no inputs is terminal");
        assert_eq!(err.code, ERR_TRANSCODE_FAILED);
        assert!(!err.transient);
        assert!(runtime.calls().is_empty());
    }

    #[tokio::test]
    async fn transcode_front_verdicts_map_to_retry_or_terminal() {
        use crate::transcode::TranscodeCall;

        let msg = search_message();
        let artifact = b"artifact-bytes".to_vec();
        let mut cp = transcoding_checkpoint(&msg, 1);
        let runtime = FakeTranscode::succeeding(TranscodeCall::Retry, artifact.clone());
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("front retry is transient");
        assert_eq!(err.code, ERR_TRANSCODE_FAILED);
        assert!(err.transient);
        assert_eq!(cp.transcode_next, 0);
        let mut cp = transcoding_checkpoint(&msg, 1);
        let runtime = FakeTranscode::succeeding(TranscodeCall::Untranscodable, artifact);
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("untranscodable is terminal");
        assert_eq!(err.code, ERR_TRANSCODE_FAILED);
        assert!(!err.transient);
    }

    #[tokio::test]
    async fn transcode_artifact_fetch_maps_missing_vs_oversize() {
        use crate::transcode::ArtifactFetchError;

        let msg = search_message();
        let artifact = b"artifact-bytes".to_vec();
        let front = completed_call_for(&artifact);
        let mut cp = transcoding_checkpoint(&msg, 1);
        let mut runtime = FakeTranscode::succeeding(front.clone(), artifact.clone());
        runtime.artifact = Err(ArtifactFetchError::Missing);
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("missing artifact is transient");
        assert_eq!(err.code, ERR_TRANSCODE_FAILED);
        assert!(err.transient);
        let mut cp = transcoding_checkpoint(&msg, 1);
        let mut runtime = FakeTranscode::succeeding(front, artifact);
        runtime.artifact = Err(ArtifactFetchError::Oversize);
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("oversize artifact is terminal");
        assert_eq!(err.code, ERR_TRANSCODE_FAILED);
        assert!(!err.transient);
    }

    #[tokio::test]
    async fn transcode_artifact_mismatch_is_terminal_before_any_publish() {
        let msg = search_message();
        let mut cp = transcoding_checkpoint(&msg, 1);
        let runtime = FakeTranscode::succeeding(
            completed_call_for(b"claimed-bytes"),
            b"fetched-bytes".to_vec(),
        );
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("hash mismatch is terminal");
        assert_eq!(err.code, ERR_TRANSCODE_FAILED);
        assert!(!err.transient);
        assert_eq!(runtime.calls(), ["front", "fetch"]);
    }

    #[tokio::test]
    async fn transcode_publish_path_maps_each_failure() {
        use crate::transcode::PublishError;

        let msg = search_message();
        let artifact = b"artifact-bytes".to_vec();
        let mut cp = transcoding_checkpoint(&msg, 1);
        let mut runtime =
            FakeTranscode::succeeding(completed_call_for(&artifact), artifact.clone());
        runtime.bucket = Err(());
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("missing bucket config is transient");
        assert_eq!(err.code, ERR_TRANSCODE_FAILED);
        assert!(err.transient);
        assert_eq!(runtime.calls(), ["front", "fetch"]);
        let mut cp = transcoding_checkpoint(&msg, 1);
        let mut runtime =
            FakeTranscode::succeeding(completed_call_for(&artifact), artifact.clone());
        runtime.put_ok = false;
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("put failure is transient");
        assert!(err.transient);
        assert_eq!(runtime.calls(), ["front", "fetch", "put"]);
        let mut cp = transcoding_checkpoint(&msg, 1);
        let mut runtime =
            FakeTranscode::succeeding(completed_call_for(&artifact), artifact.clone());
        runtime.publish = Err(PublishError::Deterministic);
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("deterministic publish failure is terminal");
        assert!(!err.transient);
        let mut cp = transcoding_checkpoint(&msg, 1);
        let mut runtime = FakeTranscode::succeeding(completed_call_for(&artifact), artifact);
        runtime.publish = Err(PublishError::Transient);
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("transient publish failure retries");
        assert!(err.transient);
    }

    #[tokio::test]
    async fn transcode_meter_failure_retries_the_same_input() {
        let msg = search_message();
        let mut cp = transcoding_checkpoint(&msg, 2);
        let artifact = b"artifact-bytes".to_vec();
        let mut runtime = FakeTranscode::succeeding(completed_call_for(&artifact), artifact);
        runtime.meter_ok = false;
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("meter failure must fail the step");
        assert_eq!(err.code, ERR_TRANSCODE_FAILED);
        assert!(err.transient);
        assert_eq!(cp.transcode_next, 0);
        assert_eq!(
            runtime.calls(),
            ["front", "fetch", "put", "publish", "meter"]
        );
    }

    #[tokio::test]
    async fn transcode_undecidable_input_fails_before_the_front_call() {
        let msg = search_message();
        let mut cp = transcoding_checkpoint(&msg, 1);
        cp.transcode_inputs[0].key = format!("ingest-scratch/{}/r1/in/NOT-A-KEY", msg.job_id);
        let artifact = b"artifact-bytes".to_vec();
        let runtime = FakeTranscode::succeeding(completed_call_for(&artifact), artifact);
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("undecidable input is terminal");
        assert_eq!(err.code, ERR_TRANSCODE_FAILED);
        assert!(!err.transient);
        assert!(runtime.calls().is_empty());
    }

    #[tokio::test]
    async fn transcode_past_end_cursor_replays_the_transition() {
        let msg = search_message();
        let mut cp = transcoding_checkpoint(&msg, 1);
        cp.transcode_next = 1;
        let artifact = b"artifact-bytes".to_vec();
        let runtime = FakeTranscode::succeeding(completed_call_for(&artifact), artifact);
        let err = run_transcode_step_with(&runtime, &msg, &mut cp)
            .await
            .expect_err("past-end cursor converges");
        assert_eq!(err.code, ERR_WRITE_FAILED);
        assert!(err.made_progress);
        assert_eq!(cp.state, JobState::Writing);
        assert!(runtime.calls().is_empty());
    }

    #[test]
    fn edge_publish_forwards_affected_rows_through_cache_object_classifier() {
        let source = include_str!("queue_consumer.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        let edge = production
            .split_once("impl TranscodeRuntime for EdgeTranscode")
            .expect("edge impl must exist")
            .1;
        let body = edge
            .split_once("async fn publish_cache_object(")
            .expect("edge publish must exist")
            .1
            .split_once("async fn meter_transcode")
            .expect("meter_transcode must bound the edge publish")
            .0;
        assert!(
            body.contains("classify_cache_object_rows(affected)"),
            "edge publish must forward the affected-row count through classify_cache_object_rows"
        );
    }

    #[test]
    fn persist_retries_once_after_waiting_out_the_kv_write_window() {
        let delay = persist_retry_delay_ms(1).expect("first failure retries in-invocation");
        assert!(delay > crate::checkpoint::KV_SAME_KEY_WRITE_WINDOW_MS);
        assert_eq!(persist_retry_delay_ms(2), None);
        assert_eq!(persist_retry_delay_ms(0), None);
    }

    #[test]
    fn exhausted_and_permanent_failures_persist_failed_once_then_quarantine() {
        let msg = search_message();
        let mut cp = crate::checkpoint::initial(&msg);
        cp.state = JobState::Searching;
        cp.attempt = MAX_ATTEMPTS;
        let (persist, settlement) = plan_settlement(
            &msg,
            &mut cp,
            Err(JobError::transient(ERR_SEARCH_FAILED, "unavailable")),
            true,
        );
        assert!(persist);
        assert_eq!(cp.state, JobState::Failed);
        assert!(matches!(settlement, Settlement::Quarantine(_)));

        let mut cp = crate::checkpoint::initial(&msg);
        cp.state = JobState::Parsing;
        let (persist, settlement) = plan_settlement(
            &msg,
            &mut cp,
            Err(JobError::permanent(ERR_PARSE_FAILED, "bad nzb")),
            true,
        );
        assert!(persist);
        assert_eq!(cp.state, JobState::Failed);
        assert_eq!(cp.failure_code.as_deref(), Some(ERR_PARSE_FAILED));
        assert!(matches!(settlement, Settlement::Quarantine(_)));
    }

    use crate::pool_probe::PoolProbeError;
    use crate::probe::{ProbeOutcome, ProbeRequest, ProbeTally};

    type ProbeBatches = Vec<Vec<(String, Option<u64>)>>;

    fn probing_setup() -> (QueueMsg, JobCheckpoint, ProbeBatches) {
        let msg = build_upload_dispatch("user_01", crate::fixtures::SMALL_NZB).unwrap();
        let mut cp = crate::checkpoint::initial(&msg);
        cp.state = JobState::Probing;
        let batches = vec![
            vec![("seg-a@synthetic.invalid".to_string(), Some(100))],
            vec![
                ("seg-b@synthetic.invalid".to_string(), Some(200)),
                ("seg-c@synthetic.invalid".to_string(), None),
            ],
        ];
        (msg, cp, batches)
    }

    fn drive_probing<F>(
        msg: &QueueMsg,
        cp: &mut JobCheckpoint,
        batches: &[Vec<(String, Option<u64>)>],
        call: F,
    ) -> Result<u32, JobError>
    where
        F: FnMut(&ProbeRequest) -> Result<ProbeOutcome, PoolProbeError>,
    {
        drive_probing_budgeted(msg, cp, batches, usize::MAX, &|| false, call)
    }

    fn all_present(req: &ProbeRequest) -> Result<ProbeOutcome, PoolProbeError> {
        Ok(ProbeOutcome {
            batch_index: req.batch_index,
            present: req.segment_ids.clone(),
            missing: vec![],
        })
    }

    #[test]
    fn probing_folds_every_pending_batch_and_advances_to_verifying() {
        let (msg, mut cp, batches) = probing_setup();
        let mut asked = Vec::new();
        let mut asked_bytes = Vec::new();
        let missing = drive_probing(&msg, &mut cp, &batches, |req| {
            asked.push(req.batch_index);
            asked_bytes.push(req.segment_bytes.clone());
            if req.batch_index == 1 {
                Ok(ProbeOutcome {
                    batch_index: 1,
                    present: vec![req.segment_ids[0].clone()],
                    missing: vec![req.segment_ids[1].clone()],
                })
            } else {
                all_present(req)
            }
        })
        .expect("both batches answer");
        assert_eq!(asked, vec![0, 1]);
        assert_eq!(asked_bytes, vec![vec![Some(100)], vec![Some(200), None]]);
        assert_eq!(missing, 1);
        assert_eq!(cp.state, JobState::Verifying);
        let tally = cp.probe_tally.as_ref().expect("tally retained");
        assert!(tally.is_complete());
        assert_eq!(tally.missing_segments(), 1);
    }

    #[test]
    fn probing_resumes_skipping_tallied_batches_without_double_counting() {
        let (msg, mut cp, batches) = probing_setup();
        let mut tally = ProbeTally::new(2);
        assert!(tally.record(&ProbeOutcome {
            batch_index: 0,
            present: vec![],
            missing: vec!["seg-a@synthetic.invalid".to_string()],
        }));
        cp.probe_tally = Some(tally);

        let mut asked = Vec::new();
        let missing = drive_probing(&msg, &mut cp, &batches, |req| {
            asked.push(req.batch_index);
            all_present(req)
        })
        .expect("remaining batch answers");
        assert_eq!(asked, vec![1], "tallied batch must not be re-asked");
        assert_eq!(missing, 1, "the earlier gap is counted exactly once");
        assert_eq!(cp.state, JobState::Verifying);
    }

    #[test]
    fn probing_retry_keeps_folded_batches_in_the_checkpoint_to_persist() {
        let (msg, mut cp, batches) = probing_setup();
        let err = drive_probing(&msg, &mut cp, &batches, |req| {
            if req.batch_index == 0 {
                all_present(req)
            } else {
                Err(PoolProbeError::Retry { after_secs: 42 })
            }
        })
        .expect_err("busy pool must surface as a retryable error");
        assert!(err.transient);
        assert_eq!(err.code, ERR_PROBE_FAILED);
        assert_eq!(err.retry_after_secs, Some(42));
        assert_eq!(cp.state, JobState::Probing);
        let tally = cp.probe_tally.as_ref().expect("folded batch kept");
        assert!(tally.missing_by_batch.contains_key(&0));
        assert!(!tally.missing_by_batch.contains_key(&1));

        let (persist, settlement) = plan_settlement(&msg, &mut cp, Err(err), true);
        assert!(persist);
        assert_eq!(settlement, Settlement::RetryAfter(42));
        assert_eq!(cp.attempt, 2);
        assert!(cp
            .probe_tally
            .as_ref()
            .is_some_and(|t| t.missing_by_batch.contains_key(&0)));
    }

    #[test]
    fn probing_refuses_answers_that_do_not_partition_the_request() {
        let (msg, mut cp, batches) = probing_setup();
        let err = drive_probing(&msg, &mut cp, &batches, |req| {
            Ok(ProbeOutcome {
                batch_index: req.batch_index,
                present: vec!["foreign@synthetic.invalid".to_string()],
                missing: vec![],
            })
        })
        .expect_err("a foreign answer must never move the tally");
        assert!(!err.transient);
        assert_eq!(cp.state, JobState::Probing);
        assert_eq!(
            cp.probe_tally.as_ref().map(|t| t.missing_segments()),
            Some(0)
        );
        assert!(cp
            .probe_tally
            .as_ref()
            .is_some_and(|t| t.missing_by_batch.is_empty()));
    }

    #[test]
    fn probing_refuses_an_empty_batch_list_without_a_pool_call() {
        let (msg, mut cp, _) = probing_setup();
        let err = drive_probing(&msg, &mut cp, &[], |_| {
            panic!("an empty parse needs no pool call")
        })
        .expect_err("zero batches can never complete probing");
        assert!(!err.transient);
        assert_eq!(err.code, ERR_PARSE_FAILED);
        assert_eq!(cp.state, JobState::Probing);
        assert!(cp.probe_tally.is_none());
    }

    #[test]
    fn probing_driver_makes_no_pool_call_outside_probing_state() {
        let (msg, mut cp, batches) = probing_setup();
        cp.state = JobState::Verifying;
        let err = drive_probing(&msg, &mut cp, &batches, |_| {
            panic!("no provider connection may be spent outside Probing")
        })
        .expect_err("the driver only runs in Probing");
        assert!(err.transient);
        assert_eq!(cp.state, JobState::Verifying);
        assert!(cp.probe_tally.is_none());
    }

    fn drive_probing_budgeted<F>(
        msg: &QueueMsg,
        cp: &mut JobCheckpoint,
        batches: &[Vec<(String, Option<u64>)>],
        max_batches: usize,
        budget_expired: &dyn Fn() -> bool,
        mut call: F,
    ) -> Result<u32, JobError>
    where
        F: FnMut(&ProbeRequest) -> Result<ProbeOutcome, PoolProbeError>,
    {
        use futures_util::future::FutureExt as _;
        run_probing_batches(msg, cp, batches, max_batches, budget_expired, |req| {
            let result = call(&req);
            async move { result }
        })
        .now_or_never()
        .expect("scripted probe resolves without yielding")
    }

    #[test]
    fn probing_batch_budget_stops_the_delivery_with_progress_kept() {
        let (msg, mut cp, batches) = probing_setup();
        let mut asked = Vec::new();
        let err = drive_probing_budgeted(&msg, &mut cp, &batches, 1, &|| false, |req| {
            asked.push(req.batch_index);
            all_present(req)
        })
        .expect_err("a budget-capped delivery must stop instead of asking every batch");
        assert_eq!(asked, vec![0], "the cap allows exactly one batch");
        assert!(err.transient);
        assert!(err.made_progress, "the folded batch is durable progress");
        assert_eq!(err.code, ERR_PROBE_FAILED);
        assert_eq!(cp.state, JobState::Probing);
        assert!(cp
            .probe_tally
            .as_ref()
            .is_some_and(|t| t.missing_by_batch.contains_key(&0)));

        let attempt_before = cp.attempt;
        let (persist, settlement) = plan_settlement(&msg, &mut cp, Err(err), true);
        assert!(persist);
        assert_eq!(settlement, Settlement::Continue);
        assert_eq!(cp.attempt, attempt_before);

        let missing = drive_probing_budgeted(&msg, &mut cp, &batches, 1, &|| false, |req| {
            assert_eq!(req.batch_index, 1, "only the unprobed batch remains");
            all_present(req)
        })
        .expect("the continuation completes probing");
        assert_eq!(missing, 0);
        assert_eq!(cp.state, JobState::Verifying);
    }

    #[test]
    fn probing_wall_budget_never_stops_before_the_first_fold() {
        let (msg, mut cp, batches) = probing_setup();
        let mut asked = Vec::new();
        let err = drive_probing_budgeted(&msg, &mut cp, &batches, usize::MAX, &|| true, |req| {
            asked.push(req.batch_index);
            all_present(req)
        })
        .expect_err("an expired wall budget stops after the first fold");
        assert_eq!(asked, vec![0]);
        assert!(err.made_progress);
        assert_eq!(cp.state, JobState::Probing);
    }

    #[test]
    fn edge_settlement_pins_hold() {
        let source = include_str!("queue_consumer.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        let followed_by = |anchor: &str, next: &str| {
            production
                .split_once(anchor)
                .is_some_and(|(_, rest)| rest.chars().take(200).collect::<String>().contains(next))
        };
        let pins = [
            (
                "if send_continuation(env, msg).await {",
                "Settlement::Ack\n            } else {",
            ),
            (
                "if send_to_dlq(env, &entry, &trace_id).await {",
                "raw.ack()\n            } else {",
            ),
            (
                "crate::transcode::record_transcode_inputs(",
                "JobError::permanent(",
            ),
            (
                "let Some(par2_set_id) = cp.par2_set_id.clone() else {",
                "JobError::permanent(",
            ),
            (
                "if validate_queue_msg(&msg).is_err() {",
                "let trace_id = nntune_logging::resolve_trace_id(msg.trace_id.as_deref());",
            ),
        ];
        let broken: Vec<_> = pins
            .iter()
            .filter(|(anchor, next)| !followed_by(anchor, next))
            .collect();
        assert!(broken.is_empty(), "edge settlement pins broken: {broken:?}");
    }

    #[test]
    fn edge_upsert_forwards_the_fenced_write_through_upsert_job_result() {
        let source = include_str!("queue_consumer.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        let edge = production
            .split_once("impl MatchWriteRuntime for EdgeMatchWrite")
            .expect("edge impl must exist")
            .1;
        let body = edge
            .split_once("async fn upsert(")
            .expect("edge upsert must exist")
            .1
            .split_once("\nasync fn execute_write_with")
            .expect("execute_write_with must bound the edge impl")
            .0;
        assert!(
            body.contains("upsert_job_result(affected)"),
            "edge upsert must forward the affected-row count through upsert_job_result"
        );
    }

    #[test]
    fn probing_rejects_corrupt_tally_entries() {
        let mut out_of_range = ProbeTally::new(2);
        out_of_range.missing_by_batch.insert(7, 1);
        let other_parse = ProbeTally::new(3);
        for tally in [out_of_range, other_parse] {
            let (msg, mut cp, batches) = probing_setup();
            cp.probe_tally = Some(tally);
            let err = drive_probing(&msg, &mut cp, &batches, |_| {
                panic!("a corrupt tally must stop before any pool call")
            })
            .expect_err("a tally that cannot belong to this parse is corrupt checkpoint state");
            assert!(!err.transient);
            assert_eq!(err.code, ERR_PROBE_FAILED);
        }
    }

    fn refusal_test_meta() -> std::collections::HashMap<String, String> {
        [
            ("sha256", "abc123"),
            ("size", "512"),
            ("crc32", "0"),
            ("missing_blocks", "1"),
            ("size_refused_blocks", "2"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
    }

    #[test]
    fn staged_from_metadata_adopts_a_present_refusal_count() {
        let meta = refusal_test_meta();
        let staged = staged_from_metadata("k", 512, &meta).expect("record must adopt");
        assert_eq!(staged.size_refused_blocks, 2);
        assert_eq!(staged.missing_blocks, 1);
    }

    #[test]
    fn staged_from_metadata_backfills_an_absent_refusal_count_to_zero() {
        let mut meta = refusal_test_meta();
        meta.remove("size_refused_blocks");
        let staged = staged_from_metadata("k", 512, &meta).expect("record must adopt");
        assert_eq!(staged.size_refused_blocks, 0);
        assert_eq!(staged.missing_blocks, 1);
    }

    #[test]
    fn staged_metadata_write_read_round_trips_the_refusal_count() {
        let meta = StagedFile {
            key: "k".into(),
            size: 512,
            sha256: "abc123".into(),
            missing_blocks: 1,
            size_refused_blocks: 2,
            par2_set_id: None,
            spool: Vec::new(),
            crc32: 0,
            missing: false,
        };
        let written = staged_to_metadata(&meta);
        assert_eq!(
            written.get("size_refused_blocks").map(String::as_str),
            Some("2"),
            "the put metadata map must carry the refusal count"
        );
        let adopted = staged_from_metadata("k", 512, &written).expect("written record must adopt");
        assert_eq!(adopted.size_refused_blocks, 2);
        assert_eq!(adopted.missing_blocks, 1);
        assert_eq!(adopted.sha256, "abc123");
    }
}
