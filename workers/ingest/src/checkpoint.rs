use worker::{Env, Result};

use crate::jobs::{validate_job_id, JobCheckpoint, JobState, MAX_ATTEMPTS, MAX_REPAIR_ROUNDS};
use crate::nzb_intake::{MAX_DECLARED_BYTES, MAX_SEGMENTS};
use crate::probe::MAX_PROBE_SEGMENTS;
use crate::queue::QueueMsg;
use crate::retry::redrive_checkpoint;
use crate::verify::{VerifyProgress, MAX_VERIFY_FILES};

const STATE_KV_BINDING: &str = "INGEST_STATE";
pub const CHECKPOINT_TTL_SECS: u64 = 60 * 60 * 24 * 30;
/// Workers KV allows one write per second to the same key.
pub const KV_SAME_KEY_WRITE_WINDOW_MS: u64 = 1_000;

struct CheckpointKey(String);

fn checkpoint_key(job_id: &str) -> Option<CheckpointKey> {
    validate_job_id(job_id).then(|| CheckpointKey(format!("ingest:checkpoint:{job_id}")))
}

pub fn initial(msg: &QueueMsg) -> JobCheckpoint {
    JobCheckpoint {
        job_id: msg.job_id.clone(),
        user_id: msg.user_id.clone(),
        idempotency_key: msg.idempotency_key.clone(),
        source: msg.source,
        state: JobState::Queued,
        attempt: 1,
        repair_rounds: 0,
        probe_tally: None,
        par2_set_id: None,
        missing_blocks: 0,
        failure_code: None,
        failure_reason: None,
        // Queues redeliver the original body unchanged, so attribution is read
        // from the checkpoint after this, never from a redelivered message.
        provider_id: msg.provider_id.clone(),
        transcode_inputs: Vec::new(),
        transcode_next: 0,
        accepted_audio_manifest_v1: None,
    }
}

