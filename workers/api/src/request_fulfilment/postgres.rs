//! The durable [`FulfilmentStore`] on the app database (migration 0068).

use futures_util::lock::Mutex;
use tokio_postgres::types::{FromSql, ToSql, Type};

use super::{FulfilmentJob, FulfilmentStore, Origin, State, StoreError, Target};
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

/// `$1` is the target as JSON.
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

pub(crate) type OwnerProgress = std::collections::HashMap<String, serde_json::Value>;

const RETRYABLE: &str = "NOT holds_slot AND (state = 'needs_review' OR
    (state = 'failed' AND job->'state'->>'reason' IN ('source_job_failed',
     'target_not_in_mirror', 'album_tracklist_mismatch', 'too_many_files',
     'target_file_missing', 'rejected_in_review')))";

pub(crate) async fn owner_progress(pg: &impl PgQuery, owner: &str) -> Res<OwnerProgress> {
    let sql = format!(
        "SELECT COALESCE(jsonb_object_agg(request_id, jsonb_build_object('state', state,
             'reason', COALESCE(job->'state'->>'reason', job->'state'->'reasons'->>0, job->>'last_error'),
             'retry_version', CASE WHEN {RETRYABLE} THEN version END)), '{{}}')::text
         FROM fulfilment_jobs WHERE {OWNER_REQUEST} AND request_id IN (
             SELECT request_id FROM track_request_supporters WHERE user_id = $2
             ORDER BY requested_at DESC, request_id LIMIT $1)"
    );
    let params: [Param<'_>; 2] = [
        (&crate::track_requests::MEMBER_LIST_MAX, Type::INT8),
        (&owner, Type::TEXT),
    ];
    let progress: String = one(pg, &sql, &params).await?;
    db(serde_json::from_str(&progress))
}

pub(crate) async fn retry_owner_request(
    pg: &impl PgQuery,
    owner: &str,
    id: &str,
    version: u64,
    now: u64,
) -> Res<bool> {
    let version = db(i64::try_from(version))?;
    let now = db(i64::try_from(now))?;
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
    Ok(db(pg.execute_typed(&sql, &params).await)? == 1)
}

/// The supporter a request is charged to for fair share: its first
/// supporter not scheduled for deletion. `{}` is the request id column.
#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
const FIRST_SUPPORTER: &str = "(SELECT s.user_id FROM track_request_supporters s \
     JOIN users u ON u.id = s.user_id AND u.deleting_at IS NULL \
     WHERE s.request_id = {} ORDER BY s.requested_at, s.user_id LIMIT 1)";

/// Open member requests to enqueue now, fair-share picked within the
/// source budget, oldest first per member.
#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
pub(crate) async fn member_admissions(
    pg: &impl PgQuery,
    budget: super::fair_share::SourceBudget,
    now: i64,
) -> Res<Vec<(String, Target)>> {
    use super::fair_share::{pick, Waiting};
    const UNFINISHED: &str = "state NOT IN ('needs_review', 'playable', 'failed')";
    let hour = now.saturating_sub(3600);
    let totals = format!(
        "SELECT count(*) FILTER (WHERE {UNFINISHED}), count(*) FILTER (WHERE created_at > $1) \
         FROM fulfilment_jobs WHERE origin = 'human' AND ({UNFINISHED} OR created_at > $1)"
    );
    let row = db(pg.query_typed_one(&totals, &[(&hour, Type::INT8)]).await)?;
    let count = |i| db(u32::try_from(db(row.try_get::<_, i64>(i))?));
    let room = budget.room(count(0)?, count(1)?);
    if room == 0 {
        return Ok(Vec::new());
    }
    let first = |column| FIRST_SUPPORTER.replace("{}", column);
    let load_sql = format!(
        "SELECT f.member, count(*) FROM fulfilment_job_requests m \
         JOIN fulfilment_jobs j ON j.request_id = m.job_id AND j.{UNFINISHED} \
         CROSS JOIN LATERAL (SELECT {} AS member) f WHERE f.member IS NOT NULL GROUP BY 1",
        first("m.request_id")
    );
    let mut load = std::collections::HashMap::new();
    for row in db(pg.query_typed(&load_sql, &[]).await)? {
        load.insert(
            db(row.try_get(0))?,
            db(u32::try_from(db(row.try_get::<_, i64>(1))?))?,
        );
    }
    let waiting_sql = format!(
        "SELECT id, target_kind, target_mbid, created_at, member FROM ( \
           SELECT r.*, f.member, row_number() OVER (PARTITION BY f.member \
             ORDER BY r.created_at, r.id) AS n FROM track_requests r \
           CROSS JOIN LATERAL (SELECT {} AS member) f \
           WHERE r.status = 'open' AND f.member IS NOT NULL AND NOT EXISTS \
             (SELECT FROM fulfilment_job_requests m WHERE m.request_id = r.id)) w \
         WHERE n <= $1",
        first("r.id")
    );
    let per_member = i64::from(room);
    let rows = db(pg
        .query_typed(&waiting_sql, &[(&per_member, Type::INT8)])
        .await)?;
    let mut targets = std::collections::HashMap::new();
    let mut waiting = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = db(row.try_get(0))?;
        let kind: String = db(row.try_get(1))?;
        let kind = db(serde_json::from_value(serde_json::Value::String(kind)))?;
        targets.insert(
            id.clone(),
            Target {
                kind,
                mbid: db(row.try_get(2))?,
            },
        );
        let (created_at, member) = (db(row.try_get(3))?, db(row.try_get(4))?);
        waiting.push(Waiting {
            request_id: id,
            member,
            created_at,
        });
    }
    Ok(pick(waiting, &load, room)
        .into_iter()
        .filter_map(|w| targets.remove(&w.request_id).map(|t| (w.request_id, t)))
        .collect())
}

