use std::collections::HashMap;

use futures_util::lock::Mutex;
use tokio_postgres::types::{FromSql, ToSql, Type};

use super::{
    FulfilmentJob, FulfilmentStore, Origin, State, StoreError, Target, TargetKind, FOLLOW_UP,
    LIVE_PRIORITY,
};
use crate::popular_feed_run::RunLock;
use crate::postgres::{PgConnect, PgQuery};

pub struct PgFulfilmentStore<C> {
    client: Mutex<C>,
    owner: Option<String>,
}

impl<C: PgConnect> PgFulfilmentStore<C> {
    pub fn new(client: C) -> Self {
        Self {
            client: Mutex::new(client),
            owner: None,
        }
    }

    #[cfg(any(
        all(test, feature = "postgres-tests"),
        all(target_arch = "wasm32", feature = "encrypted-upload-caller")
    ))]
    pub(super) fn for_owner(client: C, owner: String) -> Self {
        Self {
            client: Mutex::new(client),
            owner: Some(owner),
        }
    }

    #[cfg(any(
        all(test, feature = "postgres-tests"),
        all(target_arch = "wasm32", feature = "encrypted-upload-caller")
    ))]
    pub(super) async fn follow_up_reasons(
        &self,
        kind: TargetKind,
        mbids: &[&str],
    ) -> Res<super::ready_check::Reasons> {
        let client = self.client.lock().await;
        let jobs = follow_up_jobs(&*client, kind, mbids).await?;
        Ok(jobs.into_iter().map(|(mbid, j)| (mbid, j.reason)).collect())
    }

    #[cfg(any(
        all(test, feature = "postgres-tests"),
        all(target_arch = "wasm32", feature = "encrypted-upload-caller")
    ))]
    pub(super) async fn queue_follow_up(
        &self,
        kind: TargetKind,
        mbid: &str,
        now: i64,
    ) -> Res<bool> {
        let job = super::follow_up(kind, mbid, now);
        if self.insert(&job).await? {
            return Ok(true);
        }
        let mut client = self.client.lock().await;
        let tx = db(client.read_committed().await)?;
        let target = db(serde_json::to_string(&job.target))?;
        db(tx
            .execute_typed(TARGET_LOCK_SQL, &[(&target, Type::TEXT)])
            .await)?;
        let sql = format!(
            "UPDATE fulfilment_jobs SET job = job || jsonb_build_object( \
               'state', jsonb_build_object('state', 'queued'), 'attempts', 0, 'due_at', $3::bigint, \
               'created_at', $3::bigint, 'updated_at', $3::bigint, 'version', version + 1, \
               'last_error', NULL::text, \
               'requeues', {REQUEUES} + (job->'state'->>'reason' <> 'not_on_source')::int) \
             WHERE request_id = $2 AND origin = 'auto-popular' AND state = 'failed' \
               AND ((job->'state'->>'reason' = 'not_on_source' AND due_at <= $3) \
                 OR (job->'state'->>'reason' = ANY($4) AND {REQUEUES} < {REQUEUES_MAX} \
                   AND (job->>'updated_at')::bigint + (3600::bigint << {REQUEUES}) <= $3)) \
               AND NOT EXISTS (SELECT FROM fulfilment_jobs WHERE {TARGET} AND state <> 'failed' \
                 AND NOT (target_kind = 'release' AND state = 'playable'))"
        );
        let params: [Param<'_>; 4] = [
            (&target, Type::TEXT),
            (&job.request_id, Type::TEXT),
            (&now, Type::INT8),
            (&&super::TRANSIENT[..], Type::TEXT_ARRAY),
        ];
        let queued = db(tx.execute_typed(&sql, &params).await)? == 1;
        db(tx.commit().await)?;
        Ok(queued)
    }

    #[cfg(any(
        all(test, feature = "postgres-tests"),
        all(target_arch = "wasm32", feature = "encrypted-upload-caller")
    ))]
    pub(super) async fn recheck_follow_ups(
        &self,
        budget: super::fair_share::SourceBudget,
        now: i64,
    ) -> Res<u32> {
        let sql = format!(
            "SELECT parked.request_id, parked.target_kind, parked.target_mbid FROM fulfilment_jobs parked \
             WHERE parked.request_id LIKE '{FOLLOW_UP}%' AND parked.origin = 'auto-popular' \
               AND parked.state = 'failed' AND parked.job->'state'->>'reason' = 'not_on_source' \
               AND parked.due_at <= $1 AND NOT EXISTS (SELECT FROM fulfilment_jobs other \
                 WHERE other.target_kind = parked.target_kind AND other.state <> 'failed' \
                   AND NOT (other.target_kind = 'release' AND other.state = 'playable') \
                   AND lower(other.target_mbid) = lower(parked.target_mbid)) \
             ORDER BY parked.due_at, parked.request_id LIMIT $2"
        );
        let room = i64::from(self.follow_up_room(budget, now).await?);
        let rows = {
            let client = self.client.lock().await;
            let params: [Param<'_>; 2] = [(&now, Type::INT8), (&room, Type::INT8)];
            db(client.query_typed(&sql, &params).await)?
        };
        let mut queued = 0;
        for (_, target) in admissions(&rows)? {
            queued += u32::from(self.queue_follow_up(target.kind, &target.mbid, now).await?);
        }
        Ok(queued)
    }

    #[cfg(any(
        all(test, feature = "postgres-tests"),
        all(target_arch = "wasm32", feature = "encrypted-upload-caller")
    ))]
    pub(super) async fn follow_up_room(
        &self,
        budget: super::fair_share::SourceBudget,
        now: i64,
    ) -> Res<u32> {
        let hour = now.saturating_sub(3600);
        // Owner-only mode admits just the owner's own requests, and none whose target has a live job.
        let sql = format!(
            "SELECT count(*), count(*) FILTER (WHERE request_id LIKE '{FOLLOW_UP}%'), \
               EXISTS (SELECT FROM track_requests r \
                 JOIN track_request_supporters s ON s.request_id = r.id \
                 JOIN users u ON u.id = s.user_id AND u.deleting_at IS NULL \
                 WHERE r.status = 'open' AND NOT EXISTS \
                   (SELECT FROM fulfilment_job_requests m WHERE m.request_id = r.id) \
                   AND ($2::text IS NULL OR (s.user_id = $2 AND u.role = 'admin' \
                     AND NOT EXISTS (SELECT FROM track_request_supporters other \
                       WHERE other.request_id = r.id AND other.user_id <> $2) \
                     AND NOT EXISTS (SELECT FROM fulfilment_jobs live \
                       WHERE live.target_kind = r.target_kind \
                         AND lower(live.target_mbid) = r.target_mbid \
                         AND live.state NOT IN ('playable', 'failed'))))) \
             FROM fulfilment_jobs WHERE created_at > $1"
        );
        let params: [Param<'_>; 2] = [(&hour, Type::INT8), (&self.owner, Type::TEXT)];
        let client = self.client.lock().await;
        let row = db(client.query_typed_one(&sql, &params).await)?;
        let count = |i| db(u32::try_from(db(row.try_get::<_, i64>(i))?));
        Ok(budget.follow_up_room(count(0)?, count(1)?, db(row.try_get(2))?))
    }

    async fn first(&self, sql: &str, key: &str) -> Result<Option<FulfilmentJob>, StoreError> {
        let client = self.client.lock().await;
        Ok(jobs(&*client, sql, &[(&key, Type::TEXT)]).await?.pop())
    }

    async fn count(&self, sql: &str, params: &[Param<'_>]) -> Result<u32, StoreError> {
        let client = self.client.lock().await;
        let row = db(client.query_typed_one(sql, params).await)?;
        db(u32::try_from(db(row.try_get::<_, i64>(0))?))
    }
}

type Param<'a> = (&'a (dyn ToSql + Sync), Type);
type Res<T> = Result<T, StoreError>;

