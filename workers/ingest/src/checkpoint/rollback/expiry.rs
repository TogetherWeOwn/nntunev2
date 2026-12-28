use super::*;
use crate::jobs::advance_checkpoint;

impl Store {
    async fn save_normal(
        &self,
        db: &mut Option<Client>,
        rev: &Revision,
        cp: &JobCheckpoint,
    ) -> Commit {
        self.attempt(db, rev, cp, PlainWrite::Normal).await.unwrap()
    }
}

async fn seed(
    db: &Option<Client>,
    job: &str,
    epoch: i64,
    written: bool,
    days: Option<i32>,
) -> Store {
    let store = Store::default();
    store.epoch.set(epoch);
    store.written.set(written);
    store.expired.set(days == Some(31));
    if let Some(db) = db {
        db.execute(
            "INSERT INTO metered_admission (job_id, stage, claim_epoch, state, claimed_at, queued_at)
             VALUES ($1, 'write', $2, CASE WHEN $3 THEN 'queued' ELSE 'pending' END,
                     now() - $4::int * interval '1 day', CASE WHEN $3 THEN now() END)
             ON CONFLICT (job_id, stage) DO UPDATE SET claim_epoch = EXCLUDED.claim_epoch,
                 state = EXCLUDED.state, claimed_at = EXCLUDED.claimed_at, queued_at = EXCLUDED.queued_at",
            &[&job, &epoch, &written, &days],
        ).await.unwrap();
    }
    store
}

#[tokio::test]
async fn checkpoint_lifetimes() {
    with_database(async |db, reader| {
        let msg = build_upload_dispatch("user_a", SMALL_NZB).unwrap();
        // Before the repair epoch zero could never have a stamp: only save
        // assigned one, and it also advanced the epoch. An unstamped nonzero
        // epoch requires a permanent manifest, which ingest doesn't produce yet.
        // Epoch zero without a write or stamp also represents no ledger row.
        for epoch in [42, 0] {
            for written in [false, true] {
                for days in [None, Some(1), Some(31)] {
                    for copy in [true, false] {
                        check_case(db, &reader, &msg, (epoch, written, days, copy)).await;
                    }
                }
            }
        }
    })
    .await;
}

async fn check_case(
    db: &mut Option<Client>,
    reader: &Option<Client>,
    msg: &QueueMsg,
    case: (i64, bool, Option<i32>, bool),
) {
    let (epoch, written, days, copy) = case;
    let job = &msg.job_id;
    let mut writing = initial(msg);
    writing.state = JobState::Writing;
    let store = seed(db, job, epoch, written, days).await;
    if copy {
        let mut key = checkpoint_key(job).unwrap().0;
        if epoch != 0 {
            key = format!("{key}:{epoch}");
        }
        store
            .values
            .borrow_mut()
            .insert(key, serde_json::to_string(&writing).unwrap());
    }
    let read = store.read(reader, job).await;
    if !copy && (epoch != 0 || written) && days != Some(31) {
        assert!(read.is_err(), "{case:?} missing live snapshot");
        return;
    }
    let (revision, loaded) = read.unwrap();
    assert_eq!(
        loaded.as_ref().map(|cp| cp.state),
        copy.then_some(if written {
            JobState::Done
        } else {
            JobState::Writing
        }),
        "{case:?}"
    );
    if copy && written {
        for state in [JobState::Queued, JobState::Parsing, JobState::Failed] {
            let mut late = initial(msg);
            late.state = state;
            assert_eq!(
                store.save_normal(db, &revision, &late).await,
                Commit::Superseded,
                "{case:?} late {state:?}"
            );
        }
        assert_eq!(store.current(db, job).await.1, loaded);
    } else if !copy {
        let queued = admission_plan(loaded.as_ref(), msg).write.unwrap();
        assert_eq!(
            store.save_normal(db, &revision, &queued).await,
            Commit::Saved,
            "{case:?} restart"
        );
        assert_eq!(store.current(db, job).await.1, Some(queued));
    }
}

