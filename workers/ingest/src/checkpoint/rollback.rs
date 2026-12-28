use super::*;
use crate::metering::{meter_event, MeterOutcome};
use crate::queue_consumer::{after_commit, plan_settlement, Settlement};
use crate::retry::{JobError, ERR_PARSE_FAILED, ERR_PAYLOAD_MISSING};
use crate::{dispatch::build_upload_dispatch, fixtures::SMALL_NZB};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::Notify;
use tokio_postgres::Client;

mod expiry;

#[derive(Default)]
struct Store {
    values: RefCell<HashMap<String, String>>,
    epoch: Cell<i64>,
    written: Cell<bool>,
    expired: Cell<bool>,
    paused: Notify,
    resume: Notify,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlainWrite {
    Normal,
    Fail,
    Interrupt,
    Delay,
}

impl Store {
    async fn attempt(
        &self,
        db: &mut Option<Client>,
        revision: &Revision,
        cp: &JobCheckpoint,
        plain: PlainWrite,
    ) -> Result<Commit> {
        revision.check_save(cp)?;
        let key = checkpoint_key(&cp.job_id).unwrap();
        let write = async |name: String, json: &str, ttl: Option<u64>| {
            assert_eq!(ttl, Some(CHECKPOINT_TTL_SECS));
            if name == format!("ingest:checkpoint:{}", cp.job_id) {
                match plain {
                    PlainWrite::Normal => {}
                    PlainWrite::Fail => return Err(unavailable()),
                    PlainWrite::Interrupt | PlainWrite::Delay => {
                        self.paused.notify_one();
                        self.resume.notified().await;
                    }
                }
            }
            self.values.borrow_mut().insert(name, json.into());
            Ok(())
        };
        if let Some(client) = db {
            return save(client, revision, cp, key, write).await;
        }
        // Without PostgreSQL, publish the pointer only when the commit future runs.
        let done = cp.state == JobState::Done;
        let eligible = match revision.restart_after_secs() {
            Some(_) => !done && self.expired.get(),
            None => self.written.get() == done,
        };
        if revision.epoch != self.epoch.get() || !eligible {
            return Ok(Commit::Superseded);
        }
        let epoch = revision.epoch + 1;
        publish(key, epoch, cp, write, async {
            self.epoch.set(epoch);
            self.expired.set(false);
            self.written.set(done);
            Ok(())
        })
        .await
    }

    fn legacy(&self, job: &str) -> Option<JobCheckpoint> {
        let key = format!("ingest:checkpoint:{job}");
        let cp = decode_json(self.values.borrow().get(&key).cloned()).unwrap();
        if let Some(cp) = &cp {
            validate_checkpoint(cp, job).unwrap();
        }
        cp
    }

    async fn current(&self, db: &Option<Client>, job: &str) -> (Revision, Option<JobCheckpoint>) {
        self.read(db, job).await.unwrap()
    }

