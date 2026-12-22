use crate::handlers::{Config, StoreError};
use crate::vault::{self, VaultBlob, VaultError};
use std::collections::HashSet;
use std::fmt;
use std::future::Future;

pub const MAX_BATCH_LIMIT: u32 = 100;

pub const MAX_ROW_ATTEMPTS: u32 = 3;

pub const ROTATION_RUNS_DDL: &str = "CREATE TABLE IF NOT EXISTS rotation_runs (
  id             TEXT PRIMARY KEY,
  env            TEXT NOT NULL,
  from_version   INTEGER NOT NULL,
  to_version     INTEGER NOT NULL,
  cursor         TEXT NULL,
  rows_done      BIGINT NOT NULL DEFAULT 0,
  rows_failed    BIGINT NOT NULL DEFAULT 0,
  rows_deferred  BIGINT NOT NULL DEFAULT 0,
  claims_retried BIGINT NOT NULL DEFAULT 0,
  started_at     BIGINT NOT NULL,
  updated_at     BIGINT NOT NULL,
  finished_at    BIGINT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_rotation_runs_open
  ON rotation_runs (env, to_version) WHERE finished_at IS NULL;";

pub struct RewrapClaim {
    pub user_id: String,
    pub kek_version: u32,
    pub dek_wrapped: String,
    pub dek_wrapped_nonce: String,
}

impl fmt::Debug for RewrapClaim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RewrapClaim")
            .field("user_id", &self.user_id)
            .field("kek_version", &self.kek_version)
            .field("dek_wrapped", &"<redacted>")
            .field("dek_wrapped_nonce", &"<redacted>")
            .finish()
    }
}

impl RewrapClaim {
    fn as_vault_blob(&self) -> VaultBlob {
        VaultBlob {
            kek_version: self.kek_version,
            dek_wrapped_nonce_b64url: self.dek_wrapped_nonce.clone(),
            dek_wrapped_b64url: self.dek_wrapped.clone(),
            payload_nonce_b64url: String::new(),
            payload_b64url: String::new(),
        }
    }
}

pub struct RewrappedEnvelope {
    pub kek_version: u32,
    pub dek_wrapped: String,
    pub dek_wrapped_nonce: String,
}

