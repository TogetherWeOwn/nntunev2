use super::*;
use crate::dispatch::build_upload_dispatch;
use crate::fixtures::SMALL_NZB;
use crate::metering::{meter_event, MeterOutcome};
use tokio_postgres::Client;

pub(super) async fn write(db: &mut Client, rev: &Revision, msg: &QueueMsg) -> Option<WriteReceipt> {
    let tx = db.transaction().await.unwrap();
    let rows = tx
        .execute(
            crate::library::upsert_library_sql(),
            &[
                &msg.job_id,
                &msg.user_id,
                &msg.idempotency_key,
                &None::<String>,
                &Vec::<String>::new(),
            ],
        )
        .await
        .unwrap();
    crate::library::upsert_job_result(rows).unwrap();
    rev.commit_write(tx, &msg.job_id).await.unwrap()
}

async fn save(db: &Client, rev: &Revision, done: bool) -> Option<i64> {
    db.query_opt(
        SAVE_REVISION,
        &[
            &rev.job_id,
            &rev.epoch,
            &true,
            &done,
            &rev.restart_after_secs(),
        ],
    )
    .await
    .unwrap()
    .map(|row| row.get(0))
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run via run_postgres_tests.py"]
async fn replay_write() {
    let msg = build_upload_dispatch("user_a", SMALL_NZB).unwrap();
    let mut cp = initial(&msg);
    cp.state = JobState::Writing;
    cp.attempt = 4;
    restore(&mut cp, false);
    assert_eq!(cp.state, JobState::Writing);
    restore(&mut cp, true);
    assert_eq!(cp.state, JobState::Done);
    assert_eq!(cp.public_status()["attempt"], 4);
    assert_eq!(cp.public_status()["state"], "done");

    let url = std::env::var("NNTUNE_TEST_DATABASE_URL")
        .expect("NNTUNE_TEST_DATABASE_URL must name a disposable PostgreSQL database");
    let (mut db, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls)
        .await
        .unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    db.batch_execute(
        "CREATE TEMP TABLE metered_admission (
        job_id text, stage text, state text DEFAULT 'pending', claim_epoch bigint DEFAULT 0,
        claimed_at timestamptz, queued_at timestamptz, PRIMARY KEY(job_id, stage));
        CREATE TEMP TABLE users (id text PRIMARY KEY, deleting_at timestamptz);
        INSERT INTO users VALUES ('user_a'), ('user_b');
        CREATE TEMP TABLE library (job_id text, user_id text, idempotency_key text PRIMARY KEY,
            release_mbid text, recording_mbids text[]);",
    )
    .await
    .unwrap();
    let mut events = Vec::new();
    for msg in [msg, build_upload_dispatch("user_b", SMALL_NZB).unwrap()] {
        let mut rev = Revision {
            job_id: msg.job_id.clone(),
            epoch: 0,
            state: Some(JobState::Writing),
            retention: Retention::Timed,
        };
        let current = save(&db, &rev, false).await.unwrap();
        assert_eq!(save(&db, &rev, false).await, None, "old revision committed");
        assert!(write(&mut db, &rev, &msg).await.is_none());
        rev.epoch = current;
        let receipt = write(&mut db, &rev, &msg).await.unwrap();
        receipt
            .deliver(&db, |stage| {
                assert!(
                    matches!(stage, crate::MeterStage::Write(event) if event.for_job(&msg.job_id))
                );
                events.push(meter_event(&msg, "write", MeterOutcome::Ok)?);
                Ok(())
            })
            .await
            .unwrap();

        // Drop the Done save, then deliver both a stale success and a late failure.
        assert!(write(&mut db, &rev, &msg).await.is_none(), "bug 19608a84");
        assert_eq!(save(&db, &rev, false).await, None, "bug 45ebe25e");
        let row = db
            .query_one(READ_REVISION, &[&rev.job_id, &(CHECKPOINT_TTL_SECS as i64)])
            .await
            .unwrap();
        assert_eq!(row.get::<_, i64>(0), current);
        let mut snapshot = initial(&msg);
        snapshot.state = JobState::Writing;
        snapshot.attempt = 4;
        restore(&mut snapshot, row.get(1));
        assert_eq!(snapshot.state, JobState::Done);
        assert_eq!(snapshot.attempt, 4);
        assert!(save(&db, &rev, true).await.is_some());
        assert!(write(&mut db, &rev, &msg).await.is_none(), "bug bfbf1c8e");
        assert_eq!(save(&db, &rev, false).await, None);
    }
    assert_eq!(events.len(), 2);
    assert_ne!(events[0].job_id, events[1].job_id);
    let count: i64 = db
        .query_one("SELECT count(*) FROM library", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 2);
}