fn db<T, E>(result: Result<T, E>) -> Result<T, StoreError> {
    result.map_err(|_| StoreError)
}

async fn one<T: for<'a> FromSql<'a>>(pg: &impl PgQuery, sql: &str, p: &[Param<'_>]) -> Res<T> {
    db(db(pg.query_typed_one(sql, p).await)?.try_get(0))
}

async fn jobs(pg: &impl PgQuery, sql: &str, p: &[Param<'_>]) -> Res<Vec<FulfilmentJob>> {
    let rows = db(pg.query_typed(sql, p).await)?;
    let job = |r: &tokio_postgres::Row| db(serde_json::from_str(db(r.try_get(0))?));
    rows.iter().map(job).collect()
}

const TARGET: &str =
    "target_kind = $1::jsonb->>'kind' AND lower(target_mbid) = lower($1::jsonb->>'mbid')";

const OWNER_REQUEST: &str = "fulfilment_jobs.origin = 'human' AND EXISTS ( \
    SELECT FROM track_request_supporters s \
    JOIN track_requests r ON r.id = s.request_id AND r.status = 'open' \
    JOIN users u ON u.id = s.user_id AND u.role = 'admin' AND u.deleting_at IS NULL \
    WHERE s.user_id = $2 AND r.id = fulfilment_jobs.request_id \
      AND r.target_kind = fulfilment_jobs.target_kind \
      AND r.target_mbid = lower(fulfilment_jobs.target_mbid) \
      AND NOT EXISTS (SELECT FROM track_request_supporters other \
                     WHERE other.request_id = r.id AND other.user_id <> $2))";

// The ready check alone queues a failed follow-up again, so the tick leaves it.
fn in_scope() -> String {
    format!(
        "($2::text IS NULL OR priority >= {LIVE_PRIORITY} OR request_id LIKE '{FOLLOW_UP}%' \
          OR ({OWNER_REQUEST})) \
         AND NOT (state = 'failed' AND origin = 'auto-popular' AND request_id LIKE '{FOLLOW_UP}%')"
    )
}

const REQUEUES: &str = "COALESCE((job->>'requeues')::int, 0)";
const REQUEUES_MAX: u32 = 7;

pub(crate) struct FollowUpJob {
    pub reason: Option<String>,
    /// `fetching` or `queued` while a job works on the target or will be tried again.
    /// `None` once nothing more is planned but the weekly look for what the source lacks.
    pub stage: Option<String>,
}

/// What is known about filling each of these gaps. A target without a job is left out: the
/// hourly check queues one when it gets there.
pub(crate) async fn follow_up_jobs(
    pg: &impl PgQuery,
    kind: TargetKind,
    mbids: &[&str],
) -> Res<HashMap<String, FollowUpJob>> {
    let sql = format!(
        "SELECT mbid, CASE WHEN fetching OR queued THEN 'fetch_pending' ELSE reason END, \
           CASE WHEN fetching THEN 'fetching' \
                WHEN queued OR (reason = ANY($3) AND retries AND NOT taken) THEN 'queued' END \
         FROM (SELECT lower(target_mbid) AS mbid, \
             bool_or(state IN ('fetching', 'pulling', 'ingesting')) AS fetching, \
             bool_or(state IN ('queued', 'matching')) AS queued, \
             (array_agg(COALESCE(job->'state'->>'reason', array_to_string(ARRAY(\
                 SELECT jsonb_array_elements_text(job->'state'->'reasons')), ',')) \
               ORDER BY created_at DESC) FILTER (WHERE state IN ('failed', 'needs_review')))[1] AS reason, \
             bool_or(request_id LIKE '{FOLLOW_UP}%' AND origin = 'auto-popular' \
               AND job->'state'->>'reason' = ANY($3) AND {REQUEUES} < {REQUEUES_MAX}) AS retries, \
             bool_or(state <> 'failed') AS taken \
           FROM fulfilment_jobs WHERE target_kind = $2 AND lower(target_mbid) = ANY($1) \
             AND (target_kind = 'recording' OR state NOT IN ('playable', 'failed') \
                  OR request_id LIKE '{FOLLOW_UP}release.%') \
           GROUP BY 1) jobs"
    );
    let params: [Param<'_>; 3] = [
        (&mbids, Type::TEXT_ARRAY),
        (&kind.as_str(), Type::TEXT),
        (&&super::TRANSIENT[..], Type::TEXT_ARRAY),
    ];
    let rows = db(pg.query_typed(&sql, &params).await)?;
    let job = |row: &tokio_postgres::Row| {
        let (reason, stage) = (db(row.try_get(1))?, db(row.try_get(2))?);
        Ok((db(row.try_get(0))?, FollowUpJob { reason, stage }))
    };
    rows.iter().map(job).collect()
}

pub(crate) type OwnerProgress = std::collections::HashMap<String, serde_json::Value>;

const RETRYABLE: &str = "NOT holds_slot AND (state = 'needs_review' OR
    (state = 'failed' AND job->'state'->>'reason' IN ('source_job_failed',
     'target_not_in_mirror', 'album_tracklist_mismatch', 'too_many_files',
     'target_file_missing', 'pull_overdue', 'pull_timed_out', 'rejected_in_review',
     'not_on_source')))";

pub(crate) async fn owner_progress(pg: &impl PgQuery, owner: &str) -> Res<OwnerProgress> {
    let sql = format!(
        "SELECT COALESCE(jsonb_object_agg(request_id, jsonb_build_object('state', state,
             'reason', COALESCE(job->'state'->>'reason', job->'state'->'reasons'->>0, job->>'last_error'),
             'retry_version', CASE WHEN {RETRYABLE} THEN version END)), '{{}}')::text
         FROM fulfilment_jobs WHERE {OWNER_REQUEST} AND request_id IN (
             SELECT request_id FROM track_request_supporters WHERE user_id = $2
             ORDER BY requested_at DESC, request_id COLLATE \"C\" ASC LIMIT $1)"
    );
    let params: [Param<'_>; 2] = [
        (&crate::track_requests::MEMBER_LIST_MAX, Type::INT8),
        (&owner, Type::TEXT),
    ];
    let progress: String = one(pg, &sql, &params).await?;
    db(serde_json::from_str(&progress))
}