pub fn admission_write(existing: Option<&JobCheckpoint>, msg: &QueueMsg) -> Option<JobCheckpoint> {
    admission_plan(existing, msg).write
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmissionPlan {
    pub write: Option<JobCheckpoint>,
    pub reenqueue_after_write: bool,
}

pub fn admission_plan(existing: Option<&JobCheckpoint>, msg: &QueueMsg) -> AdmissionPlan {
    match existing {
        None => AdmissionPlan {
            write: Some(initial(msg)),
            reenqueue_after_write: false,
        },
        Some(cp) if is_failed_for(cp, msg) => {
            let mut reset = cp.clone();
            redrive_checkpoint(&mut reset);
            AdmissionPlan {
                write: Some(reset),
                reenqueue_after_write: true,
            }
        }
        Some(_) => AdmissionPlan {
            write: None,
            reenqueue_after_write: false,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayDecision {
    Conflict,
    Queued,
}

pub fn replay_decision(existing: Option<&JobCheckpoint>, msg: &QueueMsg) -> ReplayDecision {
    match existing {
        Some(cp) if is_failed_for(cp, msg) => ReplayDecision::Conflict,
        _ => ReplayDecision::Queued,
    }
}

pub fn is_failed_for(cp: &JobCheckpoint, msg: &QueueMsg) -> bool {
    cp.state == JobState::Failed
        && cp.job_id == msg.job_id
        && cp.user_id == msg.user_id
        && cp.idempotency_key == msg.idempotency_key
        && cp.source == msg.source
}

fn validate_checkpoint(cp: &JobCheckpoint, job_id: &str) -> Result<()> {
    if cp.job_id != job_id || cp.validate_audio_manifest().is_err() {
        return Err(worker::Error::RustError(
            "checkpoint identity mismatch".into(),
        ));
    }
    if !(1..=MAX_ATTEMPTS).contains(&cp.attempt)
        || cp.repair_rounds > MAX_REPAIR_ROUNDS
        || cp.transcode_inputs.len() > MAX_VERIFY_FILES
        || cp.transcode_next > cp.transcode_inputs.len()
        || cp.probe_tally.as_ref().is_some_and(|tally| {
            !(1..=MAX_SEGMENTS.div_ceil(MAX_PROBE_SEGMENTS)).contains(&tally.total_batches)
                || tally.missing_by_batch.iter().any(|(&index, &missing)| {
                    index >= tally.total_batches || missing as usize > MAX_PROBE_SEGMENTS
                })
        })
    {
        return Err(worker::Error::RustError(
            "invalid checkpoint progress".into(),
        ));
    }
    Ok(())
}

// The write ledger owns the pointer to immutable KV snapshots. Epoch zero
// reads the original unversioned key. UPDATE RETURNING bypasses Hyperdrive's
// SELECT cache without creating rows for unknown status requests.
const READ_REVISION: &str = "UPDATE metered_admission SET state = state
    WHERE job_id = $1 AND stage = 'write'
    RETURNING claim_epoch, state = 'queued',
        COALESCE(claimed_at <= now() - $2::bigint * interval '1 second', false)";

const SAVE_REVISION: &str = "INSERT INTO metered_admission
    (job_id, stage, claim_epoch, claimed_at)
    VALUES ($1, 'write', txid_current(), CASE WHEN $3 THEN now() END)
    ON CONFLICT (job_id, stage) DO UPDATE
    SET claim_epoch = EXCLUDED.claim_epoch, claimed_at = EXCLUDED.claimed_at,
        state = CASE WHEN $5::bigint IS NULL THEN metered_admission.state ELSE 'pending' END,
        queued_at = CASE WHEN $5 IS NULL THEN metered_admission.queued_at END
    WHERE metered_admission.claim_epoch = $2 AND
        CASE WHEN $5 IS NULL THEN (metered_admission.state = 'queued') = $4
             ELSE NOT $4 AND metered_admission.claimed_at <= now() - $5 * interval '1 second'
        END
    RETURNING claim_epoch";

// Only a legacy Writing snapshot lacks a ledger row. On conflict the
// existing stamp already belongs to that snapshot and must not move.
const RECORD_WRITE: &str = "INSERT INTO metered_admission
    (job_id, stage, state, queued_at, claimed_at)
    VALUES ($1, 'write', 'queued', now(), CASE WHEN $3 THEN now() END)
    ON CONFLICT (job_id, stage) DO UPDATE SET state = 'queued', queued_at = now()
    WHERE metered_admission.claim_epoch = $2 AND metered_admission.state = 'pending'";

const RELEASE_WRITE: &str = "UPDATE metered_admission SET state = 'pending', queued_at = NULL
    WHERE job_id = $1 AND stage = 'write' AND claim_epoch = $2 AND state = 'queued'";

pub(crate) struct Revision {
    job_id: String,
    epoch: i64,
    state: Option<JobState>,
    retention: Retention,
}

enum Retention {
    Timed,
    Permanent,
    Expired,
}

pub(crate) struct WriteReceipt {
    job_id: String,
    epoch: i64,
}

pub(crate) struct WriteEvent(String);

impl WriteEvent {
    pub(crate) fn for_job(&self, job_id: &str) -> bool {
        self.0 == job_id
    }
}

impl Revision {
    fn restart_after_secs(&self) -> Option<i64> {
        matches!(self.retention, Retention::Expired).then_some(CHECKPOINT_TTL_SECS as i64)
    }

    pub(crate) fn needs_save(&self) -> bool {
        !self.state.is_some_and(crate::jobs::is_terminal)
    }

    fn check_save(&self, checkpoint: &JobCheckpoint) -> Result<()> {
        if self.job_id != checkpoint.job_id
            || self.state == Some(JobState::Done)
            || (self.state == Some(JobState::Failed) && checkpoint.state != JobState::Queued)
        {
            return Err(unavailable());
        }
        Ok(())
    }

    pub(crate) async fn commit_write(
        &self,
        tx: tokio_postgres::Transaction<'_>,
        job_id: &str,
    ) -> std::result::Result<Option<WriteReceipt>, tokio_postgres::Error> {
        let timed = matches!(self.retention, Retention::Timed);
        if self.job_id != job_id
            || self.state != Some(JobState::Writing)
            || tx
                .execute(RECORD_WRITE, &[&job_id, &self.epoch, &timed])
                .await?
                != 1
        {
            return Ok(None);
        }
        tx.commit().await?;
        Ok(Some(WriteReceipt {
            job_id: self.job_id.clone(),
            epoch: self.epoch,
        }))
    }
}

impl WriteReceipt {
    pub(crate) async fn deliver(
        self,
        client: &tokio_postgres::Client,
        send: impl FnOnce(
            crate::MeterStage,
        ) -> std::result::Result<(), crate::metering::MeterWriteError>,
    ) -> std::result::Result<(), ()> {
        if send(crate::MeterStage::Write(WriteEvent(self.job_id.clone()))).is_ok() {
            return Ok(());
        }
        let _ = bounded(async {
            client
                .execute(RELEASE_WRITE, &[&self.job_id, &self.epoch])
                .await
                .map_err(|_| unavailable())
        })
        .await;
        Err(())
    }
}

async fn connect(env: &Env) -> Result<tokio_postgres::Client> {
    crate::library_db_client(env, &nntune_logging::resolve_trace_id(None))
        .await
        .map_err(|_| unavailable())
}

async fn bounded<T>(operation: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    crate::library::with_db_deadline(
        operation,
        worker::Delay::from(std::time::Duration::from_millis(
            crate::library::LIBRARY_DB_DEADLINE_MS,
        )),
        unavailable,
    )
    .await
}

fn unavailable() -> worker::Error {
    worker::Error::RustError("checkpoint unavailable".into())
}

fn restore(cp: &mut JobCheckpoint, written: bool) {
    if written {
        cp.state = JobState::Done;
    }
}

pub async fn get(env: &Env, job_id: &str) -> Result<Option<JobCheckpoint>> {
    Ok(read(env, job_id).await?.1)
}

pub(crate) async fn read(env: &Env, job_id: &str) -> Result<(Revision, Option<JobCheckpoint>)> {
    let key =
        checkpoint_key(job_id).ok_or_else(|| worker::Error::RustError("invalid job id".into()))?;
    let revision = bounded(async {
        let client = connect(env).await?;
        read_revision(&client, job_id).await
    })
    .await?;
    read_snapshot(key, job_id, revision, async |key| get_json(env, key).await).await
}

async fn read_revision(client: &tokio_postgres::Client, job_id: &str) -> Result<(i64, bool, bool)> {
    let row = client
        .query_opt(READ_REVISION, &[&job_id, &(CHECKPOINT_TTL_SECS as i64)])
        .await
        .map_err(|_| unavailable())?;
    Ok(row.map_or((0, false, false), |r| (r.get(0), r.get(1), r.get(2))))
}

async fn read_snapshot(
    CheckpointKey(mut key): CheckpointKey,
    job_id: &str,
    (epoch, written, expired): (i64, bool, bool),
    load: impl AsyncFn(&str) -> Result<Option<JobCheckpoint>>,
) -> Result<(Revision, Option<JobCheckpoint>)> {
    if epoch != 0 {
        key = format!("{key}:{epoch}");
    }
    let mut loaded = load(&key).await?;
    // The ledger can prove the library write before either KV key has Done.
    // Keep the published state on the revision so a replay still owes that save.
    let revision = Revision {
        job_id: job_id.to_owned(),
        epoch,
        state: loaded.as_ref().map(|cp| cp.state),
        // A visible snapshot still owns its epoch even past the SQL deadline.
        retention: match &loaded {
            None if expired => Retention::Expired,
            Some(cp) if retention_ttl_secs(cp).is_none() => Retention::Permanent,
            _ => Retention::Timed,
        },
    };
    if let Some(cp) = &mut loaded {
        validate_checkpoint(cp, job_id)?;
        restore(cp, written);
    } else if (epoch != 0 || written) && !expired {
        // A newly published key may not be visible in this region yet.
        return Err(unavailable());
    }
    Ok((revision, loaded))
}

async fn get_json<T: serde::de::DeserializeOwned>(env: &Env, key: &str) -> Result<Option<T>> {
    let text = env
        .kv(STATE_KV_BINDING)?
        .get(key)
        .text()
        .await
        .map_err(|_| worker::Error::RustError("checkpoint unavailable".into()))?;
    decode_json(text)
}

fn decode_json<T: serde::de::DeserializeOwned>(text: Option<String>) -> Result<Option<T>> {
    // KV's JS JSON decoder passes object keys as strings even for Rust maps
    // keyed by integers. Read using the same JSON codec as the writer.
    text.as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| worker::Error::RustError("invalid stored checkpoint".into()))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Commit {
    Saved,
    Superseded,
}

pub(crate) async fn put(
    env: &Env,
    revision: &Revision,
    checkpoint: &JobCheckpoint,
) -> Result<Commit> {
    let key = checkpoint_key(&checkpoint.job_id)
        .ok_or_else(|| worker::Error::RustError("invalid job id".into()))?;
    validate_checkpoint(checkpoint, &checkpoint.job_id)?;
    revision.check_save(checkpoint)?;
    bounded(async {
        let mut client = connect(env).await?;
        save(
            &mut client,
            revision,
            checkpoint,
            key,
            async |key, json, ttl| put_json(env, key, json, ttl).await,
        )
        .await
    })
    .await
}

async fn save(
    client: &mut tokio_postgres::Client,
    revision: &Revision,
    checkpoint: &JobCheckpoint,
    key: CheckpointKey,
    write: impl AsyncFn(String, &str, Option<u64>) -> Result<()>,
) -> Result<Commit> {
    let tx = client.transaction().await.map_err(|_| unavailable())?;
    let row = tx
        .query_opt(
            SAVE_REVISION,
            &[
                &revision.job_id,
                &revision.epoch,
                &retention_ttl_secs(checkpoint).is_some(),
                &(checkpoint.state == JobState::Done),
                &revision.restart_after_secs(),
            ],
        )
        .await
        .map_err(|_| unavailable())?;
    let Some(row) = row else {
        return Ok(Commit::Superseded);
    };
    publish(key, row.get(0), checkpoint, write, async {
        tx.commit().await.map_err(|_| unavailable())
    })
    .await
}

async fn publish(
    CheckpointKey(key): CheckpointKey,
    epoch: i64,
    checkpoint: &JobCheckpoint,
    write: impl AsyncFn(String, &str, Option<u64>) -> Result<()>,
    commit: impl std::future::Future<Output = Result<()>>,
) -> Result<Commit> {
    let ttl = retention_ttl_secs(checkpoint);
    let json = serde_json::to_string(checkpoint)?;
    write(format!("{key}:{epoch}"), &json, ttl).await?;
    // Keep the row locked until the previous release can read the same job.
    write(key, &json, ttl).await?;
    commit.await?;
    Ok(Commit::Saved)
}

pub fn retention_ttl_secs(checkpoint: &JobCheckpoint) -> Option<u64> {
    checkpoint
        .audio_manifest()
        .is_none()
        .then_some(CHECKPOINT_TTL_SECS)
}

async fn put_json(env: &Env, key: String, json: &str, ttl: Option<u64>) -> Result<()> {
    let store = env.kv(STATE_KV_BINDING)?;
    let mut write = store.put(&key, json.to_string())?;
    if let Some(ttl) = ttl {
        write = write.expiration_ttl(ttl);
    }
    write
        .execute()
        .await
        .map_err(|e| worker::Error::RustError(e.to_string()))
}

fn verify_key(job_id: &str) -> Option<String> {
    validate_job_id(job_id).then(|| format!("ingest:verify:{job_id}"))
}

fn validate_verify_progress(progress: &VerifyProgress) -> Result<()> {
    if !(1..=MAX_REPAIR_ROUNDS + 1).contains(&progress.round)
        || progress
            .staged
            .iter()
            .any(|(&index, staged)| index >= MAX_VERIFY_FILES || staged.spool.len() > MAX_SEGMENTS)
        || progress
            .spool
            .iter()
            .any(|(&index, spool)| index >= MAX_VERIFY_FILES || spool.len() > MAX_SEGMENTS)
        || progress.judging.iter().any(|(&index, cursor)| {
            index >= MAX_VERIFY_FILES
                || cursor.segment > MAX_SEGMENTS
                || cursor.pos > MAX_DECLARED_BYTES
        })
    {
        return Err(worker::Error::RustError("invalid verify progress".into()));
    }
    Ok(())
}

fn resume_verify(loaded: Result<Option<VerifyProgress>>) -> Result<Option<VerifyProgress>> {
    Ok(loaded?.filter(|progress| validate_verify_progress(progress).is_ok()))
}

pub async fn get_verify(env: &Env, job_id: &str) -> Result<Option<VerifyProgress>> {
    let key =
        verify_key(job_id).ok_or_else(|| worker::Error::RustError("invalid job id".into()))?;
    resume_verify(get_json(env, &key).await)
}

pub async fn put_verify(env: &Env, job_id: &str, progress: &VerifyProgress) -> Result<()> {
    let key =
        verify_key(job_id).ok_or_else(|| worker::Error::RustError("invalid job id".into()))?;
    validate_verify_progress(progress)?;
    put_json(
        env,
        key,
        &serde_json::to_string(progress)?,
        Some(CHECKPOINT_TTL_SECS),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::build_search_dispatch;
    use crate::probe::ProbeTally;
    use crate::transcode::TranscodeInput;
    use crate::verify::JudgeCursor;

    fn msg() -> QueueMsg {
        build_search_dispatch("user_01", "dark side", "vault_idx_01", &[3000], 25, 0).unwrap()
    }

    #[test]
    fn admission_write_never_overwrites_active_done_or_foreign_checkpoints() {
        let msg = msg();
        let mut active = initial(&msg);
        active.state = JobState::Probing;
        assert!(admission_write(Some(&active), &msg).is_none());
        active.state = JobState::Done;
        assert!(admission_write(Some(&active), &msg).is_none());
        let mut foreign = initial(&msg);
        foreign.state = JobState::Failed;
        foreign.user_id = "other_user".into();
        assert!(admission_write(Some(&foreign), &msg).is_none());
        assert!(!is_failed_for(&foreign, &msg));
        foreign.user_id = msg.user_id.clone();
        assert!(is_failed_for(&foreign, &msg));
        foreign.state = JobState::Done;
        assert!(!is_failed_for(&foreign, &msg));
    }

    #[test]
    fn admission_plan_only_reenqueues_after_a_failed_reset() {
        let msg = msg();
        let fresh = admission_plan(None, &msg);
        assert!(fresh.write.is_some());
        assert!(!fresh.reenqueue_after_write);

        let mut failed = initial(&msg);
        failed.state = JobState::Failed;
        let reset = admission_plan(Some(&failed), &msg);
        assert_eq!(
            reset.write.as_ref().map(|cp| cp.state),
            Some(JobState::Queued)
        );
        assert!(reset.reenqueue_after_write);

        let mut active = initial(&msg);
        active.state = JobState::Probing;
        let untouched = admission_plan(Some(&active), &msg);
        assert!(untouched.write.is_none());
        assert!(!untouched.reenqueue_after_write);
    }

    #[test]
    fn replay_decision_conflicts_only_on_a_matching_failed_checkpoint() {
        let msg = msg();
        assert_eq!(replay_decision(None, &msg), ReplayDecision::Queued);

        let mut cp = initial(&msg);
        assert_eq!(replay_decision(Some(&cp), &msg), ReplayDecision::Queued);
        cp.state = JobState::Failed;
        assert_eq!(replay_decision(Some(&cp), &msg), ReplayDecision::Conflict);
        cp.user_id = "other_user".into();
        assert_eq!(replay_decision(Some(&cp), &msg), ReplayDecision::Queued);
    }

    #[test]
    fn bounds_preserve_legacy_and_completed_transcode_cursors() {
        let msg = msg();
        let mut legacy = serde_json::to_value(initial(&msg)).unwrap();
        let fields = legacy.as_object_mut().unwrap();
        fields.remove("transcode_next");
        fields.remove("transcode_inputs");
        let mut cp: JobCheckpoint = serde_json::from_value(legacy).unwrap();
        assert!(validate_checkpoint(&cp, &msg.job_id).is_ok());
        assert!(validate_checkpoint(&cp, "other_job").is_err());
        cp.transcode_inputs.push(TranscodeInput {
            file_index: 0,
            key: VerifyProgress::file_key(&msg.job_id, 1, 0, "track.flac"),
            sha256: "a".repeat(64),
            size: 1,
            scratch_prefix: VerifyProgress::scratch_prefix(&msg.job_id, 1),
        });
        cp.state = JobState::Transcoding;
        cp.transcode_next = 1;
        assert!(validate_checkpoint(&cp, &msg.job_id).is_ok());
        cp.transcode_next = usize::MAX;
        assert!(validate_checkpoint(&cp, &msg.job_id).is_err());
        cp.transcode_next = 0;
        cp.transcode_inputs
            .resize(MAX_VERIFY_FILES + 1, cp.transcode_inputs[0].clone());
        assert!(validate_checkpoint(&cp, &msg.job_id).is_err());
    }

    #[test]
    fn bounds_reject_invalid_probe_and_retry_progress() {
        let msg = msg();
        let mut cp = initial(&msg);
        cp.attempt = MAX_ATTEMPTS;
        cp.repair_rounds = MAX_REPAIR_ROUNDS;
        let mut tally = ProbeTally::new(MAX_SEGMENTS.div_ceil(MAX_PROBE_SEGMENTS));
        tally
            .missing_by_batch
            .insert(tally.total_batches - 1, MAX_PROBE_SEGMENTS as u32);
        cp.probe_tally = Some(tally.clone());
        let stored = serde_json::to_string(&cp).unwrap();
        let decoded: JobCheckpoint = decode_json(Some(stored)).unwrap().unwrap();
        assert_eq!(decoded, cp);
        assert!(validate_checkpoint(&cp, &msg.job_id).is_ok());
        let mut corrupt = tally.clone();
        corrupt.total_batches += 1;
        cp.probe_tally = Some(corrupt);
        assert!(validate_checkpoint(&cp, &msg.job_id).is_err());
        for (index, missing) in [(tally.total_batches, 0), (0, u32::MAX)] {
            let mut corrupt = tally.clone();
            corrupt.missing_by_batch.insert(index, missing);
            cp.probe_tally = Some(corrupt);
            assert!(validate_checkpoint(&cp, &msg.job_id).is_err());
        }
        cp.probe_tally = Some(tally);
        cp.repair_rounds += 1;
        assert!(validate_checkpoint(&cp, &msg.job_id).is_err());
        cp.repair_rounds -= 1;
        cp.attempt = 0;
        assert!(validate_checkpoint(&cp, &msg.job_id).is_err());
    }

    #[test]
    fn bounds_verify_storage_recovers_from_invalid_progress() {
        let mut progress = VerifyProgress::new(MAX_REPAIR_ROUNDS + 1);
        let cursor = JudgeCursor {
            segment: 1,
            pos: MAX_DECLARED_BYTES,
            block_index: 1,
            in_block: 0,
            crc32: 0,
            bad: 0,
            fingerprint: "synthetic-fingerprint".into(),
        };
        let resume = |progress: &VerifyProgress| {
            resume_verify(decode_json(Some(serde_json::to_string(progress).unwrap())))
        };
        progress.judging.insert(0, cursor.clone());
        progress.judging.insert(1, cursor.clone());
        assert_eq!(resume(&progress).unwrap(), Some(progress.clone()));
        progress.judging.get_mut(&1).unwrap().pos = u64::MAX;
        assert!(resume(&progress).unwrap().is_none());
        progress.judging.insert(1, cursor);
        progress.spool.insert(MAX_VERIFY_FILES, Vec::new());
        assert!(validate_verify_progress(&progress).is_err());
        progress.spool.clear();
        progress.round = MAX_REPAIR_ROUNDS + 2;
        assert!(resume(&progress).unwrap().is_none());
        assert!(resume_verify(decode_json(Some("malformed".into()))).is_err());
        assert!(resume_verify(Err(worker::Error::RustError(
            "synthetic read failure".into()
        )))
        .is_err());
    }

    #[test]
    fn bounds_storage_entry_points_call_the_progress_guards() {
        let source = include_str!("checkpoint.rs");
        let body = |signature: &str| {
            let (_, tail) = source.split_once(&format!("fn {signature}")).unwrap();
            tail.split_once("\n}\n").unwrap().0
        };
        assert!(body("read(").contains(
            "read_snapshot(key, job_id, revision, async |key| get_json(env, key).await)"
        ));
        assert!(body("read_snapshot(").contains("validate_checkpoint(cp, job_id)?"));
        assert!(body("get_json<").contains(".text()"));
        assert!(body("get_json<").contains("decode_json(text)"));
        assert!(body("put(").contains("validate_checkpoint(checkpoint, &checkpoint.job_id)?"));
        assert!(body("get_verify(").contains("resume_verify(get_json(env, &key).await)"));
        assert!(body("put_verify(").contains("validate_verify_progress(progress)?"));
    }

    #[test]
    fn checkpoint_key_has_exactly_two_writers() {
        let put_call = ["checkpoint", "::put("].concat();
        let store_put = [".put", "(&key"].concat();
        assert_eq!(include_str!("checkpoint.rs").matches(&store_put).count(), 1);
        assert_eq!(include_str!("lib.rs").matches(&put_call).count(), 1);
        assert_eq!(
            include_str!("queue_consumer.rs").matches(&put_call).count(),
            1
        );
        let persist_call = ["match persist", "("].concat();
        assert_eq!(
            include_str!("queue_consumer.rs")
                .matches(&persist_call)
                .count(),
            1
        );
    }

    #[test]
    fn checkpoint_keys_are_scoped_and_job_id_validated() {
        assert_eq!(
            checkpoint_key("job_01-a").unwrap().0,
            "ingest:checkpoint:job_01-a"
        );
        assert!(checkpoint_key("../secret").is_none());
        assert!(checkpoint_key("").is_none());
        assert_eq!(
            verify_key("job_01-a").as_deref(),
            Some("ingest:verify:job_01-a")
        );
        assert!(verify_key("../secret").is_none());
    }
}

#[cfg(test)]
mod replay_write;
#[cfg(test)]
mod rollback;
