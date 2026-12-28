use super::*;
use crate::{dispatch::build_upload_dispatch, fixtures::SMALL_NZB};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::Notify;
use tokio_postgres::Client;

#[derive(Default)]
struct Store {
    values: RefCell<HashMap<String, String>>,
    epoch: Cell<i64>,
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
        if revision.epoch != self.epoch.get() {
            return Ok(Commit::Superseded);
        }
        let epoch = revision.epoch + 1;
        publish(key, epoch, cp, write, async {
            self.epoch.set(epoch);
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
        let revision = match db {
            Some(client) => read_revision(client, job).await.unwrap(),
            None => (self.epoch.get(), false, false),
        };
        let key = checkpoint_key(job).unwrap();
        read_snapshot(key, job, revision, async |name| {
            decode_json(self.values.borrow().get(name).cloned())
        })
        .await
        .unwrap()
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
    let Ok(url) = std::env::var("NNTUNE_TEST_DATABASE_URL") else {
        return exercise(fault, &mut None, None).await;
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
            "CREATE SCHEMA {schema};
            SET search_path = {schema};
            CREATE TABLE metered_admission (
                job_id text, stage text, state text DEFAULT 'pending', claim_epoch bigint DEFAULT 0,
                claimed_at timestamptz, PRIMARY KEY(job_id, stage))"
        ))
        .await
        .unwrap();
    second
        .batch_execute(&format!("SET search_path = {schema}"))
        .await
        .unwrap();
    let mut writer = Some(first);
    exercise(fault, &mut writer, Some(second)).await;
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