/// Queues the owner's stopped request again. Like `insert`, it admits one live job per target,
/// so it changes nothing while another job works on the same target.
pub(crate) async fn retry_owner_request(
    client: &mut impl PgConnect,
    owner: &str,
    id: &str,
    version: u64,
    now: u64,
) -> Res<bool> {
    let version = db(i64::try_from(version))?;
    let now = db(i64::try_from(now))?;
    let tx = db(client.read_committed().await)?;
    let target = "SELECT (job->'target')::text FROM fulfilment_jobs WHERE request_id = $1";
    let Some(row) = db(tx.query_typed_opt(target, &[(&id, Type::TEXT)]).await)? else {
        return Ok(false);
    };
    let target: String = db(row.try_get(0))?;
    db(tx
        .execute_typed(TARGET_LOCK_SQL, &[(&target, Type::TEXT)])
        .await)?;
    let taken = format!(
        "SELECT EXISTS (SELECT FROM fulfilment_jobs WHERE {TARGET} \
           AND state NOT IN ('playable', 'failed') AND request_id <> $2)"
    );
    if one::<bool>(&tx, &taken, &[(&target, Type::TEXT), (&id, Type::TEXT)]).await? {
        return Ok(false);
    }
    let sql = format!(
        "WITH actor AS MATERIALIZED (
             SELECT id FROM users WHERE id = $2 AND role = 'admin' AND deleting_at IS NULL
             FOR SHARE
         )
         UPDATE fulfilment_jobs SET job = job || jsonb_build_object(
             'state', jsonb_build_object('state', 'queued'), 'attempts', 0,
             'due_at', $4, 'updated_at', $4, 'created_at', $4,
             'version', version + 1, 'last_error', NULL::text
         )
         WHERE request_id = $1 AND version = $3 AND {RETRYABLE}
           AND EXISTS (SELECT FROM actor) AND {OWNER_REQUEST}"
    );
    let params: [Param<'_>; 4] = [
        (&id, Type::TEXT),
        (&owner, Type::TEXT),
        (&version, Type::INT8),
        (&now, Type::INT8),
    ];
    let queued = db(tx.execute_typed(&sql, &params).await)? == 1;
    db(tx.commit().await)?;
    Ok(queued)
}