/// Inserts `job`, or (on `update`) replaces it on the same target.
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

/// Maps a human request id to the job serving it.
async fn map_request(pg: &impl PgQuery, request_id: &str, job: &str) -> Result<bool, StoreError> {
    let sql = "INSERT INTO fulfilment_job_requests (request_id, job_id) VALUES ($1, $2) \
               ON CONFLICT (request_id) DO NOTHING";
    let params: [Param<'_>; 2] = [(&request_id, Type::TEXT), (&job, Type::TEXT)];
    Ok(db(pg.execute_typed(sql, &params).await)? == 1)
}

/// Admission serializes per target even before any job row exists.
const TARGET_LOCK_SQL: &str =
    "SELECT pg_advisory_xact_lock(hashtext('fulfilment_target:' || ($1::jsonb->>'kind') || ':' \
       || lower($1::jsonb->>'mbid')))";

/// A join raises the job to human origin and priority, keeps its version,
/// and returns a fetch not yet holding a slot to `Matching`.
const JOIN_SQL: &str = "UPDATE fulfilment_jobs SET job = job \
     || jsonb_build_object('origin', 'human', 'priority', GREATEST(priority, $2)) \
     || CASE WHEN state = 'fetching' AND NOT holds_slot \
        THEN '{\"state\": {\"state\": \"matching\"}}'::jsonb ELSE '{}'::jsonb END \
     WHERE request_id = $1";

/// Closes the job's still-open joined requests on its own target as
/// `fulfilled` (it became playable) or `declined` (it failed for good; the
/// quota ledger refunds a declined request). Its own statement, so the
/// notices below see supporters committed meanwhile.
fn close_sql(status: &str) -> String {
    format!(
        "UPDATE track_requests r SET status = '{status}', resolved_at = $2, \
           resolved_by = NULL, revision = r.revision + 1 \
         FROM fulfilment_job_requests m JOIN fulfilment_jobs j ON j.request_id = m.job_id \
         WHERE m.job_id = $1 AND r.id = m.request_id AND r.status = 'open' \
           AND r.target_kind = j.target_kind AND r.target_mbid = lower(j.target_mbid) \
           AND ($3::text IS NULL OR (EXISTS (SELECT FROM track_request_supporters s \
               WHERE s.request_id = r.id AND s.user_id = $3) AND NOT EXISTS (SELECT \
               FROM track_request_supporters s WHERE s.request_id = r.id AND s.user_id <> $3))) \
         RETURNING r.id"
    )
}

/// One notice per supporter of each request just closed, skipping members
/// scheduled for deletion (ADR 0002) and any a concurrent erasure deletes.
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
        // A known id, or a request row of that id on another target.
        let known = "SELECT EXISTS (SELECT 1 FROM fulfilment_jobs WHERE request_id = $1) \
             OR EXISTS (SELECT 1 FROM fulfilment_job_requests WHERE request_id = $1) \
             OR EXISTS (SELECT 1 FROM track_requests WHERE id = $1 AND (target_kind <> \
               $2::jsonb->>'kind' OR target_mbid <> lower($2::jsonb->>'mbid')))";
        if one::<bool>(&tx, known, &[(id, Type::TEXT), (&doc, Type::TEXT)]).await? {
            return Ok(false);
        }
        // Re-read under the row lock, so a job a save just finished reads done.
        let newest = format!(
            "SELECT request_id, state IN ('playable', 'failed'), \
                    ($2::text IS NULL OR ({OWNER_REQUEST})) \
             FROM fulfilment_jobs WHERE {TARGET} ORDER BY 2, created_at LIMIT 1 FOR UPDATE"
        );
        let live = match db(tx
            .query_typed_opt(&newest, &[(&doc, Type::TEXT), (&self.owner, Type::TEXT)])
            .await)?
        {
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

    async fn due(&self, now: i64, limit: usize) -> Result<Vec<FulfilmentJob>, StoreError> {
        let sql = format!(
            "SELECT job::text FROM fulfilment_jobs WHERE due_at <= $1 \
                   AND state NOT IN ('needs_review', 'playable', 'failed') \
                   AND ($2::text IS NULL OR ({OWNER_REQUEST})) \
                   ORDER BY (holds_slot OR state = 'ingesting') DESC, priority DESC, due_at, \
                     created_at, request_id LIMIT $3"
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

    async fn find_by_source_job(&self, id: &str) -> Result<Option<FulfilmentJob>, StoreError> {
        if let Some(owner) = &self.owner {
            let sql = format!(
                "SELECT job::text FROM fulfilment_jobs WHERE source_job_id = $1 \
                 AND {OWNER_REQUEST} ORDER BY request_id LIMIT 1"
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
        // A join changes no version, so a save never lowers what it raised.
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
        // A member's failed fetch is final (only the owner retries), so the
        // request is declined and its unit refunded; the owner's stays open.
        let closing = match job.state {
            State::Playable if current.state != State::Playable => Some("fulfilled"),
            State::Failed { .. }
                if !matches!(current.state, State::Failed { .. }) && self.owner.is_none() =>
            {
                Some("declined")
            }
            _ => None,
        };
        if let Some(status) = closing {
            let params: [Param<'_>; 3] = [
                (&job.request_id, Type::TEXT),
                (&job.updated_at, Type::INT8),
                (&self.owner, Type::TEXT),
            ];
            let rows = db(tx.query_typed(&close_sql(status), &params).await)?;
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

/// The popular feed's run lease; a lapsed lease is free to take.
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