impl fmt::Debug for RewrappedEnvelope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RewrappedEnvelope")
            .field("kek_version", &self.kek_version)
            .field("dek_wrapped", &"<redacted>")
            .field("dek_wrapped_nonce", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CasRewrapOutcome {
    Rewrapped,
    ClaimLost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecord {
    pub id: String,
    pub env: String,
    pub from_version: u32,
    pub to_version: u32,
    pub cursor: Option<String>,
    pub rows_done: u64,
    pub rows_failed: u64,
    pub rows_deferred: u64,
    pub claims_retried: u64,
    pub started_at: u64,
    pub updated_at: u64,
    pub finished_at: Option<u64>,
}

impl RunRecord {
    pub fn transient(env: &str, from_version: u32, to_version: u32, now_secs: u64) -> Self {
        Self {
            id: String::new(),
            env: env.to_string(),
            from_version,
            to_version,
            cursor: None,
            rows_done: 0,
            rows_failed: 0,
            rows_deferred: 0,
            claims_retried: 0,
            started_at: now_secs,
            updated_at: now_secs,
            finished_at: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewrapParams {
    pub to_version: u32,
    pub batch_limit: u32,
    pub max_batches: u32,
    pub dry_run: bool,
    pub now_secs: u64,
}

impl RewrapParams {
    fn validate(&self, run: &RunRecord) -> Result<(), JobError> {
        if self.batch_limit == 0 || self.batch_limit > MAX_BATCH_LIMIT {
            return Err(JobError::InvalidParams(
                "batch_limit must be within 1..=MAX_BATCH_LIMIT",
            ));
        }
        if self.max_batches == 0 {
            return Err(JobError::InvalidParams("max_batches must be at least 1"));
        }
        if self.to_version == 0 {
            return Err(JobError::InvalidParams("to_version must not be zero"));
        }
        if self.to_version != run.to_version {
            return Err(JobError::InvalidParams(
                "pass target must match its run target",
            ));
        }
        validate_new_run(&run.env, run.from_version, run.to_version)?;
        if run.finished_at.is_some() {
            return Err(JobError::InvalidParams("pass requires an unfinished run"));
        }
        if !self.dry_run && run.id.is_empty() {
            return Err(JobError::InvalidParams(
                "live pass requires a persisted run",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PassReport {
    pub scanned: u64,
    pub done: u64,
    pub failed: u64,
    pub deferred: u64,
    pub retried: u64,
    pub complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobError {
    InvalidParams(&'static str),
    UnknownKekVersion(u32),
    PassAlreadyRunning,
    Store,
    RandomnessUnavailable,
}

impl fmt::Display for JobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidParams(reason) => write!(f, "invalid rewrap params: {reason}"),
            Self::UnknownKekVersion(_) => write!(f, "unknown KEK version"),
            Self::PassAlreadyRunning => write!(f, "rewrap pass already running"),
            Self::Store => write!(f, "rewrap store unavailable"),
            Self::RandomnessUnavailable => write!(f, "secure randomness unavailable"),
        }
    }
}

impl From<StoreError> for JobError {
    fn from(_: StoreError) -> Self {
        Self::Store
    }
}

impl std::error::Error for JobError {}

pub fn validate_new_run(env: &str, from_version: u32, to_version: u32) -> Result<(), JobError> {
    if env.is_empty() {
        return Err(JobError::InvalidParams("run env must name one environment"));
    }
    if to_version == 0 {
        return Err(JobError::InvalidParams("to_version must not be zero"));
    }
    if to_version > i32::MAX as u32 {
        return Err(JobError::InvalidParams(
            "to_version must fit the stored KEK version",
        ));
    }
    if from_version >= to_version {
        return Err(JobError::InvalidParams(
            "from_version must be below to_version",
        ));
    }
    Ok(())
}

pub trait KekSource {
    fn kek(&self, version: u32) -> Option<&[u8; 32]>;
}

impl KekSource for Config {
    fn kek(&self, version: u32) -> Option<&[u8; 32]> {
        self.kek_by_version(version)
    }
}

pub trait RewrapStore {
    fn claim_batch(
        &self,
        to_version: u32,
        after_user_id: Option<&str>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<RewrapClaim>, StoreError>>;
    fn reload_row(
        &self,
        user_id: &str,
    ) -> impl Future<Output = Result<Option<RewrapClaim>, StoreError>>;
    fn cas_rewrap(
        &self,
        user_id: &str,
        captured: &RewrapClaim,
        rewrapped: &RewrappedEnvelope,
        now_secs: u64,
    ) -> impl Future<Output = Result<CasRewrapOutcome, StoreError>>;
    fn open_run(
        &self,
        env: &str,
        from_version: u32,
        to_version: u32,
        now_secs: u64,
    ) -> impl Future<Output = Result<RunRecord, JobError>>;
    fn load_open_run(
        &self,
        env: &str,
        to_version: u32,
    ) -> impl Future<Output = Result<Option<RunRecord>, StoreError>>;
    fn save_progress(&self, run: &RunRecord) -> impl Future<Output = Result<(), StoreError>>;
    fn close_run(
        &self,
        run_id: &str,
        now_secs: u64,
    ) -> impl Future<Output = Result<(), StoreError>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowOutcome {
    Done,
    Failed,
    Deferred,
    Gone,
}

pub async fn run_rewrap_pass(
    store: &impl RewrapStore,
    keks: &impl KekSource,
    run: &mut RunRecord,
    params: &RewrapParams,
) -> Result<PassReport, JobError> {
    params.validate(run)?;
    let new_kek = keks
        .kek(params.to_version)
        .ok_or(JobError::UnknownKekVersion(params.to_version))?;

    let mut report = PassReport::default();
    let mut cursor = run.cursor.clone();
    for _ in 0..params.max_batches {
        let batch = store
            .claim_batch(params.to_version, cursor.as_deref(), params.batch_limit)
            .await?;
        if batch.len() > params.batch_limit as usize {
            return Err(JobError::Store);
        }
        // Reject repeated identities before any CAS write. The store owns
        // the ordering because its collation can differ from Rust's.
        let mut seen = HashSet::with_capacity(batch.len() + 1);
        seen.extend(cursor.as_deref());
        for claim in &batch {
            if claim.user_id.is_empty()
                || !seen.insert(claim.user_id.as_str())
                || claim.kek_version >= params.to_version
            {
                return Err(JobError::Store);
            }
        }
        if batch.is_empty() {
            report.complete = true;
            break;
        }
        let exhausted = batch.len() < params.batch_limit as usize;
        let batch_start = (report.done, report.failed, report.deferred, report.retried);
        for claimed in batch {
            report.scanned += 1;
            let (outcome, last_user, lost_claims) =
                rewrap_one_row(store, keks, new_kek, claimed, params).await?;
            report.retried += lost_claims;
            match outcome {
                RowOutcome::Done => report.done += 1,
                RowOutcome::Failed => report.failed += 1,
                RowOutcome::Deferred => report.deferred += 1,
                RowOutcome::Gone => {}
            }
            cursor = Some(last_user.clone());
            if !params.dry_run {
                run.cursor = Some(last_user);
            }
        }
        if !params.dry_run {
            run.rows_done += report.done - batch_start.0;
            run.rows_failed += report.failed - batch_start.1;
            run.rows_deferred += report.deferred - batch_start.2;
            run.claims_retried += report.retried - batch_start.3;
            run.updated_at = params.now_secs;
            store.save_progress(run).await?;
        }
        if exhausted {
            report.complete = true;
            break;
        }
    }
    Ok(report)
}

async fn rewrap_one_row(
    store: &impl RewrapStore,
    keks: &impl KekSource,
    new_kek: &[u8; 32],
    claimed: RewrapClaim,
    params: &RewrapParams,
) -> Result<(RowOutcome, String, u64), JobError> {
    let mut current = claimed;
    let mut lost_claims = 0;
    for _ in 0..MAX_ROW_ATTEMPTS {
        let old_kek = match keks.kek(current.kek_version) {
            Some(key) => key,
            None => return Ok((RowOutcome::Failed, current.user_id, lost_claims)),
        };
        let rewrapped = match vault::rewrap_dek(
            old_kek,
            new_kek,
            params.to_version,
            &current.user_id,
            &current.as_vault_blob(),
        ) {
            Ok(blob) => RewrappedEnvelope {
                kek_version: params.to_version,
                dek_wrapped: blob.dek_wrapped_b64url,
                dek_wrapped_nonce: blob.dek_wrapped_nonce_b64url,
            },
            Err(VaultError::RandomnessUnavailable) => {
                return Err(JobError::RandomnessUnavailable);
            }
            Err(_) => return Ok((RowOutcome::Failed, current.user_id, lost_claims)),
        };
        if params.dry_run {
            return Ok((RowOutcome::Done, current.user_id, lost_claims));
        }
        match store
            .cas_rewrap(&current.user_id, &current, &rewrapped, params.now_secs)
            .await?
        {
            CasRewrapOutcome::Rewrapped => {
                return Ok((RowOutcome::Done, current.user_id, lost_claims));
            }
            CasRewrapOutcome::ClaimLost => {
                lost_claims += 1;
                match store.reload_row(&current.user_id).await? {
                    None => return Ok((RowOutcome::Gone, current.user_id, lost_claims)),
                    Some(reloaded) if reloaded.user_id != current.user_id => {
                        return Err(JobError::Store);
                    }
                    Some(reloaded) if reloaded.kek_version >= params.to_version => {
                        return Ok((RowOutcome::Gone, current.user_id, lost_claims));
                    }
                    Some(reloaded) => {
                        current = reloaded;
                    }
                }
            }
        }
    }
    Ok((RowOutcome::Deferred, current.user_id, lost_claims))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live_run() -> RunRecord {
        RunRecord {
            id: "run-1".to_string(),
            env: "staging".to_string(),
            from_version: 1,
            to_version: 2,
            cursor: None,
            rows_done: 0,
            rows_failed: 0,
            rows_deferred: 0,
            claims_retried: 0,
            started_at: NOW,
            updated_at: NOW,
            finished_at: None,
        }
    }

    fn live_params() -> RewrapParams {
        RewrapParams {
            to_version: 2,
            batch_limit: MAX_BATCH_LIMIT,
            max_batches: 1,
            dry_run: false,
            now_secs: NOW,
        }
    }

    const NOW: u64 = 1_800_000_000;

    #[test]
    fn params_validate_before_any_claim() {
        assert!(live_params().validate(&live_run()).is_ok());
        for params in [
            RewrapParams {
                batch_limit: 0,
                ..live_params()
            },
            RewrapParams {
                batch_limit: MAX_BATCH_LIMIT + 1,
                ..live_params()
            },
            RewrapParams {
                max_batches: 0,
                ..live_params()
            },
            RewrapParams {
                to_version: 0,
                ..live_params()
            },
            RewrapParams {
                to_version: 3,
                ..live_params()
            },
        ] {
            assert!(
                matches!(
                    params.validate(&live_run()),
                    Err(JobError::InvalidParams(_))
                ),
                "params must be rejected: {params:?}"
            );
        }
        let transient = RunRecord::transient("staging", 1, 2, NOW);
        assert!(matches!(
            live_params().validate(&transient),
            Err(JobError::InvalidParams(_))
        ));
        assert!(RewrapParams {
            dry_run: true,
            ..live_params()
        }
        .validate(&transient)
        .is_ok());
        for run in [
            RunRecord {
                from_version: 2,
                ..live_run()
            },
            RunRecord {
                env: String::new(),
                ..live_run()
            },
        ] {
            assert!(
                matches!(
                    live_params().validate(&run),
                    Err(JobError::InvalidParams(_))
                ),
                "run must be rejected: {run:?}"
            );
        }
    }
}