#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
const OWNER_BATCH: i64 = 16;

#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
pub(crate) async fn owner_admissions(pg: &impl PgQuery, owner: &str) -> Res<Vec<(String, Target)>> {
    // Leave out what `insert` would refuse, or 16 blocked requests fill every batch.
    let sql = format!(
        "SELECT r.id, r.target_kind, r.target_mbid FROM track_requests r \
         JOIN track_request_supporters s ON s.request_id = r.id AND s.user_id = $2 \
         JOIN users u ON u.id = s.user_id AND u.role = 'admin' AND u.deleting_at IS NULL \
         WHERE r.status = 'open' AND NOT EXISTS \
             (SELECT FROM fulfilment_job_requests m WHERE m.request_id = r.id) \
           AND NOT EXISTS (SELECT FROM track_request_supporters other \
                           WHERE other.request_id = r.id AND other.user_id <> $2) \
           AND COALESCE((SELECT state IN ('playable', 'failed') OR ({OWNER_REQUEST}) \
             FROM fulfilment_jobs WHERE target_kind = r.target_kind \
               AND lower(target_mbid) = r.target_mbid \
             ORDER BY state IN ('playable', 'failed'), created_at LIMIT 1), true) \
         ORDER BY r.created_at, r.id LIMIT $1"
    );
    let params: [Param<'_>; 2] = [(&OWNER_BATCH, Type::INT8), (&owner, Type::TEXT)];
    admissions(&db(pg.query_typed(&sql, &params).await)?)
}

#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
pub(crate) async fn member_admissions(
    pg: &impl PgQuery,
    budget: super::fair_share::SourceBudget,
    now: i64,
) -> Res<Vec<(String, Target)>> {
    const UNFINISHED: &str = "state NOT IN ('needs_review', 'playable', 'failed')";
    let hour = now.saturating_sub(3600);
    let totals = format!(
        "SELECT count(*) FILTER (WHERE origin = 'human' AND {UNFINISHED}), \
           count(*) FILTER (WHERE created_at > $1) \
         FROM fulfilment_jobs WHERE (origin = 'human' OR request_id LIKE '{FOLLOW_UP}%') \
           AND ({UNFINISHED} OR created_at > $1)"
    );
    let row = db(pg.query_typed_one(&totals, &[(&hour, Type::INT8)]).await)?;
    let count = |i| db(u32::try_from(db(row.try_get::<_, i64>(i))?));
    let room = budget.room(count(0)?, count(1)?);
    if room == 0 {
        return Ok(Vec::new());
    }
    let waiting_sql = "SELECT r.id, r.target_kind, r.target_mbid FROM track_requests r \
         CROSS JOIN LATERAL (SELECT count(*) AS requesters FROM track_request_supporters s \
           JOIN users u ON u.id = s.user_id AND u.deleting_at IS NULL \
           WHERE s.request_id = r.id) c \
         WHERE r.status = 'open' AND c.requesters > 0 AND NOT EXISTS \
           (SELECT FROM fulfilment_job_requests m WHERE m.request_id = r.id) \
         ORDER BY c.requesters DESC, r.created_at, r.id LIMIT $1";
    let limit = i64::from(room);
    let rows = db(pg.query_typed(waiting_sql, &[(&limit, Type::INT8)]).await)?;
    admissions(&rows)
}

#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
fn admissions(rows: &[tokio_postgres::Row]) -> Res<Vec<(String, Target)>> {
    let mut admitted = Vec::with_capacity(rows.len());
    for row in rows {
        let kind: String = db(row.try_get(1))?;
        let kind = db(serde_json::from_value(serde_json::Value::String(kind)))?;
        admitted.push((
            db(row.try_get(0))?,
            Target {
                kind,
                mbid: db(row.try_get(2))?,
            },
        ));
    }
    Ok(admitted)
}

async fn write(pg: &impl PgQuery, job: &FulfilmentJob, update: bool) -> Result<u64, StoreError> {
    let sql = if update {
        "UPDATE fulfilment_jobs SET job = $2::jsonb, holds_slot = $3 \
         WHERE request_id = $1 AND job->'target' = $2::jsonb->'target'"
    } else {
        "INSERT INTO fulfilment_jobs (request_id, job, holds_slot) VALUES ($1, $2::jsonb, $3) \
         ON CONFLICT (request_id) DO NOTHING"
    };
    let doc = db(serde_json::to_string(job))?;
    let slot = job.state.holds_source_slot();
    let params: [Param<'_>; 3] = [
        (&job.request_id, Type::TEXT),
        (&doc, Type::TEXT),
        (&slot, Type::BOOL),
    ];
    db(pg.execute_typed(sql, &params).await)
}

async fn map_request(pg: &impl PgQuery, request_id: &str, job: &str) -> Result<bool, StoreError> {
    let sql = "INSERT INTO fulfilment_job_requests (request_id, job_id) VALUES ($1, $2) \
               ON CONFLICT (request_id) DO NOTHING";
    let params: [Param<'_>; 2] = [(&request_id, Type::TEXT), (&job, Type::TEXT)];
    Ok(db(pg.execute_typed(sql, &params).await)? == 1)
}

const TARGET_LOCK_SQL: &str =
    "SELECT pg_advisory_xact_lock(hashtext('fulfilment_target:' || ($1::jsonb->>'kind') || ':' \
       || lower($1::jsonb->>'mbid')))";

const JOIN_SQL: &str = "UPDATE fulfilment_jobs SET job = job \
     || jsonb_build_object('origin', 'human', 'priority', GREATEST(priority, $2)) \
     || CASE WHEN state = 'fetching' AND NOT holds_slot \
        THEN '{\"state\": {\"state\": \"matching\"}}'::jsonb ELSE '{}'::jsonb END \
     WHERE request_id = $1";

const FULFIL_SQL: &str = "UPDATE track_requests r SET status = 'fulfilled', resolved_at = $2, \
       resolved_by = NULL, revision = r.revision + 1 \
     FROM fulfilment_job_requests m JOIN fulfilment_jobs j ON j.request_id = m.job_id \
     WHERE m.job_id = $1 AND r.id = m.request_id AND r.status = 'open' \
       AND r.target_kind = j.target_kind AND r.target_mbid = lower(j.target_mbid) \
       AND ($3::text IS NULL OR j.priority >= $4 OR (EXISTS (SELECT FROM track_request_supporters s \
           WHERE s.request_id = r.id AND s.user_id = $3) AND NOT EXISTS (SELECT \
           FROM track_request_supporters s WHERE s.request_id = r.id AND s.user_id <> $3))) \
     RETURNING r.id";

const NOTICE_SQL: &str = "INSERT INTO track_request_notices (request_id, user_id, created_at) \
     SELECT s.request_id, s.user_id, $2 FROM track_request_supporters s \
     JOIN users u ON u.id = s.user_id AND u.deleting_at IS NULL WHERE s.request_id = ANY($1) \
       AND ($3::text IS NULL OR s.user_id = $3) \
     FOR KEY SHARE OF s ON CONFLICT (request_id, user_id) DO NOTHING";

impl<C: PgConnect> FulfilmentStore for PgFulfilmentStore<C> {
    async fn insert(&self, job: &FulfilmentJob) -> Result<bool, StoreError> {
        let mut client = self.client.lock().await;
        let tx = db(client.read_committed().await)?;
        let (id, doc) = (&job.request_id, db(serde_json::to_string(&job.target))?);
        let target: [Param<'_>; 1] = [(&doc, Type::TEXT)];
        db(tx.execute_typed(TARGET_LOCK_SQL, &target).await)?;
        let known = "SELECT EXISTS (SELECT 1 FROM fulfilment_jobs WHERE request_id = $1) \
             OR EXISTS (SELECT 1 FROM fulfilment_job_requests WHERE request_id = $1) \
             OR EXISTS (SELECT 1 FROM track_requests WHERE id = $1 AND (target_kind <> \
               $2::jsonb->>'kind' OR target_mbid <> lower($2::jsonb->>'mbid')))";
        if one::<bool>(&tx, known, &[(id, Type::TEXT), (&doc, Type::TEXT)]).await? {
            return Ok(false);
        }
        let newest = format!(
            "SELECT request_id, state IN ('playable', 'failed'), \
                    ($2::text IS NULL OR ({OWNER_REQUEST})) \
             FROM fulfilment_jobs WHERE {TARGET} ORDER BY 2, created_at LIMIT 1 FOR UPDATE"
        );
        let live = match db(tx
            .query_typed_opt(&newest, &[(&doc, Type::TEXT), (&self.owner, Type::TEXT)])
            .await)?
        {
            // The page can be short even after the original release job finished.
            Some(row) if super::is_edition_repair(job) && db(row.try_get::<_, bool>(1))? => None,
            Some(_) if job.origin == Origin::AutoPopular => return Ok(false),
            Some(row) if !db(row.try_get::<_, bool>(1))? => {
                if !db(row.try_get::<_, bool>(2))? {
                    return Ok(false);
                }
                Some(db(row.try_get::<_, String>(0))?)
            }
            _ => None,
        };
        let admitted = match live {
            Some(live) => {
                let params: [Param<'_>; 2] = [(&live, Type::TEXT), (&job.priority, Type::INT2)];
                db(tx.execute_typed(JOIN_SQL, &params).await)?;
                map_request(&tx, id, &live).await?
            }
            None if write(&tx, job, false).await? != 1 => false,
            None if job.origin == Origin::Human => map_request(&tx, id, id).await?,
            None => true,
        };
        if admitted {
            db(tx.commit().await)?;
        }
        Ok(admitted)
    }

    async fn get(&self, request_id: &str) -> Result<Option<FulfilmentJob>, StoreError> {
        let sql = "SELECT job::text FROM fulfilment_jobs WHERE request_id = $1";
        self.first(sql, request_id).await
    }

    async fn job_for_request(&self, request_id: &str) -> Result<Option<FulfilmentJob>, StoreError> {
        let sql = "SELECT job::text FROM fulfilment_jobs WHERE request_id = COALESCE( \
                   (SELECT job_id FROM fulfilment_job_requests WHERE request_id = $1), $1)";
        self.first(sql, request_id).await
    }

    async fn due(&self, now: i64, limit: usize) -> Result<Vec<FulfilmentJob>, StoreError> {
        let sql = format!(
            "SELECT job::text FROM fulfilment_jobs WHERE due_at <= $1 \
                   AND (state NOT IN ('needs_review', 'playable', 'failed') \
                     OR (state = 'failed' AND job->'state'->>'reason' = 'not_on_source')) \
                   AND {} \
                   ORDER BY (holds_slot OR state IN ('pulling', 'ingesting')) DESC, priority DESC, due_at, \
                     created_at, request_id LIMIT $3",
            in_scope()
        );
        let limit = db(i64::try_from(limit))?;
        let client = self.client.lock().await;
        jobs(
            &*client,
            &sql,
            &[
                (&now, Type::INT8),
                (&self.owner, Type::TEXT),
                (&limit, Type::INT8),
            ],
        )
        .await
    }

    async fn has_job_for_target(&self, target: &Target) -> Result<bool, StoreError> {
        let sql = format!("SELECT EXISTS (SELECT 1 FROM fulfilment_jobs WHERE {TARGET})");
        let target = db(serde_json::to_string(target))?;
        let client = self.client.lock().await;
        one(&*client, &sql, &[(&target, Type::TEXT)]).await
    }

    async fn auto_popular_since(&self, since: i64) -> Result<u32, StoreError> {
        let sql = "SELECT count(*) FROM fulfilment_jobs \
                   WHERE request_id LIKE 'auto-popular.%' AND created_at > $1";
        self.count(sql, &[(&since, Type::INT8)]).await
    }

    async fn source_slots_held(&self) -> Result<u32, StoreError> {
        let sql = "SELECT count(*) FROM fulfilment_jobs WHERE holds_slot";
        self.count(sql, &[]).await
    }

    async fn jobs_pulling(&self) -> Result<u32, StoreError> {
        let sql = "SELECT count(*) FROM fulfilment_jobs WHERE state = 'pulling' \
                   AND job->>'last_error' IS DISTINCT FROM 'fulfilment_digest_reserved'";
        self.count(sql, &[]).await
    }

    async fn jobs_waiting_above(&self, priority: i16) -> Result<u32, StoreError> {
        let sql = format!(
            "SELECT count(*) FROM fulfilment_jobs WHERE priority > $1 \
             AND (state IN ('queued', 'matching') OR (state = 'fetching' AND NOT holds_slot)) \
             AND {}",
            in_scope()
        );
        self.count(&sql, &[(&priority, Type::INT2), (&self.owner, Type::TEXT)])
            .await
    }

    async fn find_by_source_job(&self, id: &str) -> Result<Option<FulfilmentJob>, StoreError> {
        if let Some(owner) = &self.owner {
            let sql = format!(
                "SELECT job::text FROM fulfilment_jobs WHERE source_job_id = $1 \
                 AND {} ORDER BY request_id LIMIT 1",
                in_scope()
            );
            let client = self.client.lock().await;
            return Ok(jobs(
                &*client,
                &sql,
                &[(&id, Type::TEXT), (&owner.as_str(), Type::TEXT)],
            )
            .await?
            .pop());
        }
        let sql = "SELECT job::text FROM fulfilment_jobs WHERE source_job_id = $1 \
                   ORDER BY request_id LIMIT 1";
        self.first(sql, id).await
    }

    async fn save(&self, job: &FulfilmentJob, expected_version: u64) -> Result<bool, StoreError> {
        let mut client = self.client.lock().await;
        let tx = db(client.read_committed().await)?;
        let sql = "SELECT job::text FROM fulfilment_jobs WHERE request_id = $1 FOR UPDATE";
        let found = jobs(&tx, sql, &[(&job.request_id, Type::TEXT)]).await?;
        let Some(current) = found.into_iter().next() else {
            return Ok(false);
        };
        let replan = current.state == State::Matching && current.origin != job.origin;
        if current.version != expected_version || replan {
            return Ok(false);
        }
        let human = current.origin == Origin::Human;
        let saved = FulfilmentJob {
            origin: if human { Origin::Human } else { job.origin },
            priority: current.priority.max(job.priority),
            version: expected_version.checked_add(1).ok_or(StoreError)?,
            ..job.clone()
        };
        if write(&tx, &saved, true).await? != 1 {
            return Err(StoreError);
        }
        if job.state == State::Playable && current.state != State::Playable {
            let params: [Param<'_>; 4] = [
                (&job.request_id, Type::TEXT),
                (&job.updated_at, Type::INT8),
                (&self.owner, Type::TEXT),
                (&LIVE_PRIORITY, Type::INT2),
            ];
            let rows = db(tx.query_typed(FULFIL_SQL, &params).await)?;
            let marked: Vec<String> = rows
                .iter()
                .map(|r| db(r.try_get(0)))
                .collect::<Result<_, _>>()?;
            let params: [Param<'_>; 3] = [
                (&marked, Type::TEXT_ARRAY),
                (&job.updated_at, Type::INT8),
                (&self.owner, Type::TEXT),
            ];
            db(tx.execute_typed(NOTICE_SQL, &params).await)?;
        }
        db(tx.commit().await)?;
        Ok(true)
    }
}

impl<C: PgConnect> RunLock for PgFulfilmentStore<C> {
    async fn acquire(&self, holder: &str, now: i64, until: i64) -> Result<bool, StoreError> {
        let sql = "INSERT INTO fulfilment_run_locks (name, holder, expires_at) \
                   VALUES ('popular_feed', $1, $3) ON CONFLICT (name) DO UPDATE \
                   SET holder = EXCLUDED.holder, expires_at = EXCLUDED.expires_at \
                   WHERE fulfilment_run_locks.expires_at <= $2";
        let params: [Param<'_>; 3] = [
            (&holder, Type::TEXT),
            (&now, Type::INT8),
            (&until, Type::INT8),
        ];
        // Read committed: a rival's new lease is re-checked, not a 40001.
        let mut client = self.client.lock().await;
        let tx = db(client.read_committed().await)?;
        let taken = db(tx.execute_typed(sql, &params).await)? == 1;
        db(tx.commit().await)?;
        Ok(taken)
    }

    async fn release(&self, holder: &str) -> Result<(), StoreError> {
        let sql = "DELETE FROM fulfilment_run_locks WHERE name = 'popular_feed' AND holder = $1";
        let client = self.client.lock().await;
        db(client.execute_typed(sql, &[(&holder, Type::TEXT)]).await).map(drop)
    }
}