async fn library(db: &Client) {
    db.batch_execute(
        "CREATE TEMP TABLE users (id text PRIMARY KEY, deleting_at timestamptz);
         INSERT INTO users VALUES ('user_a'), ('user_b');
         CREATE TEMP TABLE library (job_id text, user_id text, idempotency_key text PRIMARY KEY,
             release_mbid text, recording_mbids text[]);",
    )
    .await
    .unwrap();
}

async fn age(db: &Client, job: &str) {
    db.execute(
        "UPDATE metered_admission SET claimed_at = claimed_at - interval '31 days',
         queued_at = queued_at - interval '31 days' WHERE job_id = $1",
        &[&job],
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn legacy_write_without_done_follows_snapshot_retention() {
    with_database(async |writer, reader| {
        let Some(db) = writer.as_ref() else { return };
        library(db).await;
        for permanent in [true, false] {
            let db = writer.as_mut().unwrap();
            let store = Store::default();
            let msg = build_upload_dispatch(if permanent { "user_a" } else { "user_b" }, SMALL_NZB)
                .unwrap();
            let job = &msg.job_id;
            let mut cp = initial(&msg);
            if permanent {
                cp.state = JobState::Matching;
                cp.freeze_audio_manifest(serde_json::from_value(serde_json::json!({
                    "version": 1, "job_id": job, "user_id": msg.user_id,
                    "original_content_sha256": "a".repeat(64),
                    "entries": [{"audio_ordinal": 1, "source_selector": {
                        "nzb_file_ordinal": 0, "archive_member": null, "audio_selection_index": 0
                    }, "artist_group_ref": 1, "release_group_ref": 1, "hints": {}}],
                    "art_blobs": []
                })).unwrap()).unwrap();
            }
            cp.state = JobState::Writing;
            store.values.borrow_mut().insert(
                checkpoint_key(job).unwrap().0,
                serde_json::to_string(&cp).unwrap(),
            );
            let (rev, _) = store.current(&reader, job).await;
            assert_eq!(rev.epoch, 0);
            assert!(replay_write::write(db, &rev, &msg).await.is_some());
            assert!(replay_write::write(db, &rev, &msg).await.is_none());
            // Drop Done. The write still restores it until the plain key expires.
            assert_eq!(
                store.current(&reader, job).await.1.unwrap().state,
                JobState::Done
            );
            store.values.borrow_mut().clear();
            assert!(store.read(&reader, job).await.is_err());
            age(db, job).await;
            let read = store.read(&reader, job).await;
            if permanent {
                assert!(read.is_err(), "manifest must never expire");
            } else {
                let (rev, missing) = read.expect("expired legacy write still unavailable");
                assert!(missing.is_none());
                assert_eq!(
                    store.save_normal(writer, &rev, &initial(&msg)).await,
                    Commit::Saved
                );
            }
        }
    })
    .await;
}

#[tokio::test]
async fn competing_deliveries_restart_once() {
    with_database(async |first, mut second| {
        let msg = build_upload_dispatch("user_a", SMALL_NZB).unwrap();
        let job = &msg.job_id;
        let store = seed(first, job, 42, true, Some(31)).await;
        let (a, _) = store.current(first, job).await;
        let (b, _) = store.current(&second, job).await;
        // Recheck the stamp even when the epoch still matches.
        if let Some(db) = first {
            db.execute(
                "UPDATE metered_admission SET claimed_at = now()
                 WHERE job_id = $1 AND stage = 'write'",
                &[job],
            )
            .await
            .unwrap();
        }
        store.expired.set(false);
        assert_eq!(
            store.save_normal(first, &a, &initial(&msg)).await,
            Commit::Superseded
        );
        if let Some(db) = first {
            age(db, job).await;
        }
        store.expired.set(true);
        let mut parsing = initial(&msg);
        advance_checkpoint(&mut parsing, false);
        assert_eq!(parsing.state, JobState::Parsing);
        let results = tokio::join!(
            store.save_normal(first, &a, &parsing),
            store.save_normal(&mut second, &b, &parsing)
        );
        let loser = match results {
            (Commit::Saved, Commit::Superseded) => &second,
            (Commit::Superseded, Commit::Saved) => &*first,
            other => panic!("expected one winner, got {other:?}"),
        };
        assert_eq!(
            after_commit(Settlement::Continue, Commit::Superseded),
            Settlement::RetryAfter(5)
        );
        let (fresh, saved) = store.current(loser, job).await;
        assert_ne!(fresh.epoch, a.epoch);
        assert_eq!(saved, Some(parsing));
    })
    .await;
}

// Review case 3: run the same upload through both admissions to completion.
#[tokio::test]
async fn readmitted_upload_finishes_again() {
    with_database(async |writer, reader| {
        let Some(db) = writer.as_ref() else { return };
        library(db).await;
        let msg = build_upload_dispatch("user_a", SMALL_NZB).unwrap();
        let job = &msg.job_id;
        let store = Store::default();
        let mut events = Vec::new();
        db.execute(
            "INSERT INTO metered_admission (job_id, stage) VALUES ($1, 'parse')",
            &[job],
        )
        .await
        .unwrap();
        for upload in 1..=2 {
            let db = writer.as_mut().unwrap();
            let claim = db
                .query_one(crate::admission_claim_sql(), &[job, &"parse"])
                .await
                .unwrap();
            let epoch: i64 = claim.get(0);
            let marked = db
                .execute(crate::admission_mark_queued_sql(), &[job, &"parse", &epoch])
                .await
                .unwrap();
            assert_eq!(marked, 1);
            let (before, missing) = store.current(&reader, job).await;
            assert!(missing.is_none());
            let mut cp = admission_plan(missing.as_ref(), &msg).write.unwrap();
            assert_eq!(cp.state, JobState::Queued);
            assert_eq!(
                store.save_normal(writer, &before, &cp).await,
                Commit::Saved,
                "upload {upload} Queued"
            );
            loop {
                let (rev, visible) = store.current(&reader, job).await;
                assert_eq!(visible.as_ref(), Some(&cp));
                if cp.state == JobState::Done {
                    break;
                }
                if cp.state == JobState::Writing {
                    let db = writer.as_mut().unwrap();
                    let receipt = replay_write::write(db, &rev, &msg).await.unwrap();
                    receipt
                        .deliver(db, |stage| {
                            assert!(
                                matches!(stage, crate::MeterStage::Write(ev) if ev.for_job(job))
                            );
                            events.push(meter_event(&msg, "write", MeterOutcome::Ok)?);
                            Ok(())
                        })
                        .await
                        .unwrap();
                    assert!(replay_write::write(db, &rev, &msg).await.is_none());
                }
                advance_checkpoint(&mut cp, false);
                assert_eq!(store.save_normal(writer, &rev, &cp).await, Commit::Saved);
            }
            assert_eq!(store.legacy(job), Some(cp));
            assert_eq!(events.len(), upload);
            let db = writer.as_mut().unwrap();
            let only_row = db
                .query_one("SELECT idempotency_key FROM library", &[])
                .await
                .unwrap();
            assert_eq!(only_row.get::<_, String>(0), msg.idempotency_key);
            assert!(db
                .query_opt(crate::admission_claim_sql(), &[job, &"parse"])
                .await
                .unwrap()
                .is_none());
            if upload == 1 {
                age(db, job).await;
                // Exercise the SQL fence directly, even though put also rejects terminal saves.
                let (rev, done) = store.current(&reader, job).await;
                assert_eq!(done.unwrap().state, JobState::Done);
                for state in [JobState::Queued, JobState::Parsing, JobState::Failed] {
                    let mut late = initial(&msg);
                    late.state = state;
                    let refused = save(
                        db,
                        &rev,
                        &late,
                        checkpoint_key(job).unwrap(),
                        async |_, _, _| panic!("overwrote a visible Done"),
                    )
                    .await
                    .unwrap();
                    assert_eq!(refused, Commit::Superseded);
                }
                store.values.borrow_mut().clear();
            }
        }
    })
    .await;
}
