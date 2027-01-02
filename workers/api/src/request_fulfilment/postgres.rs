use std::collections::HashMap;

use futures_util::lock::Mutex;
use nntune_music_source::StartId;
use tokio_postgres::types::{FromSql, ToSql, Type};

use super::transitions::RECHECKED;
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
        Ok(jobs.into_iter().map(|(mbid, j)| (mbid, j.0)).collect())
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
               'requeues', {REQUEUES} + (job->'state'->>'reason' <> ALL($5))::int) \
             WHERE request_id = $2 AND origin = 'auto-popular' AND state = 'failed' \
               AND ((job->'state'->>'reason' = ANY($5) AND due_at <= $3) \
                 OR (job->'state'->>'reason' = ANY($4) AND {REQUEUES} < {REQUEUES_MAX} \
                   AND (job->>'updated_at')::bigint + (3600::bigint << {REQUEUES}) <= $3)) \
               AND NOT EXISTS (SELECT FROM fulfilment_jobs WHERE {TARGET} AND state <> 'failed' \
                 AND NOT (target_kind = 'release' AND state = 'playable'))"
        );
        let params: [Param<'_>; 5] = [
            (&target, Type::TEXT),
            (&job.request_id, Type::TEXT),
            (&now, Type::INT8),
            (&&super::TRANSIENT[..], Type::TEXT_ARRAY),
            (&&RECHECKED[..], Type::TEXT_ARRAY),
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
        let room = i64::from(self.follow_up_room(budget, now).await?);
        if room == 0 {
            return Ok(0);
        }
        // Try the same target lock as normal admission, only for the bounded due set.
        // Leave busy targets due and use a fresh snapshot after acquiring the locks.
        let sql = format!(
            "WITH due AS MATERIALIZED ( \
               SELECT parked.request_id, parked.target_kind, parked.target_mbid FROM fulfilment_jobs parked \
               WHERE parked.request_id LIKE '{FOLLOW_UP}%' AND parked.origin = 'auto-popular' \
                 AND parked.state = 'failed' AND parked.job->'state'->>'reason' = ANY($3) \
                 AND parked.due_at <= $1 AND {TARGET_FREE} \
               ORDER BY parked.due_at, parked.request_id LIMIT $2) \
             SELECT request_id, target_kind, target_mbid, CASE WHEN {CANONICAL_FOLLOW_UP} THEN \
               pg_try_advisory_xact_lock(hashtext('{TARGET_LOCK_PREFIX}' || target_kind || ':' || lower(target_mbid))) \
             END AS locked FROM due"
        );
        let mut client = self.client.lock().await;
        let tx = db(client.read_committed().await)?;
        db(tx.set_local_statement_timeout(5_000).await)?;
        let params: [Param<'_>; 3] = [
            (&now, Type::INT8),
            (&room, Type::INT8),
            (&&RECHECKED[..], Type::TEXT_ARRAY),
        ];
        let rows = db(tx.query_typed(&sql, &params).await)?;
        let (mut locked, mut legacy) = (Vec::new(), Vec::new());
        for (row, (id, target)) in rows.iter().zip(admissions(&rows)?) {
            match db(row.try_get("locked"))? {
                Some(true) => locked.push(id),
                Some(false) => {}
                None => legacy.push(target),
            }
        }

        let mut queued = 0;
        if !locked.is_empty() {
            let update = format!(
                "UPDATE fulfilment_jobs parked SET job = parked.job || jsonb_build_object( \
                 'state', jsonb_build_object('state', 'queued'), 'attempts', 0, 'due_at', $1::bigint, \
                 'created_at', $1::bigint, 'updated_at', $1::bigint, 'version', parked.version + 1, \
                 'last_error', NULL::text, 'requeues', {REQUEUES}) \
                 WHERE parked.request_id = ANY($2) AND {CANONICAL_FOLLOW_UP} \
                   AND parked.origin = 'auto-popular' \
                   AND parked.state = 'failed' AND parked.job->'state'->>'reason' = ANY($3) \
                   AND parked.due_at <= $1 AND {TARGET_FREE}"
            );
            queued = db(u32::try_from(db(tx
                .execute_typed(
                    &update,
                    &[
                        (&now, Type::INT8),
                        (&locked, Type::TEXT_ARRAY),
                        (&&RECHECKED[..], Type::TEXT_ARRAY),
                    ],
                )
                .await)?))?;
        }
        db(tx.commit().await)?;
        drop(client);
        // Old noncanonical jobs still follow the original admission path.
        for target in legacy {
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
        // A request waits under the edition its supporter chose, and a reopened delivery waits for
        // an admin. Owner-only mode admits just the owner's own, and none whose target has a live job.
        let sql = format!(
            "SELECT count(*), count(*) FILTER (WHERE request_id LIKE '{FOLLOW_UP}%'), \
               EXISTS (SELECT FROM track_requests r \
                 JOIN track_request_supporters s ON s.request_id = r.id \
                 JOIN users u ON u.id = s.user_id AND u.deleting_at IS NULL \
                 WHERE r.status = 'open' AND r.resolved_by IS NULL AND NOT EXISTS \
                   (SELECT FROM fulfilment_job_requests m WHERE m.request_id = {WORK_ID}) \
                   AND ($2::text IS NULL OR (s.user_id = $2 AND u.role = 'admin' \
                     AND NOT EXISTS (SELECT FROM track_request_supporters other \
                       WHERE other.request_id = r.id AND other.user_id <> $2) \
                     AND NOT EXISTS (SELECT FROM fulfilment_jobs live \
                       WHERE live.target_kind = {WORK_KIND} \
                         AND lower(live.target_mbid) = {WORK_MBID} \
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

    /// Marks each job at its files as paused, so its pull deadline starts again once a tick can
    /// work on it.
    #[cfg(any(
        all(test, feature = "postgres-tests"),
        all(target_arch = "wasm32", feature = "encrypted-upload-caller")
    ))]
    pub(super) async fn pause_pulls(&self) -> Res<u64> {
        let sql = "UPDATE fulfilment_jobs SET job = job \
                     || jsonb_build_object('last_error', $1::text, 'version', version + 1) \
                   WHERE state = 'pulling' AND job->>'last_error' IS DISTINCT FROM $1";
        let client = self.client.lock().await;
        db(client
            .execute_typed(sql, &[(&super::transitions::IMPORTS_PAUSED, Type::TEXT)])
            .await)
    }

    /// Jobs still releasing tracks they published, and jobs waiting at their
    /// files to import. Paused, none is releasing once the imports started
    /// before the pause have drained.
    #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
    pub(crate) async fn import_work(&self) -> Result<(u32, u32), StoreError> {
        let releasing = "SELECT count(*) FROM fulfilment_jobs WHERE state = 'ingesting'";
        let waiting = "SELECT count(*) FROM fulfilment_jobs WHERE state = 'pulling'";
        Ok((
            self.count(releasing, &[]).await?,
            self.count(waiting, &[]).await?,
        ))
    }

    /// Fulfils every open request for these targets that the cron's rule
    /// serves, whether or not it has a job yet or its job is already playable,
    /// and notifies its listeners under the same rule. A delivery the owner
    /// reopened stays open. Returns those requests.
    #[cfg(any(
        all(test, feature = "postgres-tests"),
        all(target_arch = "wasm32", feature = "encrypted-upload-caller")
    ))]
    pub(crate) async fn fulfil_served(
        &self,
        targets: &[Target],
        now: i64,
    ) -> Result<Vec<String>, StoreError> {
        let sql = format!(
            "SELECT r.id, (SELECT lower(t->>'mbid') FROM jsonb_array_elements($1::text::jsonb) t
                            WHERE t->>'kind' = 'release')
             FROM track_requests r WHERE r.status = 'open' AND r.resolved_by IS NULL
               AND {ANY_TARGET} AND {SERVED} ORDER BY r.id FOR UPDATE OF r"
        );
        let targets = db(serde_json::to_string(targets))?;
        let mut client = self.client.lock().await;
        let tx = db(client.read_committed().await)?;
        let marked = fulfil(&tx, &sql, (&targets, Type::TEXT), now, &self.owner).await?;
        db(tx.commit().await)?;
        Ok(marked)
    }

    /// Fulfils every open request the cron's rule serves whose job is already
    /// playable, such as one a member joined, once members are served again,
    /// and notifies its listeners under the same rule. Returns those requests.
    #[cfg(any(
        all(test, feature = "postgres-tests"),
        all(target_arch = "wasm32", feature = "encrypted-upload-caller")
    ))]
    pub(crate) async fn fulfil_playable(&self, now: i64) -> Result<Vec<String>, StoreError> {
        let mut client = self.client.lock().await;
        let tx = db(client.read_committed().await)?;
        let playable: Param<'_> = (&"playable", Type::TEXT);
        let marked = fulfil(&tx, FULFIL_PLAYABLE_SQL, playable, now, &self.owner).await?;
        db(tx.commit().await)?;
        Ok(marked)
    }

    /// The id, title and status of each request for these targets that is
    /// open, or is one of `known`. A delivery reopened by hand reads `reopened`.
    #[cfg(any(
        all(test, feature = "postgres-tests"),
        all(target_arch = "wasm32", feature = "encrypted-upload-caller")
    ))]
    pub(crate) async fn requests_for(
        &self,
        targets: &[Target],
        known: &[String],
    ) -> Result<Vec<(String, String, String)>, StoreError> {
        let sql = format!(
            "SELECT r.id, r.title, CASE WHEN r.status = 'open' AND r.resolved_by IS NOT NULL \
               THEN 'reopened' ELSE r.status END FROM track_requests r \
             WHERE {ANY_TARGET} AND (r.status = 'open' OR r.id = ANY($2)) \
             ORDER BY r.created_at, r.id"
        );
        let targets = db(serde_json::to_string(targets))?;
        let client = self.client.lock().await;
        let params: [Param<'_>; 2] = [(&targets, Type::TEXT), (&known, Type::TEXT_ARRAY)];
        let rows = db(client.query_typed(&sql, &params).await)?;
        let column = |row: &tokio_postgres::Row, i| db(row.try_get::<_, String>(i));
        rows.iter()
            .map(|row| Ok((column(row, 0)?, column(row, 1)?, column(row, 2)?)))
            .collect()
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

fn job(row: &tokio_postgres::Row) -> Res<FulfilmentJob> {
    db(serde_json::from_str(db(row.try_get(0))?))
}

async fn jobs(pg: &impl PgQuery, sql: &str, p: &[Param<'_>]) -> Res<Vec<FulfilmentJob>> {
    let rows = db(pg.query_typed(sql, p).await)?;
    rows.iter().map(job).collect()
}

const TARGET: &str =
    "target_kind = $1::jsonb->>'kind' AND lower(target_mbid) = lower($1::jsonb->>'mbid')";

// One supporter's work `s` on request `r`: the edition they chose, or the target itself.
#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
const WORK_ID: &str = "coalesce(r.id || '.' || s.release_mbid, r.id)";
#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
const WORK_KIND: &str = "CASE WHEN s.release_mbid IS NULL THEN r.target_kind ELSE 'release' END";
#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
const WORK_MBID: &str = "coalesce(s.release_mbid, r.target_mbid)";

const OWNER_REQUEST: &str = "fulfilment_jobs.origin = 'human' AND EXISTS ( \
    SELECT FROM track_request_supporters s \
    JOIN track_requests r ON r.id = s.request_id AND r.status = 'open' \
    JOIN users u ON u.id = s.user_id AND u.role = 'admin' AND u.deleting_at IS NULL \
    WHERE s.user_id = $2 AND coalesce(r.id || '.' || s.release_mbid, r.id) = fulfilment_jobs.request_id \
      AND (CASE WHEN s.release_mbid IS NULL THEN r.target_kind ELSE 'release' END) = fulfilment_jobs.target_kind \
      AND coalesce(s.release_mbid, r.target_mbid) = lower(fulfilment_jobs.target_mbid) \
      AND NOT EXISTS (SELECT FROM track_request_supporters other \
                     WHERE other.request_id = r.id AND other.user_id <> $2))";

// A held job made for a track request is asked about again only while one of
// its requests still waits, so a decline ends the weekly source work and a
// reopen restores it. Feed and follow-up jobs have no request of their own.
const STILL_WANTED: &str = "(NOT EXISTS (SELECT FROM fulfilment_job_requests own \
      WHERE own.request_id = fulfilment_jobs.request_id) \
    OR EXISTS (SELECT FROM fulfilment_job_requests m \
      JOIN track_requests r ON r.id = split_part(m.request_id, '.', 1) \
      JOIN track_request_supporters s ON s.request_id = r.id \
        AND coalesce(r.id || '.' || s.release_mbid, r.id) = m.request_id \
      LEFT JOIN track_request_notices n ON n.request_id = r.id AND n.user_id = s.user_id \
      WHERE m.job_id = fulfilment_jobs.request_id AND n.user_id IS NULL \
        AND r.status = 'open' AND r.resolved_by IS NULL))";

// The ready check alone queues a failed follow-up again, so the tick leaves it.
fn in_scope() -> String {
    format!(
        "($2::text IS NULL OR priority >= {LIVE_PRIORITY} OR request_id LIKE '{FOLLOW_UP}%' \
          OR ({OWNER_REQUEST})) \
         AND NOT (state = 'failed' AND origin = 'auto-popular' AND request_id LIKE '{FOLLOW_UP}%')"
    )
}

const REQUEUES: &str = "COALESCE((job->>'requeues')::int, 0)";
const REQUEUES_MAX: &str = "7";

/// The reason and the stage of the work on each of these gaps. The stage is `fetching` or
/// `queued` while a job works on the target or will be tried again, and `None` once nothing
/// more is planned but the weekly look for what the source lacks. A target without a job is
/// left out: the hourly check queues one when it gets there.
pub(crate) async fn follow_up_jobs(
    pg: &impl PgQuery,
    kind: TargetKind,
    mbids: &[&str],
) -> Res<HashMap<String, (Option<String>, Option<String>)>> {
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
        let known = (db(row.try_get(1))?, db(row.try_get(2))?);
        Ok((db(row.try_get(0))?, known))
    };
    rows.iter().map(job).collect()
}

pub(crate) type OwnerProgress = std::collections::HashMap<String, serde_json::Value>;

const RETRYABLE: &str = "NOT holds_slot AND (state = 'needs_review' OR
    (state = 'failed' AND job->'state'->>'reason' IN ('source_job_failed',
     'target_not_in_mirror', 'album_tracklist_mismatch', 'too_many_files',
     'target_file_missing', 'pull_overdue', 'pull_timed_out', 'rejected_in_review',
     'not_on_source', 'fulfilment_invalid_flac', 'fulfilment_unreadable_tags',
     'fulfilment_occurrence_unconfirmed', 'source_job_mismatch')))";

pub(crate) async fn owner_progress(pg: &impl PgQuery, owner: &str) -> Res<OwnerProgress> {
    let sql = format!(
        "SELECT COALESCE(jsonb_object_agg(split_part(request_id, '.', 1), jsonb_build_object('state', state,
             'reason', COALESCE(job->'state'->>'reason', job->'state'->'reasons'->>0, job->>'last_error'),
             'retry_version', CASE WHEN {RETRYABLE} THEN version END)), '{{}}')::text
         FROM fulfilment_jobs WHERE {OWNER_REQUEST}
           AND (state <> 'playable' OR position('.' in request_id) = 0)
           AND split_part(request_id, '.', 1) IN (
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
    let lookup = format!(
        "SELECT request_id, (job->'target')::text FROM fulfilment_jobs \
         WHERE split_part(request_id, '.', 1) = $1 AND version = $3 AND {RETRYABLE} \
           AND {OWNER_REQUEST}"
    );
    let Some(row) = db(tx
        .query_typed_opt(
            &lookup,
            &[
                (&id, Type::TEXT),
                (&owner, Type::TEXT),
                (&version, Type::INT8),
            ],
        )
        .await)?
    else {
        return Ok(false);
    };
    let job_id: String = db(row.try_get(0))?;
    let target: String = db(row.try_get(1))?;
    db(tx
        .execute_typed(TARGET_LOCK_SQL, &[(&target, Type::TEXT)])
        .await)?;
    if has_live_peer(&tx, &target, &job_id).await? {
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
        (&job_id, Type::TEXT),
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
        "SELECT {WORK_ID}, {WORK_KIND}, {WORK_MBID} FROM track_requests r \
         JOIN track_request_supporters s ON s.request_id = r.id AND s.user_id = $2 \
         JOIN users u ON u.id = s.user_id AND u.role = 'admin' AND u.deleting_at IS NULL \
         WHERE r.status = 'open' AND r.resolved_by IS NULL AND NOT EXISTS \
             (SELECT FROM fulfilment_job_requests m WHERE m.request_id = {WORK_ID}) \
           AND NOT EXISTS (SELECT FROM track_request_supporters other \
                           WHERE other.request_id = r.id AND other.user_id <> $2) \
           AND COALESCE((SELECT state IN ('playable', 'failed') OR ({OWNER_REQUEST}) \
             FROM fulfilment_jobs WHERE target_kind = {WORK_KIND} \
               AND lower(target_mbid) = {WORK_MBID} \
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
    // Rank each outstanding choice by its own supporters. For a shared
    // recording, measure age from the first supporter of that choice.
    let waiting_sql = "SELECT coalesce(r.id || '.' || s.release_mbid, r.id) AS work,
             CASE WHEN s.release_mbid IS NULL THEN r.target_kind ELSE 'release' END,
             coalesce(s.release_mbid, r.target_mbid)
         FROM track_requests r JOIN track_request_supporters s ON s.request_id = r.id
         JOIN users u ON u.id = s.user_id AND u.deleting_at IS NULL
         WHERE r.status = 'open' AND r.resolved_by IS NULL
           AND NOT EXISTS (SELECT FROM track_request_notices n
             WHERE n.request_id = r.id AND n.user_id = s.user_id)
           AND NOT EXISTS (SELECT FROM fulfilment_job_requests m
             WHERE m.request_id = coalesce(r.id || '.' || s.release_mbid, r.id))
         GROUP BY r.id, s.release_mbid
         ORDER BY count(*) DESC,
           CASE WHEN EXISTS (SELECT FROM track_request_supporters chosen
                   WHERE chosen.request_id = r.id AND chosen.release_mbid IS NOT NULL)
                THEN min(s.requested_at) ELSE r.created_at END,
           r.id, s.release_mbid LIMIT $1";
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

macro_rules! target_lock_prefix {
    () => {
        "fulfilment_target:"
    };
}
#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
const TARGET_LOCK_PREFIX: &str = target_lock_prefix!();
const TARGET_LOCK_SQL: &str = concat!(
    "SELECT pg_advisory_xact_lock(hashtext('",
    target_lock_prefix!(),
    "' || ($1::jsonb->>'kind') || ':' || lower($1::jsonb->>'mbid')))"
);
#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
const CANONICAL_FOLLOW_UP: &str =
    "request_id = 'follow-up.' || target_kind || '.' || lower(target_mbid)";
#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
const TARGET_FREE: &str = "NOT EXISTS (SELECT FROM fulfilment_jobs other \
    WHERE other.target_kind = parked.target_kind AND other.state <> 'failed' \
      AND NOT (other.target_kind = 'release' AND other.state = 'playable') \
      AND lower(other.target_mbid) = lower(parked.target_mbid))";

async fn has_live_peer(pg: &impl PgQuery, target: &str, id: &str) -> Res<bool> {
    let sql = format!(
        "SELECT EXISTS (SELECT FROM fulfilment_jobs WHERE {TARGET} \
           AND state NOT IN ('playable', 'failed') AND request_id <> $2)"
    );
    one(pg, &sql, &[(&target, Type::TEXT), (&id, Type::TEXT)]).await
}

const JOIN_SQL: &str = "UPDATE fulfilment_jobs SET job = job \
     || jsonb_build_object('origin', 'human', 'priority', GREATEST(priority, $2)) \
     || CASE WHEN state = 'fetching' AND NOT holds_slot \
        THEN '{\"state\": {\"state\": \"matching\"}}'::jsonb ELSE '{}'::jsonb END \
     WHERE request_id = $1";

/// Whether the cron's rule serves open request `r`: every request while members
/// are served (`$2` NULL), otherwise one at live priority (`$3`) or the owner's alone.
macro_rules! served {
    () => {
        "($2::text IS NULL OR EXISTS (SELECT FROM fulfilment_job_requests m \
       JOIN fulfilment_jobs j ON j.request_id = m.job_id \
       WHERE m.request_id = r.id AND j.priority >= $3) \
     OR (EXISTS (SELECT FROM track_request_supporters s WHERE s.request_id = r.id AND s.user_id = $2) \
       AND NOT EXISTS (SELECT FROM track_request_supporters s \
         WHERE s.request_id = r.id AND s.user_id <> $2)))"
    };
}
#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
const SERVED: &str = served!();

// A supporter can select a release of a recording. The public request stays
// shared, but each such release has a separate work key. Public request ids
// never contain dots. Plain recording and album keys stay unchanged.
macro_rules! fulfil_sql {
    ($jobs:literal) => {
        concat!(
            "SELECT r.id, CASE WHEN j.target_kind = 'release' THEN lower(j.target_mbid) END
         FROM fulfilment_job_requests m JOIN fulfilment_jobs j ON j.request_id = m.job_id
         JOIN track_requests r ON r.id = split_part(m.request_id, '.', 1)
         WHERE ",
            $jobs,
            " AND r.status = 'open' AND r.resolved_by IS NULL AND ",
            served!(),
            "
           AND ((m.request_id = r.id AND r.target_kind = j.target_kind
                 AND r.target_mbid = lower(j.target_mbid))
             OR (r.target_kind = 'recording' AND j.target_kind = 'release'
                 AND m.request_id = r.id || '.' || lower(j.target_mbid)))
         ORDER BY r.id FOR UPDATE OF r"
        )
    };
}
const FULFIL_JOB_SQL: &str = fulfil_sql!("m.job_id = $1");
#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
const FULFIL_PLAYABLE_SQL: &str = fulfil_sql!("j.state = $1");

// Require the actual recording on the published release. A held track has
// a negative sequence. Older supporters have no disc/track selection.
macro_rules! published {
    () => {
        "EXISTS (
    SELECT FROM public.tracks t JOIN public.catalogue_s3_sources src ON src.track_id = t.id
    WHERE src.accepted_seq > 0 AND t.duration_ms > 0 AND t.mbid = r.target_mbid::uuid
      AND t.release_id = s.release_mbid::uuid
      AND (to_jsonb(s)->>'medium_no' IS NULL OR
           (t.medium_no, t.track_no) = ((to_jsonb(s)->>'medium_no')::int, (to_jsonb(s)->>'track_no')::int)))"
    };
}
pub(crate) use published;

const NOTICE_SQL: &str = concat!(
    "INSERT INTO track_request_notices (request_id, user_id, created_at)
         SELECT s.request_id, s.user_id, $2 FROM unnest($1::text[], $4::text[]) d(id, release)
         JOIN track_requests r ON r.id = d.id
         JOIN track_request_supporters s ON s.request_id = r.id
         JOIN users u ON u.id = s.user_id AND u.deleting_at IS NULL
         WHERE ($3::text IS NULL OR s.user_id = $3)
           AND (s.release_mbid IS NULL OR (s.release_mbid = d.release AND ",
    published!(),
    "))
         FOR KEY SHARE OF s ON CONFLICT (request_id, user_id) DO NOTHING"
);

// Lock requests in a stable order before reading supporters. At READ COMMITTED
// the next statement sees joins and notices that committed while we waited.
// A notice is the durable, unique receipt for that supporter. Close the parent
// only after the last choice has arrived, in this same transaction.
async fn fulfil(
    pg: &impl PgQuery,
    sql: &str,
    selected: Param<'_>,
    now: i64,
    owner: &Option<String>,
) -> Res<Vec<String>> {
    let params: [Param<'_>; 3] = [selected, (owner, Type::TEXT), (&LIVE_PRIORITY, Type::INT2)];
    let rows = db(pg.query_typed(sql, &params).await)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut ids = Vec::<String>::new();
    let mut releases = Vec::<Option<String>>::new();
    for row in rows {
        ids.push(db(row.try_get(0))?);
        releases.push(db(row.try_get(1))?);
    }
    let params: [Param<'_>; 4] = [
        (&ids, Type::TEXT_ARRAY),
        (&now, Type::INT8),
        (owner, Type::TEXT),
        (&releases, Type::TEXT_ARRAY),
    ];
    // The publication overlay is absent in installations without imports.
    let choices = "SELECT to_regclass('public.catalogue_s3_sources') IS NOT NULL
                   AND EXISTS (SELECT FROM track_request_supporters
                   WHERE request_id = ANY($1) AND release_mbid IS NOT NULL)";
    if one::<bool>(pg, choices, &params[..1]).await? {
        db(pg.execute_typed(NOTICE_SQL, &params).await)?;
    } else {
        let notice = NOTICE_SQL.replace(published!(), "FALSE");
        db(pg.execute_typed(&notice, &params).await)?;
    }
    let close = "UPDATE track_requests r SET status = 'fulfilled', resolved_at = $2,
                   resolved_by = NULL, revision = revision + 1
                 WHERE r.id = ANY($1) AND r.status = 'open' AND r.resolved_by IS NULL
                   AND NOT EXISTS (
                     SELECT FROM track_request_supporters s JOIN users u ON u.id = s.user_id
                     WHERE s.request_id = r.id AND s.release_mbid IS NOT NULL AND u.deleting_at IS NULL
                       AND NOT EXISTS (SELECT FROM track_request_notices n
                         WHERE n.request_id = s.request_id AND n.user_id = s.user_id))
                 RETURNING r.id";
    db(pg.query_typed(close, &params[..2]).await)?
        .iter()
        .map(|row| db(row.try_get(0)))
        .collect()
}

#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
const ANY_TARGET: &str = "(r.target_kind, r.target_mbid) IN \
     (SELECT t->>'kind', lower(t->>'mbid') FROM jsonb_array_elements($1::text::jsonb) t)";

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
        // Leave blocked restarts out of the batch. Save checks again under the target lock.
        let rechecked = RECHECKED.map(|reason| format!("'{reason}'")).join(", ");
        let sql = format!(
            "SELECT job::text FROM fulfilment_jobs WHERE due_at <= $1 \
                   AND (state NOT IN ('needs_review', 'playable', 'failed') \
                     OR (state = 'failed' AND job->'state'->>'reason' IN ({rechecked}) \
                       AND {STILL_WANTED} AND NOT EXISTS (SELECT FROM fulfilment_jobs live \
                         WHERE live.target_kind = fulfilment_jobs.target_kind \
                           AND lower(live.target_mbid) = lower(fulfilment_jobs.target_mbid) \
                           AND live.state NOT IN ('playable', 'failed')))) \
                   AND {} \
                   ORDER BY (holds_slot OR state IN ('pulling', 'ingesting')) DESC, priority DESC, due_at, \
                     created_at, request_id LIMIT $3",
            in_scope()
        );
        let limit = db(i64::try_from(limit))?;
        let client = self.client.lock().await;
        let params: [Param<'_>; 3] = [
            (&now, Type::INT8),
            (&self.owner, Type::TEXT),
            (&limit, Type::INT8),
        ];
        let rows = db(client.query_typed(&sql, &params).await)?;
        // A job this version cannot read keeps its row; the rest still run.
        let readable = |row| {
            let read = job(row);
            #[cfg(target_arch = "wasm32")]
            if read.is_err() {
                ::worker::console_error!("request fulfilment job unreadable");
            }
            read.ok()
        };
        Ok(rows.iter().filter_map(readable).collect())
    }

    async fn still_wanted(&self, request_id: &str) -> Result<bool, StoreError> {
        let sql = format!("SELECT {STILL_WANTED} FROM fulfilment_jobs WHERE request_id = $1");
        let client = self.client.lock().await;
        one(&*client, &sql, &[(&request_id, Type::TEXT)]).await
    }

    async fn has_job_for_target(&self, target: &Target) -> Result<bool, StoreError> {
        let sql = format!("SELECT EXISTS (SELECT 1 FROM fulfilment_jobs WHERE {TARGET})");
        let target = db(serde_json::to_string(target))?;
        let client = self.client.lock().await;
        one(&*client, &sql, &[(&target, Type::TEXT)]).await
    }

    async fn unfinished_for(&self, targets: &[Target]) -> Result<Vec<FulfilmentJob>, StoreError> {
        let sql = "SELECT job::text FROM fulfilment_jobs WHERE state <> 'playable' \
                   AND (target_kind, lower(target_mbid)) IN (SELECT t->>'kind', lower(t->>'mbid') \
                     FROM jsonb_array_elements($1::text::jsonb) t) ORDER BY request_id";
        let targets = db(serde_json::to_string(targets))?;
        let client = self.client.lock().await;
        jobs(&*client, sql, &[(&targets, Type::TEXT)]).await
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

    async fn source_starts(&self) -> Result<Vec<StartId>, StoreError> {
        let sql = "SELECT job->>'source_start' FROM fulfilment_jobs WHERE job ? 'source_start'";
        let client = self.client.lock().await;
        let rows = db(client.query_typed(sql, &[]).await)?;
        rows.iter()
            .map(|row| db(StartId::parse(db(row.try_get(0))?)))
            .collect()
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
        // A save into a live state can restart a parked job. Match admission's
        // lock order and read peers in a separate statement after taking the lock.
        let live = !matches!(job.state, State::Playable | State::Failed { .. });
        let target = db(serde_json::to_string(&job.target))?;
        if live {
            db(tx
                .execute_typed(TARGET_LOCK_SQL, &[(&target, Type::TEXT)])
                .await)?;
        }
        let sql = "SELECT job::text FROM fulfilment_jobs WHERE request_id = $1 FOR UPDATE";
        let found = jobs(&tx, sql, &[(&job.request_id, Type::TEXT)]).await?;
        let Some(current) = found.into_iter().next() else {
            return Ok(false);
        };
        let replan = current.state == State::Matching && current.origin != job.origin;
        if current.version != expected_version || replan {
            return Ok(false);
        }
        if live
            && matches!(current.state, State::Playable | State::Failed { .. })
            && has_live_peer(&tx, &target, &job.request_id).await?
        {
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
            let id: Param<'_> = (&job.request_id, Type::TEXT);
            fulfil(&tx, FULFIL_JOB_SQL, id, job.updated_at, &self.owner).await?;
        }
        db(tx.commit().await)?;
        Ok(true)
    }

    async fn held(&self, limit: usize) -> Result<Vec<FulfilmentJob>, StoreError> {
        let sql = format!(
            "SELECT job::text FROM fulfilment_jobs WHERE state IN ('needs_review', 'failed') \
               AND EXISTS (SELECT FROM fulfilment_job_requests m \
                 JOIN track_requests r ON r.id = split_part(m.request_id, '.', 1) \
                 JOIN track_request_supporters s ON s.request_id = r.id \
                 JOIN users u ON u.id = s.user_id AND u.deleting_at IS NULL \
                 WHERE m.job_id = fulfilment_jobs.request_id \
                   AND r.status = 'open' AND r.resolved_by IS NULL) \
               AND {} ORDER BY coalesce((job #>> '{{settle,at}}')::bigint, created_at), created_at, \
                 request_id LIMIT $1",
            in_scope()
        );
        let limit = db(i64::try_from(limit))?;
        let client = self.client.lock().await;
        let params: [Param<'_>; 2] = [(&limit, Type::INT8), (&self.owner, Type::TEXT)];
        let rows = db(client.query_typed(&sql, &params).await)?;
        // A job this version cannot read stays as it is, as in `due`.
        Ok(rows.iter().filter_map(|row| job(row).ok()).collect())
    }

    async fn walked(&self, jobs: &[FulfilmentJob]) -> Result<(), StoreError> {
        let sql = "UPDATE fulfilment_jobs f SET job = jsonb_set(f.job, '{settle}', m.walk::jsonb) \
                   FROM unnest($1::text[], $2::int8[], $3::text[]) AS m (id, version, walk) \
                   WHERE f.request_id = m.id AND f.version = m.version";
        let ids: Vec<&str> = jobs.iter().map(|j| j.request_id.as_str()).collect();
        let versions = (jobs.iter()).map(|j| db(i64::try_from(j.version)));
        let versions = versions.collect::<Result<Vec<_>, _>>()?;
        let walks = (jobs.iter()).map(|j| db(serde_json::to_string(&j.settle)));
        let walks = walks.collect::<Result<Vec<_>, _>>()?;
        let params: [Param<'_>; 3] = [
            (&ids, Type::TEXT_ARRAY),
            (&versions, Type::INT8_ARRAY),
            (&walks, Type::TEXT_ARRAY),
        ];
        let client = self.client.lock().await;
        db(client.execute_typed(sql, &params).await).map(drop)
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