    async fn read(
        &self,
        db: &Option<Client>,
        job: &str,
    ) -> Result<(Revision, Option<JobCheckpoint>)> {
        let revision = match db {
            Some(client) => read_revision(client, job).await.unwrap(),
            None => (self.epoch.get(), self.written.get(), self.expired.get()),
        };
        let key = checkpoint_key(job).unwrap();
        read_snapshot(key, job, revision, async |name| {
            decode_json(self.values.borrow().get(name).cloned())
        })
        .await
    }
}

async fn connect_test(url: &str) -> Client {
    let (client, connection) = tokio_postgres::connect(url, tokio_postgres::NoTls)
        .await
        .unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    client
}

async fn readers_agree(fault: PlainWrite) {
    with_database(async |writer, reader| exercise(fault, writer, reader).await).await;
}

async fn with_database(test: impl AsyncFnOnce(&mut Option<Client>, Option<Client>)) {
    let Ok(url) = std::env::var("NNTUNE_TEST_DATABASE_URL") else {
        return test(&mut None, None).await;
    };
    let first = connect_test(&url).await;
    let second = connect_test(&url).await;
    let pid: i32 = first
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    let schema = format!("rollback_{pid}");
    first
        .batch_execute(&format!(
            "CREATE SCHEMA {schema}; SET search_path = {schema}"
        ))
        .await
        .unwrap();
    for migration in [
        include_str!("../../../../migrations/0009_metered_admission.sql"),
        include_str!("../../../../migrations/0010_metered_admission_claim.sql"),
        include_str!("../../../../migrations/0011_metered_admission_claim_epoch.sql"),
        include_str!("../../../../migrations/0012_metered_admission_replay_window.sql"),
    ] {
        first.batch_execute(migration).await.unwrap();
    }
    second
        .batch_execute(&format!("SET search_path = {schema}"))
        .await
        .unwrap();
    let mut writer = Some(first);
    test(&mut writer, Some(second)).await;
    writer
        .unwrap()
        .batch_execute(&format!("DROP SCHEMA {schema} CASCADE"))
        .await
        .unwrap();
}

async fn exercise(fault: PlainWrite, writer: &mut Option<Client>, mut reader: Option<Client>) {
    let store = Store::default();
    let queued = initial(&build_upload_dispatch("user_a", SMALL_NZB).unwrap());
    let job = &queued.job_id;
    let (initial, _) = store.current(&reader, job).await;
    let mut expected = queued.clone();

    let save = store.attempt(writer, &initial, &queued, fault);
    let deadline = Duration::from_millis(crate::library::LIBRARY_DB_DEADLINE_MS);
    let mut older = Box::pin(crate::library::with_db_deadline(
        save,
        tokio::time::sleep(deadline),
        unavailable,
    ));
    match fault {
        PlainWrite::Normal => assert_eq!(older.await.unwrap(), Commit::Saved),
        PlainWrite::Fail => assert!(older.await.is_err(), "failed plain write reported Saved"),
        PlainWrite::Interrupt | PlainWrite::Delay => {
            tokio::select! {
                _ = store.paused.notified() => {}
                _ = &mut older => panic!("did not pause at the plain write"),
            }
            if fault == PlainWrite::Interrupt {
                drop(older);
            } else {
                // If Queued is already visible, let Parsing finish before releasing Queued.
                expected.state = JobState::Parsing;
                let (rev, visible) = store.current(&reader, job).await;
                let advance = async |db: &mut Option<Client>, rev: &Revision| {
                    let result = store.attempt(db, rev, &expected, PlainWrite::Normal).await;
                    assert_eq!(result.unwrap(), Commit::Saved);
                };
                if visible.is_some() {
                    advance(&mut reader, &rev).await;
                }
                store.resume.notify_one();
                assert_eq!(older.await.unwrap(), Commit::Saved);
                if visible.is_none() {
                    let (rev, _) = store.current(&reader, job).await;
                    advance(&mut reader, &rev).await;
                }
            }
        }
    }
    if matches!(fault, PlainWrite::Interrupt | PlainWrite::Fail) {
        let retry = store
            .attempt(writer, &initial, &queued, PlainWrite::Normal)
            .await;
        assert_eq!(
            retry.unwrap(),
            Commit::Saved,
            "retry lost the original revision"
        );
    }
    let stale = store
        .attempt(writer, &initial, &queued, PlainWrite::Normal)
        .await;
    assert_eq!(stale.unwrap(), Commit::Superseded);
    let (_, latest) = store.current(&reader, job).await;
    assert_eq!(latest.as_ref(), Some(&expected));
    assert_eq!(store.legacy(job), latest, "rollback returned another state");
}

#[tokio::test]
async fn normal_save() {
    readers_agree(PlainWrite::Normal).await;
}

#[tokio::test]
async fn failed_plain_write_retries() {
    readers_agree(PlainWrite::Fail).await;
}

#[tokio::test]
async fn interrupted_plain_write_retries() {
    readers_agree(PlainWrite::Interrupt).await;
}

#[tokio::test]
async fn delayed_queued_cannot_replace_parsing() {
    readers_agree(PlainWrite::Delay).await;
}

async fn admission_race(msg: QueueMsg, error: JobError) {
    with_database(async |admission, mut consumer| {
        let store = Store::default();
        let job = &msg.job_id;
        let (adm, existing) = store.current(admission, job).await;
        let (first, missing) = store.current(&consumer, job).await;
        assert!(existing.is_none() && missing.is_none());
        let plan = admission_plan(existing.as_ref(), &msg);
        assert!(!plan.reenqueue_after_write);
        let queued = plan.write.unwrap();
        assert_eq!(
            store
                .attempt(admission, &adm, &queued, PlainWrite::Normal)
                .await
                .unwrap(),
            Commit::Saved
        );

        let mut cp = initial(&msg);
        crate::jobs::advance_checkpoint(&mut cp, false);
        let (persist, planned) =
            plan_settlement(&msg, &mut cp, Err(error.clone()), first.needs_save());
        assert!(persist);
        let lost = store
            .attempt(&mut consumer, &first, &cp, PlainWrite::Normal)
            .await
            .unwrap();
        assert_eq!(lost, Commit::Superseded);
        assert_eq!(after_commit(planned, lost), Settlement::RetryAfter(5));
        assert_eq!(
            after_commit(Settlement::Continue, Commit::Superseded),
            Settlement::RetryAfter(5)
        );

        let (fresh, stored) = store.current(&consumer, job).await;
        let mut cp = stored.unwrap();
        assert_eq!(cp, queued);
        crate::jobs::advance_checkpoint(&mut cp, false);
        let transient = error.transient;
        let (persist, planned) = plan_settlement(&msg, &mut cp, Err(error), fresh.needs_save());
        assert!(persist);
        let saved = store
            .attempt(&mut consumer, &fresh, &cp, PlainWrite::Normal)
            .await
            .unwrap();
        assert_eq!(saved, Commit::Saved);
        let result = after_commit(planned, saved);
        if transient {
            assert_eq!(result, Settlement::RetryAfter(5));
            assert_eq!(cp.attempt, 2);
        } else {
            assert!(matches!(result, Settlement::Quarantine(_)));
            assert_eq!(cp.state, JobState::Failed);
        }
        assert_eq!(store.current(admission, job).await.1.as_ref(), Some(&cp));
        assert_eq!(store.legacy(job), Some(cp));
    })
    .await;
}

#[tokio::test]
async fn superseded_retry_rereads_queued() {
    let upload = build_upload_dispatch("user_a", SMALL_NZB).unwrap();
    admission_race(
        upload,
        JobError::transient(ERR_PAYLOAD_MISSING, "payload lag"),
    )
    .await;
    let search =
        crate::dispatch::build_search_dispatch("user_a", "album", "vault_idx_01", &[3000], 25, 0)
            .unwrap();
    admission_race(
        search,
        JobError::transient(crate::retry::ERR_SEARCH_FAILED, "search unavailable"),
    )
    .await;
}

#[tokio::test]
async fn superseded_quarantine_rereads_queued() {
    let upload = build_upload_dispatch("user_a", SMALL_NZB).unwrap();
    admission_race(upload, JobError::permanent(ERR_PARSE_FAILED, "invalid NZB")).await;
}

async fn recover_done(fault: PlainWrite) {
    with_database(async |writer, mut reader| {
        let store = Store::default();
        let msg = build_upload_dispatch("user_a", SMALL_NZB).unwrap();
        let job = &msg.job_id;
        let (empty, _) = store.current(writer, job).await;
        let mut writing = initial(&msg);
        writing.state = JobState::Writing;
        writing.attempt = 3;
        let saved = store
            .attempt(writer, &empty, &writing, PlainWrite::Normal)
            .await
            .unwrap();
        assert_eq!(saved, Commit::Saved);
        let (revision, saved) = store.current(writer, job).await;
        let mut events = Vec::new();
        if let Some(db) = writer {
            db.batch_execute(
                "CREATE TEMP TABLE users (id text PRIMARY KEY, deleting_at timestamptz);
                 INSERT INTO users VALUES ('user_a');
                 CREATE TEMP TABLE library (job_id text, user_id text,
                    idempotency_key text PRIMARY KEY, release_mbid text, recording_mbids text[]);",
            )
            .await
            .unwrap();
            let receipt = super::replay_write::write(db, &revision, &msg)
                .await
                .unwrap();
            receipt
                .deliver(db, |stage| {
                    assert!(matches!(stage, crate::MeterStage::Write(event) if event.for_job(job)));
                    events.push(meter_event(&msg, "write", MeterOutcome::Ok)?);
                    Ok(())
                })
                .await
                .unwrap();
        } else {
            store.written.set(true);
        }

        let mut done = saved.unwrap();
        done.state = JobState::Done;
        let mut attempt = Box::pin(store.attempt(writer, &revision, &done, fault));
        if fault == PlainWrite::Interrupt {
            tokio::select! {
                _ = store.paused.notified() => {}
                _ = &mut attempt => panic!("expected pause before publishing Done"),
            }
            drop(attempt);
        } else {
            assert!(attempt.await.is_err());
        }
        assert_eq!(store.legacy(job), Some(writing));

        let (retry, restored) = store.current(&reader, job).await;
        let mut cp = restored.unwrap();
        assert_eq!(cp, done);
        if let Some(db) = writer {
            assert!(super::replay_write::write(db, &retry, &msg).await.is_none());
        }
        let (persist, planned) = plan_settlement(&msg, &mut cp, Ok(()), retry.needs_save());
        if persist {
            let saved = store
                .attempt(&mut reader, &retry, &cp, PlainWrite::Normal)
                .await
                .unwrap();
            assert_eq!(after_commit(planned, saved), Settlement::Ack);
        }
        assert_eq!(store.legacy(job).unwrap().state, JobState::Done);
        // A second delivery that lost the Done save must re-read once, then stop.
        let stale = store
            .attempt(writer, &revision, &done, PlainWrite::Normal)
            .await
            .unwrap();
        assert_eq!(stale, Commit::Superseded);
        assert_eq!(
            after_commit(Settlement::Ack, stale),
            Settlement::RetryAfter(5)
        );
        let (late, latest) = store.current(writer, job).await;
        assert_eq!(latest.as_ref(), Some(&done));
        assert_eq!(store.legacy(job), latest);
        let replay = plan_settlement(&msg, &mut latest.unwrap(), Ok(()), late.needs_save());
        assert_eq!(replay, (false, Settlement::Ack));
        assert!(late.check_save(&done).is_err());
        if let Some(db) = writer {
            assert!(super::replay_write::write(db, &revision, &msg)
                .await
                .is_none());
            assert_eq!(events.len(), 1);
            let count: i64 = db
                .query_one("SELECT count(*) FROM library", &[])
                .await
                .unwrap()
                .get(0);
            assert_eq!(count, 1);
        }
    })
    .await;
}

#[tokio::test]
async fn failed_done_save_repairs_rollback() {
    recover_done(PlainWrite::Fail).await;
}

#[tokio::test]
async fn interrupted_done_save_repairs_rollback() {
    recover_done(PlainWrite::Interrupt).await;
}
