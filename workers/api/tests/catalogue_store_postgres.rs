use nntune_api::catalogue::{assemble_library_rows, Audio, LibraryPageRow, Playable};
use nntune_api::catalogue_detail::Kind;
use nntune_api::handlers::{Store, StoreError};
use nntune_api::track_requests::TargetKind;
use nntune_api::worker_entry::{catalogue_store_for_postgres_test, PreflightHookStore};
use std::cell::Cell;
use std::rc::Rc;
use tokio_postgres::Client;

#[path = "support/blocker_observer.rs"]
mod blocker_observer;
#[path = "support/disposable_accounts.rs"]
mod disposable_accounts;

const RELEASE: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const RECORDING: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const OTHER_RELEASE: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

async fn client(populated: bool) -> Client {
    let client = disposable_accounts::connect().await;
    client.batch_execute(
        "CREATE TEMP TABLE library (user_id TEXT, job_id TEXT, release_mbid TEXT, recording_mbids TEXT[], idempotency_key TEXT PRIMARY KEY DEFAULT gen_random_uuid()::text)",
    ).await.unwrap();
    if populated {
        client
            .execute(
                "INSERT INTO library VALUES ('u1','job-1',$1,ARRAY[$2,$2,'stored-invalid']),
             ('u1','job-0',NULL,ARRAY[]::text[]), ('other','private',$3,ARRAY[$2])",
                &[&RELEASE, &RECORDING, &OTHER_RELEASE],
            )
            .await
            .unwrap();
    }
    client
}

async fn private_client() -> Result<Client, String> {
    let client = disposable_accounts::connect_guarded()
        .await
        .map_err(|e| e.to_string())?;
    client
        .batch_execute("SET search_path = pg_temp, public")
        .await
        .map_err(|e| e.to_string())?;
    Ok(client)
}

async fn store(populated: bool, configured: bool) -> (impl Store, Rc<Cell<usize>>) {
    let attempts = Rc::new(Cell::new(0));
    let store = catalogue_store_for_postgres_test(
        client(populated).await,
        configured,
        Err(StoreError),
        attempts.clone(),
    );
    (store, attempts)
}

#[tokio::test]
async fn metered_play_adapter_writes_updates_and_respects_fence() {
    use nntune_api::ledger::prepare_play_window;
    use nntune_api::meter_sink::PlayWindowOutcome;

    let accounts = disposable_accounts::Accounts::new(1).await;
    let owner = accounts.id(0).to_owned();
    let db = &accounts.observer;
    let result: Result<(), String> = async {
        let fresh = || async {
            Ok::<_, String>(catalogue_store_for_postgres_test(
                private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)),
            ))
        };
        let window = prepare_play_window(&owner, "track", "play", 48_000, None, None, 1)
            .map_err(|_| "prepare")?;
        if fresh().await?.record_play_window(&window).await.map_err(|_| "insert")? != PlayWindowOutcome::Written {
            return Err("insert not written".into());
        }
        if fresh().await?.record_play_window(&window).await.map_err(|_| "replay")? != PlayWindowOutcome::Covered {
            return Err("replay not covered".into());
        }
        let larger = prepare_play_window(&owner, "track", "play", 96_000, None, None, 1)
            .map_err(|_| "prepare larger")?;
        if fresh().await?.record_play_window(&larger).await.map_err(|_| "update")? != PlayWindowOutcome::Written {
            return Err("larger union not written".into());
        }
        let row = db.query_one("SELECT stream_seconds, bytes_served FROM public.stream_play_ledger WHERE idempotency_key=$1", &[&window.idempotency_key]).await.map_err(|e| e.to_string())?;
        if (row.get::<_, i32>(0), row.get::<_, i64>(1)) != (2, 96_000) {
            return Err("wrong persisted metering".into());
        }
        db.execute("UPDATE public.users SET deleting_at=now() WHERE id=$1", &[&owner]).await.map_err(|e| e.to_string())?;
        let fenced = prepare_play_window(&owner, "track", "newplay", 48_000, None, None, 1)
            .map_err(|_| "prepare fenced")?;
        if fresh().await?.record_play_window(&fenced).await.map_err(|_| "fence")? != PlayWindowOutcome::Fenced {
            return Err("deleting account was not fenced".into());
        }
        let count: i64 = db.query_one("SELECT count(*) FROM public.stream_play_ledger WHERE idempotency_key=$1", &[&fenced.idempotency_key]).await.map_err(|e| e.to_string())?.get(0);
        if count != 0 { return Err("fenced write persisted".into()); }
        Ok(())
    }.await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn history_reader_decodes_metered_public_owner_rows() {
    let accounts = disposable_accounts::Accounts::new(2).await;
    let owner = accounts.id(0).to_owned();
    let other = accounts.id(1).to_owned();
    let db = &accounts.observer;
    let result: Result<(), String> = async {
        let insert = "INSERT INTO public.stream_play_ledger (idempotency_key,user_id,track_id,period_month,stream_seconds,bytes_served,recorded_at) VALUES ($1,$2,$3,'2026-11',$4,$5,$6)";
        for (key, user, track, seconds, bytes, time) in [
            (format!("play:{owner}:track:public"), &owner, "track", 12_i32, 100_i64, 10_i64),
            (format!("play:{owner}:track:private"), &owner, "track", 2, 100, 20),
            (format!("play:{owner}:track:zero"), &owner, "track", 1, 0, 30),
            (format!("play:{other}:track:foreign"), &other, "track", 3, 100, 40),
            (format!("play:{other}:track:forged"), &owner, "track", 4, 100, 50),
            (format!("play:{owner}:wrong:mismatch"), &owner, "track", 4, 100, 60),
            (format!("play:{owner}:track:bad:extra"), &owner, "track", 4, 100, 70),
            (format!("request:{owner}:track:search"), &owner, "track", 4, 100, 80),
        ] {
            db.execute(insert, &[&key, user, &track, &seconds, &bytes, &time]).await.map_err(|e| e.to_string())?;
        }
        let public = format!("play:{owner}:track:public");
        db.execute(&format!("{insert} ON CONFLICT (idempotency_key) DO NOTHING"), &[&public, &owner, &"track", &12_i32, &100_i64, &10_i64]).await.map_err(|e| e.to_string())?;
        let private = format!("play:{owner}:track:private");
        db.execute("INSERT INTO public.private_plays (user_id,play_key,marked_at) VALUES ($1,$2,1)", &[&owner, &private]).await.map_err(|e| e.to_string())?;
        let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
        let rows = store.history_list(&owner).await.map_err(|_| "read failed")?;
        if rows.len() != 1 || rows[0].play_id != "public" || rows[0].track_id != "track" || rows[0].played_at != 10 || rows[0].stream_seconds != 12 {
            return Err(format!("incorrect owner history: {rows:?}"));
        }
        for i in 0..55_i64 {
            let key = format!("play:{owner}:track:p{i:02}");
            db.execute(insert, &[&key, &owner, &"track", &1_i32, &1_i64, &(100 + i)]).await.map_err(|e| e.to_string())?;
        }
        let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
        let rows = store.history_list(&owner).await.map_err(|_| "bounded read failed")?;
        if rows.len() != 50 || rows[0].play_id != "p54" || rows[49].play_id != "p05" {
            return Err("history order or cap incorrect".into());
        }
        if rows.iter().any(|row| row.recording_mbid.is_some()) {
            return Err("a job id has no recording".into());
        }
        let ids = db.query_one("SELECT gen_random_uuid()::text, gen_random_uuid()::text, gen_random_uuid()::text", &[]).await.map_err(|e| e.to_string())?;
        let (release, recording, unmatched): (String, String, String) = (ids.get(0), ids.get(1), ids.get(2));
        let mut published = Vec::new();
        for (number, mbid) in [(1_i32, Some(&recording)), (2, None)] {
            let id: String = db.query_one(
                "INSERT INTO public.tracks (release_id, mbid, title, medium_no, track_no) VALUES ($1::text::uuid, $2::text::uuid, 'Synthetic', 1, $3) RETURNING id::text",
                &[&release, &mbid, &number],
            ).await.map_err(|e| e.to_string())?.get(0);
            published.push(id);
        }
        for (track, at) in published.iter().chain([&unmatched]).zip([1002_i64, 1001, 1000]) {
            let key = format!("play:{owner}:{track}:published");
            db.execute(insert, &[&key, &owner, track, &1_i32, &1_i64, &at]).await.map_err(|e| e.to_string())?;
        }
        let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
        let rows = store.history_list(&owner).await.map_err(|_| "published read failed")?;
        db.execute("DELETE FROM public.tracks WHERE release_id = $1::text::uuid", &[&release]).await.map_err(|e| e.to_string())?;
        let found: Vec<_> = rows[..3].iter().map(|row| (&row.track_id, row.recording_mbid.as_ref())).collect();
        if found != [(&published[0], Some(&recording)), (&published[1], None), (&unmatched, None)] {
            return Err(format!("wrong recordings for published songs: {found:?}"));
        }
        db.execute("DELETE FROM public.users WHERE id = $1", &[&owner]).await.map_err(|e| e.to_string())?;
        let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
        if !store.history_list(&owner).await.map_err(|_| "deleted read failed")?.is_empty() {
            return Err("account cascade failed".into());
        }
        let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
        if store.history_list(&other).await.map_err(|_| "other read failed")?.len() != 1 {
            return Err("surviving owner history incorrect".into());
        }
        if store.history_list(&other).await.is_ok() {
            return Err("connection failure must be opaque".into());
        }
        Ok(())
    }.await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn private_play_writer_is_owner_bound_idempotent_and_atomic() {
    let accounts = disposable_accounts::Accounts::new(2).await;
    let owner = accounts.id(0).to_owned();
    let other = accounts.id(1).to_owned();
    let db = &accounts.observer;
    let result: Result<(), String> = async {
        let fresh = || async { Ok::<_, String>(catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)))) };
        let key = format!("play:{owner}:Track:Play");
        let other_key = format!("play:{other}:Track:Play");
        for at in [0, 22] {
            fresh().await?.mark_private_play(&owner, "Track", &key, at).await.map_err(|_| "mark failed")?;
        }
        fresh().await?.mark_private_play(&other, "Track", &other_key, 253_402_300_799).await.map_err(|_| "upper boundary failed")?;
        let timestamp: i64 = db.query_one("SELECT marked_at FROM public.private_plays WHERE user_id=$1 AND play_key=$2", &[&owner, &key]).await.map_err(|e| e.to_string())?.get(0);
        if timestamp != 0 { return Err("replay changed timestamp".into()); }
        let lower = format!("play:{owner}:Track:play");
        fresh().await?.mark_private_play(&owner, "Track", &lower, 1).await.map_err(|_| "case-sensitive mark failed")?;
        let count: i64 = db.query_one("SELECT count(*) FROM public.private_plays WHERE user_id=$1 AND play_key IN ($2,$3)", &[&owner, &key, &lower]).await.map_err(|e| e.to_string())?.get(0);
        if count != 2 { return Err("distinct case keys collapsed".into()); }
        let missing = format!("{owner}-missing");
        let missing_key = format!("play:{missing}:Track:Play");
        for (id, track, candidate, at) in [(&other, "Track", key.as_str(), 1), (&owner, "track", key.as_str(), 1), (&owner, "Track", "play:bad", 1), (&missing, "Track", missing_key.as_str(), 1), (&owner, "Track", key.as_str(), 253_402_300_800)] {
            if fresh().await?.mark_private_play(id, track, candidate, at).await.is_ok() { return Err("invalid write accepted".into()); }
        }
        let failed_key = format!("play:{owner}:Track:rollback");
        let failing = fresh().await?;
        let reached = Rc::new(Cell::new(false));
        let marker = reached.clone();
        failing.set_preflight_hook("private-play-mark", Box::new(move || Box::pin(async move { marker.set(true); Err(StoreError) })));
        if failing.mark_private_play(&owner, "Track", &failed_key, 1).await.is_ok() || !reached.get() { return Err("rollback hook not reached".into()); }
        let count: i64 = db.query_one("SELECT count(*) FROM public.private_plays WHERE user_id=$1 AND play_key=$2", &[&owner, &failed_key]).await.map_err(|e| e.to_string())?.get(0);
        if count != 0 { return Err("failed write persisted".into()); }
        db.execute("UPDATE public.users SET deleting_at=now() WHERE id=$1", &[&owner]).await.map_err(|e| e.to_string())?;
        let unreachable = fresh().await?;
        let reached = Rc::new(Cell::new(false));
        let marker = reached.clone();
        unreachable.set_preflight_hook("private-play-mark", Box::new(move || Box::pin(async move { marker.set(true); Ok(()) })));
        if unreachable.mark_private_play(&owner, "Track", &key, 1).await.is_ok() || reached.get() { return Err("deleting account reached mutation hook".into()); }
        db.execute("DELETE FROM public.users WHERE id=$1", &[&owner]).await.map_err(|e| e.to_string())?;
        let counts = db.query_one("SELECT count(*) FILTER (WHERE user_id=$1), count(*) FILTER (WHERE user_id=$2) FROM public.private_plays", &[&owner, &other]).await.map_err(|e| e.to_string())?;
        if counts.get::<_, i64>(0) != 0 || counts.get::<_, i64>(1) != 1 { return Err("cascade or owner isolation failed".into()); }
        let failed = private_client().await?;
        failed.batch_execute("BEGIN").await.map_err(|e| e.to_string())?;
        let _ = failed.batch_execute("SELECT 1/0").await;
        let broken = catalogue_store_for_postgres_test(failed, false, Err(StoreError), Rc::new(Cell::new(0)));
        if !matches!(broken.mark_private_play(&other, "Track", &other_key, 1).await, Err(StoreError)) { return Err("store failure was not opaque".into()); }
        Ok(())
    }.await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn private_play_writer_serializes_with_account_deletion() {
    let accounts = disposable_accounts::Accounts::new(2).await;
    let owner = accounts.id(0).to_owned();
    let other = accounts.id(1).to_owned();
    let observer = &accounts.observer;
    let locker = client(false).await;
    let result: Result<(), String> = async {
        for deleting in [false, true] {
            locker
                .batch_execute("BEGIN")
                .await
                .map_err(|e| e.to_string())?;
            if deleting {
                locker
                    .execute(
                        "UPDATE public.users SET deleting_at=now() WHERE id=$1",
                        &[&owner],
                    )
                    .await
                    .map_err(|e| e.to_string())?;
            } else {
                locker
                    .query_one(
                        "SELECT id FROM public.users WHERE id=$1 FOR UPDATE",
                        &[&owner],
                    )
                    .await
                    .map_err(|e| e.to_string())?;
            }
            let locker_pid: i32 = locker
                .query_one("SELECT pg_backend_pid()", &[])
                .await
                .map_err(|e| e.to_string())?
                .get(0);
            let writer = private_client().await?;
            let writer_pid: i32 = writer
                .query_one("SELECT pg_backend_pid()", &[])
                .await
                .map_err(|e| e.to_string())?
                .get(0);
            let store = catalogue_store_for_postgres_test(
                writer,
                false,
                Err(StoreError),
                Rc::new(Cell::new(0)),
            );
            let key = format!("play:{owner}:Track:race{deleting}");
            let mark = store.mark_private_play(&owner, "Track", &key, 1);
            tokio::pin!(mark);
            blocker_observer::observe_blocked(observer, locker_pid, writer_pid, mark.as_mut())
                .await?;
            let unrelated = catalogue_store_for_postgres_test(
                private_client().await?,
                false,
                Err(StoreError),
                Rc::new(Cell::new(0)),
            );
            unrelated
                .mark_private_play(&other, "Track", &format!("play:{other}:Track:race"), 1)
                .await
                .map_err(|_| "unrelated writer blocked")?;
            locker
                .batch_execute("COMMIT")
                .await
                .map_err(|e| e.to_string())?;
            if mark.await.is_ok() == deleting {
                return Err("wrong outcome after lock release".into());
            }
            let count: i64 = observer
                .query_one(
                    "SELECT count(*) FROM public.private_plays WHERE user_id=$1 AND play_key=$2",
                    &[&owner, &key],
                )
                .await
                .map_err(|e| e.to_string())?
                .get(0);
            if count != i64::from(!deleting) {
                return Err("wrong persisted race outcome".into());
            }
        }
        Ok(())
    }
    .await;
    let _ = locker.batch_execute("ROLLBACK").await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn private_play_probe_is_owner_bound_and_fail_closed() {
    let accounts = disposable_accounts::Accounts::new(2).await;
    let owner = accounts.id(0).to_owned();
    let other = accounts.id(1).to_owned();
    let db = &accounts.observer;
    let result: Result<(), String> = async {
        let key = format!("play:{owner}:Track:Play");
        let other_key = format!("play:{other}:Track:Play");
        let fresh = || async {
            Ok::<_, String>(catalogue_store_for_postgres_test(
                private_client().await?,
                false,
                Err(StoreError),
                Rc::new(Cell::new(0)),
            ))
        };
        if fresh()
            .await?
            .private_play_marked(&owner, "Track", &key)
            .await
            .map_err(|_| "probe")?
        {
            return Err("missing mark present".into());
        }
        db.execute(
            "INSERT INTO public.private_plays (user_id, play_key, marked_at) VALUES ($1, $2, 11), ($3, $4, 33)",
            &[&owner, &key, &other, &other_key],
        ).await.map_err(|e| e.to_string())?;
        if !fresh().await?.private_play_marked(&owner, "Track", &key).await.map_err(|_| "present probe")? {
            return Err("seeded mark missing".into());
        }
        let missing = format!("{owner}-missing");
        let missing_key = format!("play:{missing}:Track:Play");
        for (id, track, candidate) in [
            (&other, "Track", key.as_str()),
            (&owner, "track", key.as_str()),
            (&owner, "Track", "play:bad"),
            (&missing, "Track", missing_key.as_str()),
        ] {
            if fresh()
                .await?
                .private_play_marked(id, track, candidate)
                .await
                .is_ok()
            {
                return Err("invalid binding accepted".into());
            }
        }
        let lower = format!("play:{owner}:Track:play");
        if fresh()
            .await?
            .private_play_marked(&owner, "Track", &lower)
            .await
            .map_err(|_| "case probe")?
        {
            return Err("case mismatch".into());
        }
        db.execute(
            "UPDATE public.users SET deleting_at = now() WHERE id = $1",
            &[&owner],
        )
        .await
        .map_err(|e| e.to_string())?;
        if fresh()
            .await?
            .private_play_marked(&owner, "Track", &key)
            .await
            .is_ok()
        {
            return Err("deleting account accepted".into());
        }
        db.execute("DELETE FROM public.users WHERE id = $1", &[&owner])
            .await
            .map_err(|e| e.to_string())?;
        if fresh()
            .await?
            .private_play_marked(&owner, "Track", &key)
            .await
            .is_ok()
            || !fresh()
                .await?
                .private_play_marked(&other, "Track", &other_key)
                .await
                .map_err(|_| "survivor probe")?
        {
            return Err("cascade or survivor failed".into());
        }
        let count: i64 = db
            .query_one(
                "SELECT count(*) FROM public.private_plays WHERE user_id=$1",
                &[&owner],
            )
            .await
            .map_err(|e| e.to_string())?
            .get(0);
        if count != 0 {
            return Err("mark did not cascade".into());
        }
        let failed = private_client().await?;
        failed
            .batch_execute("BEGIN")
            .await
            .map_err(|e| e.to_string())?;
        let _ = failed.batch_execute("SELECT 1/0").await;
        let broken = catalogue_store_for_postgres_test(
            failed,
            false,
            Err(StoreError),
            Rc::new(Cell::new(0)),
        );
        if !matches!(
            broken
                .private_play_marked(&other, "Track", &other_key)
                .await,
            Err(StoreError)
        ) {
            return Err("failure not opaque".into());
        }
        Ok(())
    }
    .await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn private_session_active_observes_owner_and_server_time() {
    let accounts = disposable_accounts::Accounts::new(2).await;
    let owner = accounts.id(0).to_owned();
    let other = accounts.id(1).to_owned();
    let observer = &accounts.observer;
    let result: Result<(), String> = async {
        observer.execute("INSERT INTO public.private_sessions VALUES ($1,'Session',253402300799), ($1,'expired',0), ($2,'foreign',253402300799)", &[&owner, &other]).await.map_err(|e| e.to_string())?;
        for (id, session, expected) in [(&owner, "Session", true), (&owner, "session", false), (&owner, "expired", false), (&owner, "absent", false), (&owner, "foreign", false), (&other, "Session", false)] {
            let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
            if store.private_session_active(id, session).await.map_err(|_| "lookup failed")? != expected { return Err("incorrect active-session result".into()); }
        }
        for (id, session) in [(format!("{owner}-missing"), "Session"), (owner.clone(), ""), (owner.clone(), "bad\0id"), (owner.clone(), &"x".repeat(129))] {
            let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
            if store.private_session_active(&id, session).await.is_ok() { return Err("invalid lookup succeeded".into()); }
        }
        observer.execute("UPDATE public.users SET deleting_at = now() WHERE id = $1", &[&owner]).await.map_err(|e| e.to_string())?;
        let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
        if store.private_session_active(&owner, "Session").await.is_ok() { return Err("deleting account accepted".into()); }
        let failed = private_client().await?;
        failed.batch_execute("BEGIN").await.map_err(|e| e.to_string())?;
        let _ = failed.batch_execute("SELECT 1/0").await;
        let broken = catalogue_store_for_postgres_test(failed, false, Err(StoreError), Rc::new(Cell::new(0)));
        if !matches!(broken.private_session_active(&other, "foreign").await, Err(StoreError)) { return Err("database failure was not opaque".into()); }
        Ok(())
    }.await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn private_session_upsert_rolls_back_after_mutation() {
    let accounts = disposable_accounts::Accounts::new(2).await;
    let owner = accounts.id(0).to_owned();
    let other = accounts.id(1).to_owned();
    let observer = &accounts.observer;
    let result: Result<(), String> = async {
        observer.execute("INSERT INTO public.private_sessions VALUES ($1,'keep',11), ($2,'target',12)",
            &[&owner, &other]).await.map_err(|e| e.to_string())?;
        for (session, expiry, inject) in [("target", 30_u64, true), ("target", 40, false),
            ("target", 20, false), ("target", 60, false), ("target", 10, true)] {
            let reached = Rc::new(Cell::new(false));
            let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
            if inject {
                let marker = reached.clone();
                store.set_preflight_hook("private-session-upsert", Box::new(move || Box::pin(async move {
                    marker.set(true);
                    Err(StoreError)
                })));
            }
            let outcome = store.upsert_private_session(&owner, session, expiry).await;
            if outcome.is_err() != inject || reached.get() != inject {
                return Err(format!("unexpected outcome or hook reachability for expiry {expiry}"));
            }
            observer.batch_execute("BEGIN").await.map_err(|e| e.to_string())?;
            observer.query_one("SELECT id FROM public.users WHERE id = $1 FOR UPDATE", &[&owner]).await.map_err(|e| e.to_string())?;
            let rows = observer.query("SELECT user_id,session_id,expires_at FROM public.private_sessions WHERE user_id IN ($1,$2) ORDER BY user_id,session_id", &[&owner, &other]).await.map_err(|e| e.to_string())?;
            let actual: Vec<(String, String, i64)> = rows.iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect();
            observer.batch_execute("COMMIT").await.map_err(|e| e.to_string())?;
            let mut expected = vec![(owner.clone(), "keep".into(), 11), (other.clone(), "target".into(), 12)];
            if expiry != 30 { expected.push((owner.clone(), "target".into(), match expiry { 40 => 40, 20 => 20, _ => 60 })); }
            expected.sort();
            if actual != expected { return Err(format!("unexpected committed rows after expiry {expiry}")); }
        }
        let missing = format!("{owner}-missing");
        for (id, session, expiry) in [
            (owner.as_str(), "", 1_u64),
            (owner.as_str(), "\0", 1),
            (owner.as_str(), "target", u64::MAX),
            (owner.as_str(), "target", 253_402_300_800),
            (owner.as_str(), &"x".repeat(129), 1),
            (missing.as_str(), "target", 1),
        ] {
            let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
            if store.upsert_private_session(id, session, expiry).await.is_ok() {
                return Err("invalid or missing-account upsert succeeded".into());
            }
        }
        observer.batch_execute("BEGIN").await.map_err(|e| e.to_string())?;
        observer.query_one("SELECT session_id FROM public.private_sessions WHERE user_id = $1 AND session_id = 'target' FOR UPDATE", &[&owner]).await.map_err(|e| e.to_string())?;
        let failed_mutation = private_client().await?;
        failed_mutation.batch_execute("SET lock_timeout = '200ms'").await.map_err(|e| e.to_string())?;
        let store = catalogue_store_for_postgres_test(failed_mutation, false, Err(StoreError), Rc::new(Cell::new(0)));
        if !matches!(store.upsert_private_session(&owner, "target", 99).await, Err(StoreError)) {
            return Err("mutation failure did not return opaque store error".into());
        }
        drop(store);
        observer.batch_execute("ROLLBACK").await.map_err(|e| e.to_string())?;
        let failed = private_client().await?;
        failed.batch_execute("BEGIN").await.map_err(|e| e.to_string())?;
        if failed.batch_execute("SELECT 1/0").await.is_ok() {
            return Err("database failure injection did not abort the transaction".into());
        }
        let store = catalogue_store_for_postgres_test(failed, false, Err(StoreError), Rc::new(Cell::new(0)));
        if !matches!(store.upsert_private_session(&owner, "target", 99).await, Err(StoreError)) {
            return Err("database failure did not return opaque store error".into());
        }
        drop(store);
        observer.execute("UPDATE public.users SET deleting_at = now() WHERE id = $1", &[&owner]).await.map_err(|e| e.to_string())?;
        let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
        if store.upsert_private_session(&owner, "target", 99).await.is_ok() {
            return Err("deleting-account upsert succeeded".into());
        }
        let rows = observer.query("SELECT user_id,session_id,expires_at FROM public.private_sessions WHERE user_id IN ($1,$2) ORDER BY user_id,session_id", &[&owner, &other]).await.map_err(|e| e.to_string())?;
        let actual: Vec<(String, String, i64)> = rows.iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect();
        let mut expected = vec![(owner.clone(), "keep".into(), 11), (owner.clone(), "target".into(), 60), (other.clone(), "target".into(), 12)];
        expected.sort();
        if actual != expected { return Err("failed upsert changed scoped rows".into()); }
        observer.execute("UPDATE public.users SET deleting_at = NULL WHERE id = $1", &[&owner]).await.map_err(|e| e.to_string())?;
        let wide = "é".repeat(128);
        for (session, expiry) in [("A", 0_u64), ("a", 1), (wide.as_str(), 2)] {
            let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
            store.upsert_private_session(&owner, session, expiry).await.map_err(|_| "valid session rejected".to_string())?;
            let row = observer.query_one("SELECT expires_at FROM public.private_sessions WHERE user_id = $1 AND session_id = $2", &[&owner, &session]).await.map_err(|e| e.to_string())?;
            if row.get::<_, i64>(0) != expiry as i64 { return Err("unexpected boundary expiration".into()); }
        }
        let cases = observer.query("SELECT session_id FROM public.private_sessions WHERE user_id = $1 AND session_id IN ('A', 'a')", &[&owner]).await.map_err(|e| e.to_string())?;
        if cases.len() != 2 { return Err("case-distinct sessions did not coexist".into()); }
        Ok(())
    }.await;
    let _ = observer.batch_execute("ROLLBACK").await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn private_session_blocked_mutation_releases_account_fence() {
    let accounts = disposable_accounts::Accounts::new(1).await;
    let owner = accounts.id(0).to_owned();
    let observer = &accounts.observer;
    let locker = client(false).await;
    let result: Result<(), String> = async {
        observer.execute("INSERT INTO public.private_sessions VALUES ($1, 'target', 10)", &[&owner]).await.map_err(|e| e.to_string())?;
        locker.batch_execute("BEGIN").await.map_err(|e| e.to_string())?;
        locker.query_one("SELECT session_id FROM public.private_sessions WHERE user_id = $1 AND session_id = 'target' FOR UPDATE", &[&owner]).await.map_err(|e| e.to_string())?;
        let locker_pid: i32 = locker.query_one("SELECT pg_backend_pid()", &[]).await.map_err(|e| e.to_string())?.get(0);
        let writer = private_client().await?;
        writer.batch_execute("SET statement_timeout = 0; SET lock_timeout = 0").await.map_err(|e| e.to_string())?;
        let writer_pid: i32 = writer.query_one("SELECT pg_backend_pid()", &[]).await.map_err(|e| e.to_string())?.get(0);
        let store = catalogue_store_for_postgres_test(writer, false, Err(StoreError), Rc::new(Cell::new(0)));
        let upsert = store.upsert_private_session(&owner, "target", 99);
        tokio::pin!(upsert);
        blocker_observer::observe_blocked(observer, locker_pid, writer_pid, upsert.as_mut()).await?;
        if !matches!(tokio::time::timeout(std::time::Duration::from_secs(20), upsert).await, Ok(Err(StoreError))) {
            return Err("blocked mutation did not return a bounded opaque error".into());
        }
        observer.batch_execute("BEGIN; SET LOCAL lock_timeout = '2s'").await.map_err(|e| e.to_string())?;
        observer.query_one("SELECT id FROM public.users WHERE id = $1 FOR UPDATE", &[&owner]).await.map_err(|e| e.to_string())?;
        let expiry: i64 = observer.query_one("SELECT expires_at FROM public.private_sessions WHERE user_id = $1 AND session_id = 'target'", &[&owner]).await.map_err(|e| e.to_string())?.get(0);
        observer.batch_execute("COMMIT").await.map_err(|e| e.to_string())?;
        if expiry != 10 { return Err("blocked mutation changed the stored expiration".into()); }
        Ok(())
    }.await;
    let _ = observer.batch_execute("ROLLBACK").await;
    let _ = locker.batch_execute("ROLLBACK").await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn private_session_upsert_respects_account_fence() {
    let accounts = disposable_accounts::Accounts::new(2).await;
    let owner = accounts.id(0).to_owned();
    let other = accounts.id(1).to_owned();
    let locker = client(false).await;
    let observer = &accounts.observer;
    let result: Result<(), String> = async {
        locker.batch_execute("BEGIN").await.map_err(|e| e.to_string())?;
        locker.execute("UPDATE public.users SET deleting_at = now() WHERE id = $1", &[&owner]).await.map_err(|e| e.to_string())?;
        let blocked = private_client().await?;
        let blocked_pid: i32 = blocked.query_one("SELECT pg_backend_pid()", &[]).await.map_err(|e| e.to_string())?.get(0);
        let locker_pid: i32 = locker.query_one("SELECT pg_backend_pid()", &[]).await.map_err(|e| e.to_string())?.get(0);
        let store = catalogue_store_for_postgres_test(blocked, false, Err(StoreError), Rc::new(Cell::new(0)));
        let upsert = store.upsert_private_session(&owner, "absent", 10);
        tokio::pin!(upsert);
        blocker_observer::observe_blocked(&observer, locker_pid, blocked_pid, upsert.as_mut()).await?;
        let unrelated = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
        unrelated.upsert_private_session(&other, "absent", 20).await.map_err(|_| "unrelated account blocked".to_string())?;
        locker.batch_execute("COMMIT").await.map_err(|e| e.to_string())?;
        if upsert.await.is_ok() { return Err("upsert accepted committed deletion".into()); }
        let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
        if store.upsert_private_session(&owner, "absent", 10).await.is_ok() {
            return Err("upsert accepted account after deletion fence committed".into());
        }
        observer.execute("UPDATE public.users SET deleting_at = NULL WHERE id = $1", &[&owner]).await.map_err(|e| e.to_string())?;
        locker.batch_execute("BEGIN").await.map_err(|e| e.to_string())?;
        locker.query_one("SELECT id FROM public.users WHERE id = $1 FOR UPDATE", &[&owner]).await.map_err(|e| e.to_string())?;
        let blocked = private_client().await?;
        let blocked_pid: i32 = blocked.query_one("SELECT pg_backend_pid()", &[]).await.map_err(|e| e.to_string())?.get(0);
        let store = catalogue_store_for_postgres_test(blocked, false, Err(StoreError), Rc::new(Cell::new(0)));
        let upsert = store.upsert_private_session(&owner, "absent", 10);
        tokio::pin!(upsert);
        blocker_observer::observe_blocked(&observer, locker_pid, blocked_pid, upsert.as_mut()).await?;
        locker.batch_execute("COMMIT").await.map_err(|e| e.to_string())?;
        upsert.await.map_err(|_| "upsert failed after exclusive lock released".to_string())?;
        let rows = observer.query("SELECT user_id,session_id,expires_at FROM public.private_sessions WHERE user_id IN ($1,$2) ORDER BY user_id", &[&owner, &other]).await.map_err(|e| e.to_string())?;
        let actual: Vec<(String, String, i64)> = rows.iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect();
        let mut expected = vec![(owner.clone(), "absent".into(), 10), (other.clone(), "absent".into(), 20)];
        expected.sort();
        if actual != expected { return Err("unexpected rows after fence controls".into()); }

        let first_client = private_client().await?;
        let first_pid: i32 = first_client.query_one("SELECT pg_backend_pid()", &[]).await.map_err(|e| e.to_string())?.get(0);
        let first = catalogue_store_for_postgres_test(first_client, false, Err(StoreError), Rc::new(Cell::new(0)));
        let reached = Rc::new(Cell::new(false));
        let release = Rc::new(Cell::new(false));
        let (hook_reached, hook_release) = (reached.clone(), release.clone());
        first.set_preflight_hook("private-session-upsert", Box::new(move || Box::pin(async move {
            hook_reached.set(true);
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while !hook_release.get() { tokio::time::sleep(std::time::Duration::from_millis(10)).await; }
            }).await.map_err(|_| StoreError)?;
            Ok(())
        })));
        let writer = first.upsert_private_session(&owner, "writer-one", 30);
        tokio::pin!(writer);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !reached.get() {
                tokio::select! {
                    _ = writer.as_mut() => return Err("first writer finished before its hook".to_string()),
                    _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => {}
                }
            }
            Ok(())
        }).await.map_err(|_| "first writer did not reach its hook".to_string())??;
        let second_client = private_client().await?;
        let second_pid: i32 = second_client.query_one("SELECT pg_backend_pid()", &[]).await.map_err(|e| e.to_string())?.get(0);
        let second = catalogue_store_for_postgres_test(second_client, false, Err(StoreError), Rc::new(Cell::new(0)));
        let waiter = second.upsert_private_session(&owner, "writer-two", 40);
        tokio::pin!(waiter);
        blocker_observer::observe_blocked(observer, first_pid, second_pid, waiter.as_mut()).await?;
        let unrelated = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
        unrelated.upsert_private_session(&other, "writer-three", 50).await.map_err(|_| "unrelated writer blocked".to_string())?;
        release.set(true);
        writer.await.map_err(|_| "first writer failed".to_string())?;
        waiter.await.map_err(|_| "second writer failed after release".to_string())?;
        let count: i64 = observer.query_one("SELECT count(*) FROM public.private_sessions WHERE (user_id = $1 AND session_id IN ('writer-one','writer-two')) OR (user_id = $2 AND session_id = 'writer-three')", &[&owner, &other]).await.map_err(|e| e.to_string())?.get(0);
        if count != 3 { return Err("writer controls did not commit all sessions".into()); }
        Ok(())
    }.await;
    let _ = locker.batch_execute("ROLLBACK").await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn shared_memberships_use_production_queries_without_private_leaks() {
    use nntune_api::catalogue::*;
    let app = client(true).await;
    app.execute(
        "INSERT INTO library VALUES (NULL, 'shared', $1, ARRAY[upper($2)]),
         ('u1', upper($2), NULL, ARRAY[]::text[])",
        &[&OTHER_RELEASE, &RECORDING],
    )
    .await
    .unwrap();
    for caller in ["u1", "fresh-a", "fresh-b"] {
        let releases = app
            .query(catalogue_member_releases_statement(), &[&caller])
            .await
            .unwrap();
        let ids: Vec<String> = releases.iter().map(|r| r.get(0)).collect();
        assert!(ids.iter().any(|id| id == OTHER_RELEASE));
        assert_eq!(ids.iter().any(|id| id == RELEASE), caller == "u1");
        let pairs = app
            .query(catalogue_member_track_pairs_statement(), &[&caller])
            .await
            .unwrap();
        assert_eq!(pairs.len(), if caller == "u1" { 3 } else { 1 });
        for release in [RELEASE, OTHER_RELEASE] {
            let is_member = caller == "u1" || release == OTHER_RELEASE;
            assert_eq!(
                app.query(
                    catalogue_release_membership_statement(),
                    &[&caller, &release]
                )
                .await
                .unwrap()
                .len(),
                usize::from(is_member)
            );
        }
        let page = app
            .query(library_page_statement(), &[&caller, &50_i64])
            .await
            .unwrap();
        assert_eq!(page.len(), if caller == "u1" { 6 } else { 1 });
        assert!(page.iter().all(|r| r.get::<_, String>(0) != "private"));
        let shared = page
            .iter()
            .find(|row| row.get::<_, &str>("job_id") == "shared")
            .unwrap();
        assert_eq!(shared.get::<_, bool>("recording_job_match"), caller == "u1");
    }
}

#[tokio::test]
async fn member_target_queries_isolate_caller_and_kind() {
    use nntune_api::target_identity::TargetKind;
    async fn seeded() -> Client {
        let app = client(false).await;
        app.batch_execute(
            "INSERT INTO library (user_id, job_id, release_mbid, recording_mbids) VALUES
             ('u1', 'Job_Own', 'AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA', ARRAY['BBBBBBBB-BBBB-4BBB-8BBB-BBBBBBBBBBBB', 'opaque-invalid']),
             (NULL, 'Job_Shared', 'cccccccc-cccc-4ccc-8ccc-cccccccccccc', ARRAY['dddddddd-dddd-4ddd-8ddd-dddddddddddd']),
             ('other', 'Job_Private', 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee', ARRAY['ffffffff-ffff-4fff-8fff-ffffffffffff']),
             ('u1', '11111111-1111-1111-1111-AAAAAAAAAAAA', NULL, ARRAY[]::text[])"
        ).await.unwrap();
        app
    }
    for (kind, target, expected) in [
        (TargetKind::Track, "Job_Own", true),
        (TargetKind::Track, "job_own", false),
        (
            TargetKind::Track,
            "11111111-1111-1111-1111-AAAAAAAAAAAA",
            true,
        ),
        (
            TargetKind::Track,
            "11111111-1111-1111-1111-aaaaaaaaaaaa",
            false,
        ),
        (TargetKind::Track, "OPAQUE-INVALID", false),
        (TargetKind::Track, "Job_Shared", true),
        (TargetKind::Track, "Job_Private", false),
        (
            TargetKind::Track,
            "BBBBBBBB-BBBB-4BBB-8BBB-BBBBBBBBBBBB",
            true,
        ),
        (
            TargetKind::Track,
            "DDDDDDDD-DDDD-4DDD-8DDD-DDDDDDDDDDDD",
            true,
        ),
        (
            TargetKind::Track,
            "ffffffff-ffff-4fff-8fff-ffffffffffff",
            false,
        ),
        (TargetKind::Track, RELEASE, false),
        (
            TargetKind::Release,
            "AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA",
            true,
        ),
        (TargetKind::Release, OTHER_RELEASE, true),
        (
            TargetKind::Release,
            "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
            false,
        ),
        (TargetKind::Release, RECORDING, false),
        (TargetKind::Release, "Job_Own", false),
        (TargetKind::Track, "missing", false),
        (TargetKind::Release, "missing", false),
        (TargetKind::Track, "x' OR true --", false),
        (TargetKind::Release, "x' OR true --", false),
    ] {
        let attempts = Rc::new(Cell::new(0));
        let store = catalogue_store_for_postgres_test(
            seeded().await,
            false,
            Err(StoreError),
            attempts.clone(),
        );
        assert_eq!(
            store
                .catalogue_member_target("u1", kind, target)
                .await
                .unwrap(),
            expected,
            "{kind:?} {target}"
        );
        assert_eq!(attempts.get(), 0);
        if matches!(kind, TargetKind::Track) {
            let shared = matches!(
                target,
                "Job_Shared" | "DDDDDDDD-DDDD-4DDD-8DDD-DDDDDDDDDDDD"
            );
            let store = catalogue_store_for_postgres_test(
                seeded().await,
                false,
                Err(StoreError),
                Rc::new(Cell::new(0)),
            );
            assert_eq!(
                store.owned_track_target("u1", target).await.unwrap(),
                expected && !shared,
                "owned {target}"
            );
        }
    }
    let store = catalogue_store_for_postgres_test(
        seeded().await,
        false,
        Err(StoreError),
        Rc::new(Cell::new(0)),
    );
    assert!(
        !store
            .catalogue_member_target("u1' OR true --", TargetKind::Track, "Job_Own")
            .await
            .unwrap(),
        "owner must also be bound"
    );
    let app = seeded().await;
    app.batch_execute("DROP TABLE library").await.unwrap();
    let store =
        catalogue_store_for_postgres_test(app, false, Err(StoreError), Rc::new(Cell::new(0)));
    assert!(store
        .catalogue_member_target("u1", TargetKind::Track, "Job_Own")
        .await
        .is_err());
}

#[tokio::test]
async fn api_key_track_membership_switches_to_active_owned_libraries() {
    async fn seeded() -> Client {
        let app = client(false).await;
        app.batch_execute("BEGIN").await.unwrap();
        app.batch_execute(include_str!("fixtures/private_playlist_tables.sql"))
            .await
            .unwrap();
        app.batch_execute(
            "INSERT INTO public.users (id, email, created_at) VALUES
               ('u1', 'owned-play@example.invalid', 1), ('u2', 'other-play@example.invalid', 1);
             INSERT INTO public.tracks (id, mbid, release_id, title, medium_no, track_no) VALUES
               ('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb',
                gen_random_uuid(), 'Normalized only', 1, 1),
               ('cccccccc-cccc-4ccc-8ccc-cccccccccccc', NULL, gen_random_uuid(), 'Shared only', 1, 1),
               ('dddddddd-dddd-4ddd-8ddd-dddddddddddd', NULL, gen_random_uuid(), 'Foreign', 1, 1),
               ('eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee', NULL, gen_random_uuid(), 'Deleting', 1, 1),
               ('ffffffff-ffff-4fff-8fff-ffffffffffff', NULL, gen_random_uuid(), 'Removed', 1, 1);
             INSERT INTO public.libraries (user_id, name, deleting_at) VALUES
               ('u1', 'Active', NULL), ('u1', 'Deleting', now()), ('u2', 'Foreign', NULL);
             INSERT INTO public.library_tracks (library_id, track_id)
             SELECT id, target::uuid FROM public.libraries
             JOIN (VALUES
               ('Active', 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'),
               ('Active', 'ffffffff-ffff-4fff-8fff-ffffffffffff'),
               ('Foreign', 'dddddddd-dddd-4ddd-8ddd-dddddddddddd'),
               ('Deleting', 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee')
             ) AS membership(library_name, target) ON name = library_name;
             DELETE FROM public.library_tracks WHERE track_id = 'ffffffff-ffff-4fff-8fff-ffffffffffff';
             INSERT INTO library (user_id, job_id, recording_mbids) VALUES
               ('u1', 'legacy-only', ARRAY['eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee',
                                           'ffffffff-ffff-4fff-8fff-ffffffffffff']),
               (NULL, 'shared-only', ARRAY['cccccccc-cccc-4ccc-8ccc-cccccccccccc']);",
        )
        .await
        .unwrap();
        app
    }
    for (target, expected) in [
        ("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", true),
        ("AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA", true),
        ("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", false),
        ("cccccccc-cccc-4ccc-8ccc-cccccccccccc", false),
        ("dddddddd-dddd-4ddd-8ddd-dddddddddddd", false),
        ("eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee", false),
        ("ffffffff-ffff-4fff-8fff-ffffffffffff", false),
        ("legacy-only", false),
    ] {
        let store = catalogue_store_for_postgres_test(
            seeded().await,
            false,
            Err(StoreError),
            Rc::new(Cell::new(0)),
        );
        assert_eq!(
            store.owned_track_target("u1", target).await.unwrap(),
            expected,
            "{target}"
        );
    }
}

#[tokio::test]
async fn taste_collection_is_bounded_scoped_and_fails_closed() {
    async fn seeded() -> Client {
        let app = client(false).await;
        app.batch_execute("BEGIN;
            INSERT INTO public.users (id,email,created_at) VALUES ('collection-owner','collection-owner@example.invalid',1), ('collection-other','collection-other@example.invalid',1);
            INSERT INTO public.account_taste SELECT 'collection-owner', 'track', 'Job-' || i, 'love', NULL, i, i FROM generate_series(1, 501) i;
            INSERT INTO public.account_taste VALUES
                ('collection-owner','release','Job-501','love',NULL,502,502),
                ('collection-owner','track','job-501','dislike',NULL,503,503),
                ('collection-owner','track','hide','hide',NULL,504,504),
                ('collection-owner','track','ban','ban',NULL,505,505),
                ('collection-owner','track','past','snooze',99,506,506),
                ('collection-owner','track','equal','snooze',100,507,507),
                ('collection-owner','track','future','snooze',101,508,508),
                ('collection-other','track','private','love',NULL,999,999)").await.unwrap();
        app
    }
    let store = catalogue_store_for_postgres_test(
        seeded().await,
        false,
        Err(StoreError),
        Rc::new(Cell::new(0)),
    );
    let rows = store.taste_list("collection-owner", 100).await.unwrap();
    assert_eq!(rows.len(), 500);
    assert!(rows.windows(2).all(|p| p[0].updated_at >= p[1].updated_at));
    for kind in ["track", "release"] {
        assert!(rows
            .iter()
            .any(|r| r.kind == kind && r.target_id == "Job-501" && r.signal == "love"));
    }
    for (id, signal) in [
        ("job-501", "dislike"),
        ("hide", "hide"),
        ("ban", "ban"),
        ("future", "snooze"),
    ] {
        assert!(rows.iter().any(|r| r.target_id == id && r.signal == signal));
    }
    for id in ["past", "equal", "private", "Job-1"] {
        assert!(!rows.iter().any(|r| r.target_id == id));
    }
    assert_eq!(rows[0].snooze_until, Some(101));
    drop(store);
    for owner in ["absent", "collection-owner' OR true --"] {
        let store = catalogue_store_for_postgres_test(
            client(false).await,
            false,
            Err(StoreError),
            Rc::new(Cell::new(0)),
        );
        assert!(store.taste_list(owner, 100).await.unwrap().is_empty());
    }
    let store = catalogue_store_for_postgres_test(
        client(false).await,
        false,
        Err(StoreError),
        Rc::new(Cell::new(0)),
    );
    assert!(store
        .taste_list("collection-owner", u64::MAX)
        .await
        .is_err());
    let app = seeded().await;
    assert!(app.batch_execute("SELECT 1/0").await.is_err());
    let store =
        catalogue_store_for_postgres_test(app, false, Err(StoreError), Rc::new(Cell::new(0)));
    assert!(store.taste_list("collection-owner", 100).await.is_err());
}

#[tokio::test]
async fn likes_collection_is_bounded_scoped_and_fails_closed() {
    async fn seeded() -> Client {
        let app = client(false).await;
        app.batch_execute("BEGIN;
            INSERT INTO public.users (id,email,created_at) VALUES ('likes-owner','likes-owner@example.invalid',1), ('likes-other','likes-other@example.invalid',1);
            INSERT INTO public.account_taste SELECT 'likes-owner', 'track', 'Job-' || i, 'love', NULL, i, i FROM generate_series(1, 501) i;
            INSERT INTO public.account_taste VALUES
                ('likes-owner','release','Job-501','love',NULL,502,502),
                ('likes-owner','track','job-501','dislike',NULL,503,503),
                ('likes-owner','track','hide','hide',NULL,504,504),
                ('likes-owner','track','ban','ban',NULL,505,505),
                ('likes-owner','track','past','snooze',99,506,506),
                ('likes-owner','track','equal','snooze',100,507,507),
                ('likes-owner','track','future','snooze',101,508,508),
                ('likes-other','track','private','love',NULL,999,999)").await.unwrap();
        app
    }
    let app = seeded().await;
    let store =
        catalogue_store_for_postgres_test(app, false, Err(StoreError), Rc::new(Cell::new(0)));
    let rows = store.likes_list("likes-owner").await.unwrap();
    assert_eq!(rows.len(), 500);
    assert_eq!(rows[0].created_at, 502);
    assert_eq!(rows[0].kind, "release");
    assert_eq!(rows[0].target_id, "Job-501");
    for (row, i) in rows[1..].iter().zip((3..=501).rev()) {
        assert_eq!(row.created_at, i);
        assert_eq!(row.kind, "track");
        assert_eq!(row.target_id, format!("Job-{i}"));
    }
    drop(store);
    let store = catalogue_store_for_postgres_test(
        seeded().await,
        false,
        Err(StoreError),
        Rc::new(Cell::new(0)),
    );
    assert!(store
        .likes_list("likes-owner' OR true --")
        .await
        .unwrap()
        .is_empty());
    drop(store);
    let app = seeded().await;
    assert!(app.batch_execute("SELECT 1/0").await.is_err());
    let store =
        catalogue_store_for_postgres_test(app, false, Err(StoreError), Rc::new(Cell::new(0)));
    assert!(store.likes_list("likes-owner").await.is_err());
}

#[tokio::test]
async fn taste_get_reads_only_exact_owner_kind_and_identity() {
    use nntune_api::preference_rows::TasteDbRow;
    use nntune_api::target_identity::TargetKind::{Release, Track};
    const JOB: &str = "11111111-1111-1111-1111-AAAAAAAAAAAA";
    async fn seeded() -> Client {
        let app = client(false).await;
        app.batch_execute("BEGIN;
            INSERT INTO public.users (id,email,created_at) VALUES ('taste-reader','taste-reader@example.invalid',1), ('taste-other','taste-other@example.invalid',1);
            INSERT INTO public.account_taste VALUES
              ('taste-reader','track','11111111-1111-1111-1111-AAAAAAAAAAAA','snooze',5,1,2),
              ('taste-reader','release','aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa','love',NULL,3,4),
              ('taste-reader','track','bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb','love',NULL,3,4),
              ('taste-other','track','private','ban',NULL,6,7)").await.unwrap();
        app
    }
    let snooze = TasteDbRow {
        kind: "track".into(),
        target_id: JOB.into(),
        signal: "snooze".into(),
        snooze_until: Some(5),
        created_at: 1,
        updated_at: 2,
    };
    let love = TasteDbRow {
        kind: "release".into(),
        target_id: RELEASE.into(),
        signal: "love".into(),
        snooze_until: None,
        created_at: 3,
        updated_at: 4,
    };
    for (owner, kind, target, expected) in [
        ("taste-reader", Track, JOB, Some(snooze)),
        ("taste-reader", Release, RELEASE, Some(love)),
        (
            "taste-reader",
            Track,
            RECORDING,
            Some(TasteDbRow {
                kind: "track".into(),
                target_id: RECORDING.into(),
                signal: "love".into(),
                snooze_until: None,
                created_at: 3,
                updated_at: 4,
            }),
        ),
        ("taste-reader", Track, "private", None),
        ("taste-other", Track, JOB, None),
        ("taste-reader", Release, JOB, None),
        ("taste-reader", Track, RELEASE, None),
        (
            "taste-reader",
            Track,
            "11111111-1111-1111-1111-aaaaaaaaaaaa",
            None,
        ),
        ("taste-reader' OR true --", Track, JOB, None),
        ("taste-reader", Track, "missing", None),
    ] {
        let store = catalogue_store_for_postgres_test(
            seeded().await,
            false,
            Err(StoreError),
            Rc::new(Cell::new(0)),
        );
        assert_eq!(
            store.taste_get(owner, kind, target).await.unwrap(),
            expected
        );
    }
    let app = seeded().await;
    assert!(app.batch_execute("SELECT 1/0").await.is_err());
    let store =
        catalogue_store_for_postgres_test(app, false, Err(StoreError), Rc::new(Cell::new(0)));
    assert!(store.taste_get("taste-reader", Track, JOB).await.is_err());
}

#[tokio::test]
async fn taste_upsert_replays_and_fails_closed() {
    use nntune_api::target_identity::TargetKind::{Release, Track};
    use nntune_api::taste_signal::TasteSignal::{Ban, Love, Snooze};
    for (existing, kind, signal, until, now, created, expiry) in [
        (None, Track, Love, None, 10, 10, None),
        (
            Some(("love", None::<i64>, 10_i64)),
            Track,
            Love,
            None,
            20,
            10,
            None,
        ),
        (
            Some(("snooze", Some(50), 10)),
            Track,
            Love,
            None,
            30,
            30,
            None,
        ),
        (
            Some(("snooze", Some(25), 10)),
            Track,
            Love,
            None,
            30,
            30,
            None,
        ),
        (
            Some(("snooze", Some(25), 10)),
            Track,
            Snooze,
            Some(50),
            30,
            10,
            Some(50),
        ),
        (Some(("love", None, 10)), Track, Ban, None, 30, 10, None),
        (Some(("love", None, 10)), Release, Ban, None, 30, 30, None),
    ] {
        let app = client(false).await;
        app.batch_execute("BEGIN; INSERT INTO public.users (id,email,created_at) VALUES ('taste-writer','taste-writer@example.invalid',1)").await.unwrap();
        if let Some((old, old_until, old_created)) = existing {
            app.execute(
                "INSERT INTO public.account_taste VALUES ($1,'track',$2,$3,$4,$5,$5)",
                &[&"taste-writer", &"Job_A", &old, &old_until, &old_created],
            )
            .await
            .unwrap();
        }
        let store =
            catalogue_store_for_postgres_test(app, false, Err(StoreError), Rc::new(Cell::new(0)));
        let row = store
            .taste_upsert("taste-writer", kind, "Job_A", signal, until, now)
            .await
            .unwrap();
        assert_eq!(
            (
                row.kind.as_str(),
                row.target_id.as_str(),
                row.signal.as_str(),
                row.snooze_until,
                row.created_at,
                row.updated_at
            ),
            (
                kind.as_str(),
                "Job_A",
                signal.as_str(),
                expiry,
                created,
                now as i64
            )
        );
    }
    for (user, invalid) in [
        ("missing", false),
        ("taste-deleting", false),
        ("taste-writer", true),
    ] {
        let app = client(false).await;
        app.batch_execute("BEGIN; INSERT INTO public.users (id,email,created_at) VALUES ('taste-writer','taste-writer@example.invalid',1), ('taste-deleting','taste-deleting@example.invalid',1); UPDATE public.users SET deleting_at = now() WHERE id = 'taste-deleting'").await.unwrap();
        let store =
            catalogue_store_for_postgres_test(app, false, Err(StoreError), Rc::new(Cell::new(0)));
        assert!(store
            .taste_upsert(
                user,
                Track,
                "Job_A",
                if invalid { Snooze } else { Love },
                None,
                70
            )
            .await
            .is_err());
    }
}

#[tokio::test]
async fn preference_deletes_are_scoped_idempotent_and_fenced() {
    use nntune_api::target_identity::TargetKind::{Release, Track};
    let observer = client(false).await;
    observer.batch_execute("INSERT INTO public.users (id,email,created_at) VALUES ('delete-a','delete-a@example.invalid',1), ('delete-b','delete-b@example.invalid',1), ('delete-pending','delete-pending@example.invalid',1); UPDATE public.users SET deleting_at = now() WHERE id = 'delete-pending'; INSERT INTO public.account_taste VALUES ('delete-a','track','love','love',NULL,1,1), ('delete-a','track','dislike','dislike',NULL,1,1), ('delete-a','track','hide','hide',NULL,1,1), ('delete-a','track','ban','ban',NULL,1,1), ('delete-a','track','snooze','snooze',2,1,1), ('delete-a','track','Job_A','love',NULL,1,1), ('delete-a','track','job_a','love',NULL,1,1), ('delete-a','release','Job_A','love',NULL,1,1), ('delete-b','track','Job_A','love',NULL,1,1), ('delete-pending','track','Job_A','love',NULL,1,1)").await.unwrap();
    let mut results = Vec::new();
    for id in [
        "love", "dislike", "hide", "ban", "snooze", "missing", "love",
    ] {
        let store = catalogue_store_for_postgres_test(
            client(false).await,
            false,
            Err(StoreError),
            Rc::new(Cell::new(0)),
        );
        results.push(store.like_delete("delete-a", Track, id).await.unwrap());
    }
    let store = catalogue_store_for_postgres_test(
        client(false).await,
        false,
        Err(StoreError),
        Rc::new(Cell::new(0)),
    );
    let cleared = store
        .taste_delete("delete-a", Track, "snooze")
        .await
        .unwrap();
    let store = catalogue_store_for_postgres_test(
        client(false).await,
        false,
        Err(StoreError),
        Rc::new(Cell::new(0)),
    );
    let repeat = store
        .taste_delete("delete-a", Track, "snooze")
        .await
        .unwrap();
    let store = catalogue_store_for_postgres_test(
        client(false).await,
        false,
        Err(StoreError),
        Rc::new(Cell::new(0)),
    );
    let isolated = store
        .taste_delete("delete-a", Track, "Job_A")
        .await
        .unwrap();
    let mut errors = Vec::new();
    for owner in ["missing", "delete-pending"] {
        let store = catalogue_store_for_postgres_test(
            client(false).await,
            false,
            Err(StoreError),
            Rc::new(Cell::new(0)),
        );
        errors.push(store.taste_delete(owner, Track, "Job_A").await.is_err());
    }
    let failed = client(false).await;
    failed.batch_execute("BEGIN").await.unwrap();
    assert!(failed.batch_execute("SELECT 1/0").await.is_err());
    let store =
        catalogue_store_for_postgres_test(failed, false, Err(StoreError), Rc::new(Cell::new(0)));
    let db_error = store.like_delete("delete-b", Track, "Job_A").await.is_err();
    let rows = observer.query("SELECT user_id, kind, target_id, signal FROM public.account_taste WHERE user_id IN ('delete-a','delete-b','delete-pending') ORDER BY user_id, kind, target_id", &[]).await.unwrap();
    let states: Vec<(String, String, String, String)> = rows
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
        .collect();
    observer
        .batch_execute(
            "DELETE FROM public.users WHERE id IN ('delete-a','delete-b','delete-pending')",
        )
        .await
        .unwrap();
    assert_eq!(results, [true, false, false, false, false, false, false]);
    assert!(cleared && !repeat && isolated && errors.into_iter().all(|x| x) && db_error);
    let expected = [
        ("delete-a", "release", "Job_A", "love"),
        ("delete-a", "track", "ban", "ban"),
        ("delete-a", "track", "dislike", "dislike"),
        ("delete-a", "track", "hide", "hide"),
        ("delete-a", "track", "job_a", "love"),
        ("delete-b", "track", "Job_A", "love"),
        ("delete-pending", "track", "Job_A", "love"),
    ];
    assert_eq!(
        states,
        expected.map(|(a, b, c, d)| (a.into(), b.into(), c.into(), d.into()))
    );
}

#[tokio::test]
async fn taste_upsert_isolates_owners_and_rolls_back_invalid_replacement() {
    use nntune_api::target_identity::TargetKind::Track;
    use nntune_api::taste_signal::TasteSignal::{Ban, Snooze};
    let accounts = disposable_accounts::Accounts::new(2).await;
    let (a, b) = (accounts.id(0), accounts.id(1));
    let observer = &accounts.observer;
    let result = async {
    observer.execute("INSERT INTO public.account_taste VALUES ($1,'track','job','love',NULL,1,1), ($2,'track','job','love',NULL,2,2)", &[&a, &b]).await?;
    let store = catalogue_store_for_postgres_test(
        client(false).await,
        false,
        Err(StoreError),
        Rc::new(Cell::new(0)),
    );
    let changed = store
        .taste_upsert(a, Track, "job", Ban, None, 3)
        .await;
    let store = catalogue_store_for_postgres_test(
        client(false).await,
        false,
        Err(StoreError),
        Rc::new(Cell::new(0)),
    );
    let rejected = store
        .taste_upsert(a, Track, "job", Snooze, None, 4)
        .await;
    let rows = observer.query("SELECT user_id, signal, updated_at FROM public.account_taste WHERE user_id = ANY($1)", &[&vec![a, b]]).await?;
    let states: Vec<(String, String, i64)> = rows.iter().map(|row| (row.get(0), row.get(1), row.get(2))).collect();
    Ok::<_, tokio_postgres::Error>((changed, rejected, states))
    }.await;
    let expected = [
        (a.to_owned(), "ban".to_owned(), 3),
        (b.to_owned(), "love".to_owned(), 2),
    ];
    accounts.cleanup().await;
    let (changed, rejected, states) = result.unwrap();
    assert!(changed.is_ok());
    assert!(rejected.is_err());
    assert_eq!(states.len(), 2);
    assert!(expected.iter().all(|row| states.contains(row)));
}

#[tokio::test]
async fn import_like_counts_only_one_transition_and_fences_replay() {
    use nntune_api::target_identity::TargetKind::Track;
    let accounts = disposable_accounts::Accounts::new(1).await;
    let owner = accounts.id(0);
    let db = &accounts.observer;
    let result = async {
        let ((a, _), (b, _)) = (store(false, false).await, store(false, false).await);
        let counts = tokio::join!(a.import_like(owner, Track, "job", 10), b.import_like(owner, Track, "job", 20));
        db.execute("UPDATE public.users SET deleting_at = now() WHERE id = $1", &[&owner]).await?;
        let (c, _) = store(false, false).await;
        let fenced = c.import_like(owner, Track, "job", 30).await;
        let row = db.query_one("SELECT signal, snooze_until, created_at, updated_at FROM public.account_taste WHERE user_id = $1", &[&owner]).await?;
        Ok::<_, tokio_postgres::Error>((counts, fenced, row))
    }.await;
    accounts.cleanup().await;
    let (counts, fenced, row) = result.unwrap();
    let added_at: i64 = match counts {
        (Ok(true), Ok(false)) => 10,
        (Ok(false), Ok(true)) => 20,
        other => panic!("expected one addition: {other:?}"),
    };
    assert!(fenced.is_err());
    assert_eq!(row.get::<_, &str>(0), "love");
    assert_eq!(row.get::<_, Option<i64>>(1), None);
    assert_eq!(row.get::<_, i64>(2), added_at);
    assert_eq!(row.get::<_, i64>(3), added_at);
}

#[tokio::test]
async fn taste_upsert_waits_for_deletion_fence() {
    use nntune_api::target_identity::TargetKind::Track;
    use nntune_api::taste_signal::TasteSignal::Ban;
    use std::time::Duration;
    let locker = client(false).await;
    let writer = client(false).await;
    let accounts = disposable_accounts::Accounts::new(1).await;
    let account = accounts.id(0).to_owned();
    let observer = &accounts.observer;
    let outcome = async {
        let writer_pid: i32 = writer.query_one("SELECT pg_backend_pid()", &[]).await?.get(0);
        observer.execute("INSERT INTO public.account_taste VALUES ($1,'track','old','love',NULL,1,1)", &[&account]).await?;
        locker.batch_execute("BEGIN").await?;
        locker.execute("UPDATE public.users SET deleting_at = now() WHERE id = $1", &[&account]).await?;
        let store = catalogue_store_for_postgres_test(writer, false, Err(StoreError), Rc::new(Cell::new(0)));
        let write = store.taste_upsert(&account, Track, "old", Ban, None, 10);
        let release = async {
            let observed = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let waiting: bool = observer.query_one(
                        "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE pid = $1 AND NOT granted)",
                        &[&writer_pid],
                    ).await?.get(0);
                    if waiting {
                        return Ok::<_, tokio_postgres::Error>(());
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await;
            locker.batch_execute("COMMIT").await?;
            match observed {
                Ok(result) => result.map(|()| true),
                Err(_) => Ok(false),
            }
        };
        let (result, observed) = tokio::join!(write, release);
        let row = observer.query_one("SELECT signal, created_at, updated_at FROM public.account_taste WHERE user_id = $1 AND target_id = 'old'", &[&account]).await?;
        let state: (String, i64, i64) = (row.get(0), row.get(1), row.get(2));
        Ok::<_, tokio_postgres::Error>((result, observed?, state))
    }.await;
    let _ = locker.batch_execute("ROLLBACK").await;
    accounts.cleanup().await;
    let check = client(false).await;
    let remaining: i64 = check
        .query_one(
            "SELECT count(*) FROM public.account_taste WHERE user_id = $1",
            &[&account],
        )
        .await
        .unwrap()
        .get(0);
    let (result, observed, state) = outcome.unwrap();
    assert!(observed, "writer must wait on the deleting account");
    assert!(result.is_err());
    assert_eq!(state, ("love".into(), 1, 1));
    assert_eq!(remaining, 0, "account deletion cascades existing taste");
}

#[tokio::test]
async fn preference_delete_waits_for_deletion_fence() {
    use nntune_api::target_identity::TargetKind::Track;
    use std::time::Duration;
    let observer = client(false).await;
    let locker = client(false).await;
    let writer = client(false).await;
    let pid: i32 = writer
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    observer.batch_execute("INSERT INTO public.users (id,email,created_at) VALUES ('delete-race','delete-race@example.invalid',1); INSERT INTO public.account_taste VALUES ('delete-race','track','old','love',NULL,1,1)").await.unwrap();
    locker
        .batch_execute(
            "BEGIN; UPDATE public.users SET deleting_at = now() WHERE id = 'delete-race'",
        )
        .await
        .unwrap();
    let store =
        catalogue_store_for_postgres_test(writer, false, Err(StoreError), Rc::new(Cell::new(0)));
    let delete = store.like_delete("delete-race", Track, "old");
    let release = async {
        let observed = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let waiting: bool = observer
                    .query_one(
                        "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE pid = $1 AND NOT granted)",
                        &[&pid],
                    )
                    .await
                    .unwrap()
                    .get(0);
                if waiting {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok();
        locker.batch_execute("COMMIT").await.unwrap();
        observed
    };
    let (result, observed) = tokio::join!(delete, release);
    let count: i64 = observer
        .query_one(
            "SELECT count(*) FROM public.account_taste WHERE user_id = 'delete-race'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    observer
        .batch_execute("DELETE FROM public.users WHERE id = 'delete-race'")
        .await
        .unwrap();
    assert!(observed, "delete must wait on the account fence");
    assert!(result.is_err());
    assert_eq!(count, 1);
}

#[tokio::test]
async fn absent_mirror_library_preserves_app_rows_and_occurrences() {
    let (store, attempts) = store(true, false).await;
    let rows = store.catalogue_library("u1").await.unwrap();
    let page: Vec<_> = [
        Some(RECORDING),
        Some(RECORDING),
        Some("stored-invalid"),
        None,
    ]
    .into_iter()
    .enumerate()
    .map(|(i, recording)| LibraryPageRow {
        job_id: if recording.is_some() {
            "job-1"
        } else {
            "job-0"
        }
        .into(),
        release_mbid: recording.map(|_| RELEASE.into()),
        recording_mbids: if recording.is_some() {
            vec![RECORDING.into(), RECORDING.into(), "stored-invalid".into()]
        } else {
            vec![]
        },
        recording_mbid: recording.map(str::to_owned),
        recording_ord: if recording.is_some() { i as i64 + 1 } else { 0 },
        recording_job_match: false,
    })
    .collect();
    assert_eq!(rows, assemble_library_rows(&page, &[], &[], &[]));
    assert_ne!(
        nntune_api::catalogue::library_entry(&rows[0]).occurrence_key,
        nntune_api::catalogue::library_entry(&rows[1]).occurrence_key
    );
    assert_eq!(attempts.get(), 0, "absence is not a failed connection");
}

#[tokio::test]
async fn empty_app_membership_never_connects_in_either_mode() {
    for configured in [false, true] {
        let (s, attempts) = store(false, configured).await;
        assert!(s.catalogue_library("u1").await.unwrap().is_empty());
        assert_eq!(attempts.get(), 0);
        let (s, attempts) = store(false, configured).await;
        assert!(s.catalogue_artists("u1").await.unwrap().is_empty());
        assert_eq!(attempts.get(), 0);
        let (s, attempts) = store(false, configured).await;
        assert!(s.catalogue_releases("u1").await.unwrap().is_empty());
        assert_eq!(attempts.get(), 0);
        let (s, attempts) = store(false, configured).await;
        assert!(s.catalogue_tracks("u1").await.unwrap().is_empty());
        assert_eq!(attempts.get(), 0);
    }
}

#[tokio::test]
async fn nonempty_entities_fail_without_dialing_an_absent_binding() {
    for configured in [false, true] {
        let expected_attempts = usize::from(configured);
        let (s, attempts) = store(true, configured).await;
        assert!(s.catalogue_artists("u1").await.is_err());
        assert_eq!(attempts.get(), expected_attempts);
        let (s, attempts) = store(true, configured).await;
        assert!(s.catalogue_releases("u1").await.is_err());
        assert_eq!(attempts.get(), expected_attempts);
        let (s, attempts) = store(true, configured).await;
        assert!(s.catalogue_tracks("u1").await.is_err());
        assert_eq!(attempts.get(), expected_attempts);
        let (s, attempts) = store(true, configured).await;
        assert!(s.catalogue_release(RELEASE).await.is_err());
        assert_eq!(attempts.get(), expected_attempts);
        let (s, attempts) = store(true, configured).await;
        assert!(s.catalogue_release_tracks(RELEASE).await.is_err());
        assert_eq!(attempts.get(), expected_attempts);
    }
}

#[tokio::test]
async fn configured_library_connect_and_statement_failures_never_degrade() {
    let (s, attempts) = store(true, true).await;
    assert!(s.catalogue_library("u1").await.is_err());
    assert_eq!(attempts.get(), 1);
    let attempts = Rc::new(Cell::new(0));
    let s = catalogue_store_for_postgres_test(
        client(true).await,
        true,
        Ok(client(false).await),
        attempts.clone(),
    );
    assert!(s.catalogue_library("u1").await.is_err());
    assert_eq!(attempts.get(), 1);
}

const SNAPSHOT_ARTIST: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

async fn mirror_client() -> Client {
    let client = disposable_accounts::connect_guarded().await.unwrap();
    client
        .batch_execute(
            "SET search_path = pg_temp;
             CREATE TEMP TABLE mb_artist (mbid uuid PRIMARY KEY, name text, sort_name text, type text, country text);
             CREATE TEMP TABLE mb_release (mbid uuid PRIMARY KEY, title text, release_type text, year smallint, artist_mbid uuid, release_group_mbid uuid);
             CREATE TEMP TABLE mb_recording (mbid uuid PRIMARY KEY, title text, duration_ms integer);
             CREATE TEMP TABLE mb_recording_display_title (recording_mbid uuid PRIMARY KEY, title text);
             CREATE TEMP TABLE mb_track (release_mbid uuid, recording_mbid uuid, medium_no smallint, track_no smallint, PRIMARY KEY (release_mbid, medium_no, track_no));
             CREATE TEMP TABLE mb_release_info (release_mbid uuid PRIMARY KEY, release_date date, release_prec smallint, country char(2))",
        )
        .await
        .unwrap();
    client
}

#[tokio::test]
async fn library_batches_independent_mirror_hits() {
    let mirror = mirror_client().await;
    mirror
        .batch_execute(&format!(
            "INSERT INTO mb_artist (mbid, name) VALUES ('{SNAPSHOT_ARTIST}', 'Artist');
             INSERT INTO mb_release (mbid, title, artist_mbid)
                 VALUES ('{RELEASE}', 'Album', '{SNAPSHOT_ARTIST}');
             INSERT INTO mb_recording VALUES ('{RECORDING}', 'Song', 1234);
             INSERT INTO mb_track VALUES ('{RELEASE}', '{RECORDING}', 2, 4),
                                         ('{OTHER_RELEASE}', '{RECORDING}', 1, 1);"
        ))
        .await
        .unwrap();
    let attempts = Rc::new(Cell::new(0));
    let store =
        catalogue_store_for_postgres_test(client(true).await, true, Ok(mirror), attempts.clone());
    let rows = store.catalogue_library("u1").await.unwrap();

    assert_eq!(attempts.get(), 1);
    assert_eq!(rows.len(), 4);
    for row in &rows[..2] {
        assert_eq!(row.recording_title.as_deref(), Some("Song"));
        assert_eq!(row.duration_ms, Some(1234));
        assert_eq!((row.medium_no, row.track_no), (Some(2), Some(4)));
        assert_eq!(row.release_title.as_deref(), Some("Album"));
        assert_eq!(row.artist_name.as_deref(), Some("Artist"));
    }
    assert_eq!(rows[2].recording_mbid.as_deref(), Some("stored-invalid"));
    assert_eq!(rows[2].recording_title, None);
    assert_eq!(rows[2].release_title.as_deref(), Some("Album"));
    assert_eq!(rows[3].release_title, None);
}

#[tokio::test]
async fn album_page_lists_each_edition_and_opens_the_one_asked_for() {
    const GROUP: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
    const REPRINT: &str = "11111111-1111-4111-8111-111111111111";
    const REISSUE: &str = "22222222-2222-4222-8222-222222222222";
    const REMASTER: &str = "33333333-3333-4333-8333-333333333333";
    const BONUS: &str = "44444444-4444-4444-8444-444444444444";
    for (id, shown) in [
        (GROUP, REPRINT),
        (RELEASE, RELEASE),
        (REPRINT, REPRINT),
        (REMASTER, REMASTER),
    ] {
        let mirror = mirror_client().await;
        mirror
            .batch_execute(&format!(
                "CREATE TEMP TABLE mb_release_group (mbid uuid PRIMARY KEY, name text, type text, artist_mbid uuid);
                 INSERT INTO mb_release_group (mbid, name) VALUES ('{GROUP}', 'Album');
                 INSERT INTO mb_release (mbid, title, year, release_group_mbid) VALUES
                     ('{RELEASE}', 'Album', 2000, '{GROUP}'), ('{REPRINT}', 'Album', 2000, '{GROUP}'),
                     ('{REISSUE}', 'Album', 2008, '{GROUP}'),
                     ('{REMASTER}', 'Album (Remaster)', 2020, '{GROUP}');
                 INSERT INTO mb_release_info (release_mbid, country) VALUES ('{RELEASE}', 'US'), ('{REPRINT}', 'DE');
                 INSERT INTO mb_recording VALUES ('{RECORDING}', 'Song', 1234), ('{BONUS}', 'Bonus', 99);
                 INSERT INTO mb_track VALUES ('{RELEASE}', '{RECORDING}', 1, 1), ('{REPRINT}', '{RECORDING}', 1, 1),
                     ('{REISSUE}', '{RECORDING}', 1, 1),
                     ('{REMASTER}', '{RECORDING}', 1, 1), ('{REMASTER}', '{BONUS}', 1, 2);"
            ))
            .await
            .unwrap();
        let store = catalogue_store_for_postgres_test(
            client(false).await,
            true,
            Ok(mirror),
            Default::default(),
        );
        let page = store.catalogue_page(Kind::ReleaseGroup, id, None).await;
        let page = page.unwrap().unwrap().render(
            &Default::default(),
            &Default::default(),
            false,
            &Default::default(),
            &Default::default(),
        );
        assert_eq!(page["album"]["mbid"], GROUP);
        assert_eq!(page["album"]["release_mbid"], shown, "{page}");
        let tracks = if shown == REMASTER {
            vec![RECORDING, BONUS]
        } else {
            vec![RECORDING]
        };
        let got: Vec<_> = page["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["mbid"].clone())
            .collect();
        assert_eq!(got, tracks, "{page}");
        let version = |v: &serde_json::Value| {
            (
                v["year"].clone(),
                v["countries"].clone(),
                v["track_count"].clone(),
            )
        };
        let versions: Vec<_> = page["versions"]
            .as_array()
            .unwrap()
            .iter()
            .map(version)
            .collect();
        // Two releases alike in title, year and songs are still two editions.
        assert_eq!(
            versions,
            [
                (2000.into(), serde_json::json!(["DE"]), 1.into()),
                (2000.into(), serde_json::json!(["US"]), 1.into()),
                (2008.into(), serde_json::json!([]), 1.into()),
                (2020.into(), serde_json::json!([]), 2.into()),
            ],
            "{page}"
        );
    }
}

const RELEASE_METADATA: &str = "CREATE TEMP TABLE mb_release_group (mbid uuid PRIMARY KEY, name text, type text, artist_mbid uuid);
     CREATE TEMP TABLE mb_release_group_info (release_group_mbid uuid PRIMARY KEY, first_release_date date, secondary_types smallint);
     CREATE TEMP TABLE mb_release_barcode (release_mbid uuid PRIMARY KEY);
     CREATE TEMP TABLE mb_release_label (release_mbid uuid PRIMARY KEY, label_mbid uuid);
     CREATE TEMP TABLE mb_recording_isrc (recording_mbid uuid PRIMARY KEY);";

#[tokio::test]
async fn artist_page_groups_pressings_but_keeps_distinct_editions() {
    const GROUP: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
    const NEWER_GROUP: &str = "ffffffff-ffff-4fff-8fff-ffffffffffff";
    const PRESSING: &str = "11111111-1111-4111-8111-111111111111";
    const DELUXE: &str = "22222222-2222-4222-8222-222222222222";
    const UNDATED: &str = "33333333-3333-4333-8333-333333333333";
    const NEWER: &str = "44444444-4444-4444-8444-444444444444";
    const BONUS: &str = "55555555-5555-4555-8555-555555555555";
    const COLLECTION: &str = "66666666-6666-4666-8666-666666666666";
    const HITS: &str = "77777777-7777-4777-8777-777777777777";
    const TWIN: &str = "88888888-8888-4888-8888-888888888888";
    const REORDERED: &str = "99999999-9999-4999-8999-999999999999";
    let seed = format!(
            "{RELEASE_METADATA}
             INSERT INTO mb_artist (mbid, name) VALUES ('{SNAPSHOT_ARTIST}', 'Artist');
             INSERT INTO mb_release_group VALUES ('{GROUP}', 'Album', 'Album', '{SNAPSHOT_ARTIST}'),
                 ('{NEWER_GROUP}', 'Newer', 'Album', '{SNAPSHOT_ARTIST}'),
                 ('{COLLECTION}', 'Hits', 'Album', '{SNAPSHOT_ARTIST}');
             INSERT INTO mb_release_group_info VALUES ('{COLLECTION}', '2010-03-01', 1), ('{NEWER_GROUP}', '2010-01-01', 0);
             INSERT INTO mb_release_barcode VALUES ('{HITS}'), ('{NEWER}');
             INSERT INTO mb_release_label VALUES ('{DELUXE}', '{OTHER_RELEASE}');
             INSERT INTO mb_release_info (release_mbid, country) VALUES ('{NEWER}', 'XW'), ('{HITS}', 'XW'),
                 ('{PRESSING}', 'US'), ('{RELEASE}', 'GB');
             INSERT INTO mb_release_barcode VALUES ('{PRESSING}');
             INSERT INTO mb_release_group SELECT md5(n::text)::uuid, 'Concert ' || n, 'Album', '{SNAPSHOT_ARTIST}'
                 FROM generate_series(1, 501) n;
             INSERT INTO mb_release_group_info SELECT mbid, '2021-01-01', 32 FROM mb_release_group WHERE name LIKE 'Concert %';
             INSERT INTO mb_release (mbid, title, year, artist_mbid, release_group_mbid)
                 SELECT mbid, name, 2021, artist_mbid, mbid FROM mb_release_group WHERE name LIKE 'Concert %';
             INSERT INTO mb_track SELECT mbid, mbid, 1, 1 FROM mb_release;
             INSERT INTO mb_release (mbid, title, year, artist_mbid, release_group_mbid) VALUES
                 ('{RELEASE}', 'Album', 2000, '{SNAPSHOT_ARTIST}', '{GROUP}'),
                 ('{PRESSING}', 'Album', 2000, '{SNAPSHOT_ARTIST}', '{GROUP}'),
                 ('{DELUXE}', 'Album (Deluxe Edition)', 2008, '{SNAPSHOT_ARTIST}', '{GROUP}'),
                 ('{TWIN}', 'Album (Deluxe Edition)', 2008, '{SNAPSHOT_ARTIST}', '{GROUP}'),
                 ('{REORDERED}', 'Album (Deluxe Edition)', 2008, '{SNAPSHOT_ARTIST}', '{GROUP}'),
                 ('{UNDATED}', 'Album', NULL, '{SNAPSHOT_ARTIST}', '{GROUP}'),
                 ('{HITS}', 'Hits', 2010, '{SNAPSHOT_ARTIST}', '{COLLECTION}'),
                 ('{NEWER}', 'Newer', 2010, '{SNAPSHOT_ARTIST}', '{NEWER_GROUP}');
             INSERT INTO mb_track VALUES ('{RELEASE}', '{RECORDING}', 1, 1), ('{PRESSING}', '{RECORDING}', 1, 1),
                 ('{DELUXE}', '{RECORDING}', 1, 1), ('{DELUXE}', '{BONUS}', 1, 2),
                 ('{TWIN}', '{RECORDING}', 1, 1), ('{TWIN}', '{BONUS}', 1, 2),
                 ('{REORDERED}', '{BONUS}', 1, 1), ('{REORDERED}', '{RECORDING}', 1, 2),
                 ('{HITS}', '{RECORDING}', 1, 1), ('{UNDATED}', '{RECORDING}', 1, 1), ('{NEWER}', '{OTHER_RELEASE}', 1, 1);"
    );
    let cards = async |playable: Option<&Playable>, publish_concerts: bool| {
        let mirror = mirror_client().await;
        mirror.batch_execute(&seed).await.unwrap();
        if publish_concerts {
            mirror.batch_execute(
                "INSERT INTO mb_release_barcode SELECT mbid FROM mb_release WHERE title LIKE 'Concert %';
                 INSERT INTO mb_release_info (release_mbid, country) SELECT mbid, 'XW' FROM mb_release WHERE title LIKE 'Concert %';"
            ).await.unwrap();
        }
        let store = catalogue_store_for_postgres_test(
            client(false).await,
            true,
            Ok(mirror),
            Default::default(),
        );
        let page = store
            .catalogue_page(Kind::Artist, SNAPSHOT_ARTIST, playable)
            .await;
        let page = page.unwrap().unwrap().render(
            &playable.cloned().unwrap_or_default(),
            &Default::default(),
            playable.is_some(),
            &Default::default(),
            &Default::default(),
        );
        let albums = page["albums"].as_array().unwrap().iter();
        albums
            .map(|a| {
                let reissue = a.get("reissue").is_some();
                let original = a.get("original").is_some();
                let (group, art) = (&a["mbid"], &a["art_url"]);
                if group == COLLECTION {
                    assert_eq!(a["type"], "Compilation");
                }
                let release = a["release_mbid"].as_str().unwrap();
                assert_eq!(art, &format!("/v1/releases/{release}/art"), "{a}");
                serde_json::json!([
                    group,
                    release,
                    a["title"],
                    a["year"],
                    a["track_count"],
                    reissue,
                    original
                ])
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        cards(None, false).await,
        serde_json::from_value::<Vec<serde_json::Value>>(serde_json::json!([
            [COLLECTION, HITS, "Hits", 2010, 1, false, true],
            [NEWER_GROUP, NEWER, "Newer", 2010, 1, false, true],
            [
                GROUP,
                DELUXE,
                "Album (Deluxe Edition)",
                2008,
                2,
                true,
                false
            ],
            [GROUP, PRESSING, "Album", 2000, 1, false, true],
        ]))
        .unwrap()
    );
    let crowded = cards(None, true).await;
    assert_eq!(crowded.len(), 500);
    assert_eq!(crowded[498][1], NEWER);
    assert_eq!(crowded[499][1], PRESSING);
    let opened = async |recording: &str, release: Option<&str>, position: Option<(i16, i16)>| {
        let audio = Audio {
            release: release.map(str::to_owned),
            track_id: None,
            position,
        };
        let playable = Playable::from_iter([(recording.to_owned(), audio)]);
        cards(Some(&playable), false)
            .await
            .iter()
            .map(|card| card[1].clone())
            .collect::<Vec<_>>()
    };
    let first = Some((1, 1));
    let second = Some((1, 2));
    // The card links the pressing and position that play, even when the order differs.
    assert_eq!(opened(BONUS, Some(DELUXE), second).await, [DELUXE]);
    assert_eq!(opened(BONUS, Some(TWIN), second).await, [TWIN]);
    assert_eq!(opened(BONUS, Some(REORDERED), first).await, [REORDERED]);
    assert_eq!(opened(RECORDING, Some(DELUXE), first).await, [DELUXE]);
    assert_eq!(opened(RECORDING, Some(RELEASE), first).await, [RELEASE]);
    assert_eq!(opened(RECORDING, Some(UNDATED), first).await, [UNDATED]);
    // A recording elsewhere on the release or on another pressing is insufficient.
    for (release, position) in [
        (Some(DELUXE), None),
        (Some(DELUXE), second),
        (Some(DELUXE), Some((2, 1))),
        (Some(OTHER_RELEASE), first),
        (None, first),
        (None, None),
    ] {
        assert!(
            opened(RECORDING, release, position).await.is_empty(),
            "{release:?} {position:?}"
        );
    }
}

#[tokio::test]
async fn artist_page_keeps_a_card_for_every_release_that_plays() {
    let id = |n: u32| format!("{n:08x}-0000-4000-8000-000000000000");
    const DEMO: i16 = 512;
    const LIVE: i16 = 32;
    // Worldwide switches on the strictest screen for the artist's other releases.
    let groups = [
        (0x1, "Studio", "Album", 0),
        (0x2, "Demo Tape", "Album", DEMO),
        (0x3, "Live Night", "Album", LIVE),
        (0x4, "Odd Release", "Other", 0),
        (0x5, "Worldwide", "Single", 0),
        (0x6, "Self Released", "Album", 0),
    ];
    // Release, group, title, year, country, whether it has a barcode and label, songs.
    let releases: [(u32, u32, &str, i32, &str, bool, &[u32]); 10] = [
        (0x11, 0x1, "Studio", 1991, "US", true, &[1, 2]),
        (0x12, 0x1, "Studio", 1991, "GB", true, &[1, 2]),
        (0x13, 0x1, "Studio", 2009, "GB", true, &[1, 2]),
        (
            0x14,
            0x1,
            "Studio (Deluxe Edition)",
            2011,
            "GB",
            true,
            &[1, 2, 3],
        ),
        (
            0x15,
            0x1,
            "Studio (Tour Edition)",
            2012,
            "GB",
            false,
            &[1, 2, 4],
        ),
        (0x21, 0x2, "Demo Tape", 1990, "", false, &[21, 21]),
        (0x31, 0x3, "Live Night", 2001, "", false, &[31]),
        (0x41, 0x4, "Odd Release", 2005, "GB", true, &[41]),
        (0x51, 0x5, "Worldwide", 2015, "XW", true, &[51]),
        (0x61, 0x6, "Self Released", 2003, "", false, &[61]),
    ];
    let mut seed = format!(
        "{RELEASE_METADATA} INSERT INTO mb_artist (mbid, name) VALUES ('{SNAPSHOT_ARTIST}', 'Artist');"
    );
    for (group, name, kind, secondary) in groups {
        let group = id(group);
        seed += &format!(
            "INSERT INTO mb_release_group VALUES ('{group}', '{name}', '{kind}', '{SNAPSHOT_ARTIST}');
             INSERT INTO mb_release_group_info VALUES ('{group}', NULL, {secondary});"
        );
    }
    for (release, group, title, year, country, published, songs) in releases {
        let (release, group) = (id(release), id(group));
        seed += &format!(
            "INSERT INTO mb_release (mbid, title, year, artist_mbid, release_group_mbid)
                 VALUES ('{release}', '{title}', {year}, '{SNAPSHOT_ARTIST}', '{group}');
             INSERT INTO mb_release_info (release_mbid, country) VALUES ('{release}', NULLIF('{country}', ''));"
        );
        if published {
            seed += &format!(
                "INSERT INTO mb_release_barcode VALUES ('{release}');
                 INSERT INTO mb_release_label VALUES ('{release}', '{OTHER_RELEASE}');"
            );
        }
        for (i, song) in songs.iter().enumerate() {
            let (song, track_no) = (id(0xf000 + song), i + 1);
            seed += &format!(
                "INSERT INTO mb_recording VALUES ('{song}', 'Song', 1) ON CONFLICT DO NOTHING;
                 INSERT INTO mb_track VALUES ('{release}', '{song}', 1, {track_no});"
            );
        }
    }
    let read = async |kind: Kind, mbid: &str, playable: &Playable| {
        let mirror = mirror_client().await;
        mirror.batch_execute(&seed).await.unwrap();
        let store = catalogue_store_for_postgres_test(
            client(false).await,
            true,
            Ok(mirror),
            Default::default(),
        );
        let page = store.catalogue_page(kind, mbid, Some(playable)).await;
        page.unwrap().unwrap().render(
            playable,
            &Default::default(),
            true,
            &Default::default(),
            &Default::default(),
        )
    };
    for (case, song, release, track) in [
        ("only on the deluxe", 3, 0x14, 3),
        ("shared, held on the deluxe", 1, 0x14, 1),
        ("shared, held on the original", 1, 0x11, 1),
        ("shared, held on the remaster", 1, 0x13, 1),
        ("unlabelled tour edition", 4, 0x15, 3),
        ("demo, first occurrence only", 21, 0x21, 1),
        ("demo, second occurrence only", 21, 0x21, 2),
        ("live without a barcode", 31, 0x31, 1),
        ("type Other", 41, 0x41, 1),
        ("album without a barcode or country", 61, 0x61, 1),
    ] {
        let (song, release) = (id(0xf000 + song), id(release));
        let audio = Audio {
            release: Some(release.clone()),
            track_id: None,
            position: Some((1, track)),
        };
        let playable = Playable::from_iter([(song.clone(), audio)]);
        let artist = read(Kind::Artist, SNAPSHOT_ARTIST, &playable).await;
        let cards = artist["albums"].as_array().unwrap().iter();
        let cards: Vec<_> = cards.map(|card| card["release_mbid"].clone()).collect();
        assert_eq!(cards, [release.as_str()], "{case}");
        let album = read(Kind::ReleaseGroup, &release, &playable).await;
        assert_eq!(album["album"]["release_mbid"], release, "{case}");
        // One exact copy opens a card but never plays both occurrences.
        let tracks = album["tracks"].as_array().unwrap();
        assert_eq!(tracks.len(), 1, "{case}");
        assert_eq!(tracks[0]["mbid"], song, "{case}");
        assert_eq!(tracks[0]["medium_no"], 1, "{case}");
        assert_eq!(tracks[0]["track_no"], track, "{case}");
    }
}

#[tokio::test]
async fn share_card_reads_one_mirror_row_per_kind() {
    use nntune_api::{catalogue_share, postgres::PgClient};
    const GROUP: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
    const EARLY: &str = "11111111-1111-4111-8111-111111111111";
    const LORN: &str = "22222222-2222-4222-8222-222222222222";
    let mirror = mirror_client().await;
    mirror
        .batch_execute(&format!(
            "CREATE TEMP TABLE mb_release_group (mbid uuid PRIMARY KEY, name text, type text, artist_mbid uuid);
             INSERT INTO mb_artist (mbid, name) VALUES ('{SNAPSHOT_ARTIST}', 'Artist');
             INSERT INTO mb_release_group VALUES ('{GROUP}', 'Album', 'Album', '{SNAPSHOT_ARTIST}');
             INSERT INTO mb_release (mbid, title, year, artist_mbid, release_group_mbid) VALUES
                 ('{RELEASE}', 'Album (Deluxe)', 2005, '{SNAPSHOT_ARTIST}', '{GROUP}'),
                 ('{EARLY}', 'Album', 1999, '{SNAPSHOT_ARTIST}', '{GROUP}');
             INSERT INTO mb_recording VALUES ('{RECORDING}', 'Song', 1234), ('{LORN}', 'Loose', 1);
             INSERT INTO mb_track VALUES ('{RELEASE}', '{RECORDING}', 1, 1), ('{EARLY}', '{RECORDING}', 1, 1), ('{RELEASE}', '{RECORDING}', 2, 1), ('{EARLY}', '{LORN}', 1, 2);"
        ))
        .await
        .unwrap();
    let mirror = PgClient::new(mirror);
    let read = async |kind: &str, id: &str| {
        let target = catalogue_share::Target::parse(&format!("/v1/share/{kind}/{id}")).unwrap();
        catalogue_share::read(&mirror, &target)
            .await
            .unwrap()
            .map(|share| serde_json::to_value(share).unwrap())
    };
    for id in [
        RECORDING.to_string(),
        format!("{RECORDING}?release={RELEASE}"),
        format!("{RECORDING}?release={EARLY}&disc=1&track=2"),
        format!("{RECORDING}?release={GROUP}&disc=1&track=1"),
    ] {
        assert!(read("track", &id).await.is_none(), "{id}");
    }
    let repeat = read(
        "track",
        &format!("{RECORDING}?release={RELEASE}&disc=2&track=1"),
    )
    .await
    .unwrap();
    assert_eq!(repeat["place"]["medium_no"], 2);
    assert_eq!(repeat["album"], "Album (Deluxe)");
    assert_eq!(
        read("track", &format!("{RECORDING}?release={EARLY}"))
            .await
            .unwrap(),
        serde_json::json!({
            "kind": "track", "mbid": RECORDING, "title": "Song", "artist": "Artist",
            "release_mbid": EARLY, "place": {"medium_no":1, "track_no":1},
            "album": "Album", "year": 1999, "art_url": format!("/v1/art/release/{EARLY}/500"),
        })
    );
    assert_eq!(
        read("album", GROUP).await.unwrap(),
        serde_json::json!({
            "kind": "album", "mbid": GROUP, "title": "Album", "artist": "Artist",
            "album": null, "year": 1999, "art_url": format!("/v1/art/release-group/{GROUP}/500"),
        })
    );
    assert_eq!(
        read("artist", SNAPSHOT_ARTIST).await.unwrap(),
        serde_json::json!({
            "kind": "artist", "mbid": SNAPSHOT_ARTIST, "title": "Artist", "artist": null,
            "album": null, "year": null, "art_url": format!("/v1/art/artist/{SNAPSHOT_ARTIST}/500"),
        })
    );
    let unique = read("track", LORN).await.unwrap();
    assert_eq!(unique["release_mbid"], EARLY);
    assert_eq!(unique["place"]["track_no"], 2);
    assert!(read("track", GROUP).await.is_none());
    assert!(read("album", RECORDING).await.is_none());
    assert!(read("artist", RECORDING).await.is_none());
}

fn synthetic_uuid(kind: u32, n: u32) -> String {
    format!("{n:08x}-{kind:04x}-4000-8000-{n:012x}")
}

#[tokio::test]
async fn private_session_delete_is_scoped_and_rolls_back() {
    let accounts = disposable_accounts::Accounts::new(2).await;
    let owner = accounts.id(0).to_owned();
    let other = accounts.id(1).to_owned();
    let observer = &accounts.observer;
    let result: Result<(), String> = async {
        observer.execute("INSERT INTO public.private_sessions VALUES ($1,'A',1), ($1,'a',2), ($1,'keep',3), ($2,'A',4)", &[&owner, &other]).await.map_err(|e| e.to_string())?;
        let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
        let reached = Rc::new(Cell::new(false));
        let marker = reached.clone();
        store.set_preflight_hook("private-session-delete", Box::new(move || Box::pin(async move {
            marker.set(true);
            Err(StoreError)
        })));
        if !matches!(store.delete_private_session(&owner, "A").await, Err(StoreError)) || !reached.get() {
            return Err("delete rollback injection was not reached".into());
        }
        observer.batch_execute("BEGIN").await.map_err(|e| e.to_string())?;
        observer.query_one("SELECT id FROM public.users WHERE id = $1 FOR UPDATE", &[&owner]).await.map_err(|e| e.to_string())?;
        let count: i64 = observer.query_one("SELECT count(*) FROM public.private_sessions WHERE user_id = $1 AND session_id = 'A'", &[&owner]).await.map_err(|e| e.to_string())?.get(0);
        observer.batch_execute("COMMIT").await.map_err(|e| e.to_string())?;
        if count != 1 { return Err("delete did not roll back".into()); }
        for (id, session) in [(&owner, "A"), (&owner, "A"), (&owner, "missing"), (&other, "a")] {
            let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
            store.delete_private_session(id, session).await.map_err(|_| "valid delete failed".to_string())?;
        }
        let missing = format!("{owner}-missing");
        observer.execute("UPDATE public.users SET deleting_at = now() WHERE id = $1", &[&owner]).await.map_err(|e| e.to_string())?;
        for id in [&owner, &missing] {
            let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
            if !matches!(store.delete_private_session(id, "a").await, Err(StoreError)) { return Err("unavailable account accepted".into()); }
        }
        let failed = private_client().await?;
        failed.batch_execute("BEGIN").await.map_err(|e| e.to_string())?;
        if failed.batch_execute("SELECT 1/0").await.is_ok() { return Err("failure injection failed".into()); }
        let store = catalogue_store_for_postgres_test(failed, false, Err(StoreError), Rc::new(Cell::new(0)));
        if !matches!(store.delete_private_session(&other, "A").await, Err(StoreError)) { return Err("database error was not opaque".into()); }
        drop(store);
        let rows = observer.query("SELECT user_id,session_id,expires_at FROM public.private_sessions WHERE user_id IN ($1,$2)", &[&owner, &other]).await.map_err(|e| e.to_string())?;
        let mut actual: Vec<(String,String,i64)> = rows.iter().map(|r| (r.get(0),r.get(1),r.get(2))).collect();
        let mut expected = vec![(owner.clone(),"a".into(),2), (owner.clone(),"keep".into(),3), (other.clone(),"A".into(),4)];
        actual.sort(); expected.sort();
        if actual != expected { return Err("delete changed unrelated sessions".into()); }
        Ok(())
    }.await;
    let _ = observer.batch_execute("ROLLBACK").await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn private_session_delete_respects_account_fence() {
    let accounts = disposable_accounts::Accounts::new(2).await;
    let owner = accounts.id(0).to_owned();
    let other = accounts.id(1).to_owned();
    let observer = &accounts.observer;
    let locker = client(false).await;
    let result: Result<(), String> = async {
        observer.execute("INSERT INTO public.private_sessions VALUES ($1,'target',1), ($2,'target',2)", &[&owner, &other]).await.map_err(|e| e.to_string())?;
        for deleting in [true, false] {
            locker.batch_execute("BEGIN").await.map_err(|e| e.to_string())?;
            if deleting {
                locker.execute("UPDATE public.users SET deleting_at = now() WHERE id = $1", &[&owner]).await.map_err(|e| e.to_string())?;
            } else {
                locker.query_one("SELECT id FROM public.users WHERE id = $1 FOR UPDATE", &[&owner]).await.map_err(|e| e.to_string())?;
            }
            let locker_pid: i32 = locker.query_one("SELECT pg_backend_pid()", &[]).await.map_err(|e| e.to_string())?.get(0);
            let writer = private_client().await?;
            let writer_pid: i32 = writer.query_one("SELECT pg_backend_pid()", &[]).await.map_err(|e| e.to_string())?.get(0);
            let store = catalogue_store_for_postgres_test(writer, false, Err(StoreError), Rc::new(Cell::new(0)));
            let delete = store.delete_private_session(&owner, if deleting { "missing" } else { "target" });
            tokio::pin!(delete);
            blocker_observer::observe_blocked(observer, locker_pid, writer_pid, delete.as_mut()).await?;
            let unrelated = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
            unrelated.delete_private_session(&other, "missing").await.map_err(|_| "unrelated account blocked".to_string())?;
            let count: i64 = observer.query_one("SELECT count(*) FROM public.private_sessions WHERE user_id = $1 AND session_id = 'target'", &[&owner]).await.map_err(|e| e.to_string())?.get(0);
            if count != 1 { return Err("delete ran before account lock released".into()); }
            locker.batch_execute("COMMIT").await.map_err(|e| e.to_string())?;
            if delete.await.is_err() != deleting { return Err("unexpected result after account fence".into()); }
            if deleting { observer.execute("UPDATE public.users SET deleting_at = NULL WHERE id = $1", &[&owner]).await.map_err(|e| e.to_string())?; }
        }
        let rows = observer.query("SELECT user_id FROM public.private_sessions WHERE user_id IN ($1,$2)", &[&owner, &other]).await.map_err(|e| e.to_string())?;
        if rows.len() != 1 || rows[0].get::<_, String>(0) != other { return Err("unexpected rows after account fence".into()); }
        Ok(())
    }.await;
    let _ = locker.batch_execute("ROLLBACK").await;
    accounts.cleanup().await;
    result.unwrap();
}

fn keyset_ids(n: u32) -> (String, String) {
    (
        format!("{:08x}-0000-4000-8000-00000000abcd", n / 10),
        format!("{n:08x}-1111-4111-8111-111111111111"),
    )
}

/// Temp tables are per-session, so every read reseeds new connections.
async fn keyset_store(rows: &[(&str, u32, u32)]) -> impl Store {
    keyset_store_with(rows, "").await
}

async fn keyset_store_with(rows: &[(&str, u32, u32)], mirror_sql: &str) -> impl Store {
    let (app, mirror) = (client(false).await, mirror_client().await);
    mirror.batch_execute(mirror_sql).await.unwrap();
    for (owner, position, recording) in rows {
        let release = keyset_ids(*position).0;
        let recording = keyset_ids(*recording).1;
        let track = i16::try_from(position % 10).unwrap();
        app.execute(
            "INSERT INTO library (user_id, job_id, release_mbid, recording_mbids) VALUES ($1, $2, $3, ARRAY[upper($4)])",
            &[owner, &format!("job-{position}"), &release, &recording],
        ).await.unwrap();
        if (700..800).contains(position) {
            continue;
        }
        mirror.batch_execute(&format!(
            "INSERT INTO mb_release VALUES ('{release}', 'Album', NULL, NULL, NULL) ON CONFLICT DO NOTHING;
             INSERT INTO mb_recording VALUES ('{recording}', 'Song', 1) ON CONFLICT DO NOTHING;
             INSERT INTO mb_track VALUES ('{release}', '{recording}', 1, {track});"
        )).await.unwrap();
    }
    catalogue_store_for_postgres_test(app, true, Ok(mirror), Rc::new(Cell::new(0)))
}

fn own(owner: &'static str, positions: &[u32]) -> Vec<(&'static str, u32, u32)> {
    positions.iter().map(|n| (owner, *n, *n)).collect()
}

#[tokio::test]
async fn tracks_page_store_sweeps_by_keyset_without_duplicates_or_gaps() {
    let original = [11, 12, 21, 31, 32, 33, 51, 801];
    let mut members = original.to_vec();
    let mut inserts = [13, 61, 14, 22].into_iter();
    let extra = [own("u1", &[701, 711, 721]), own("u2", &[41])].concat();
    let (mut seen, mut cursor, mut pages, mut skipped) = (Vec::new(), None, 0, false);
    loop {
        pages += 1;
        assert!(pages < 20, "sweep must terminate");
        let rows = [own("u1", &members), extra.clone()].concat();
        let page = keyset_store(&rows)
            .await
            .catalogue_tracks_page("u1", cursor.as_ref(), 2)
            .await
            .unwrap();
        assert!(page.rows.len() <= 2);
        skipped |=
            page.rows.is_empty() && page.next.as_ref().is_some_and(|c| c.track_no == i16::MAX);
        seen.extend(page.rows.iter().map(|row| row.recording_mbid.clone()));
        members.extend(inserts.next());
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert!(skipped, "an empty page carried a release-end cursor");
    let unique: std::collections::HashSet<_> = seen.iter().collect();
    assert_eq!(unique.len(), seen.len(), "no duplicates: {seen:?}");
    for n in original.into_iter().chain([13, 61]) {
        assert!(seen.contains(&keyset_ids(n).1), "missing {n}");
    }
    assert!([14, 22, 41]
        .iter()
        .all(|n| !seen.contains(&keyset_ids(*n).1)));
    let all = keyset_store(&own("u1", &members))
        .await
        .catalogue_tracks_page("u1", None, 100)
        .await
        .unwrap();
    assert_eq!(all.rows.len(), members.len());
    assert_eq!(all.next, None);
}

#[tokio::test]
async fn track_read_store_returns_the_first_member_occurrence_only() {
    let rows = [
        ("u1", 35, 77),
        ("u1", 25, 77),
        ("u2", 11, 77),
        ("u2", 12, 12),
    ];
    let recording = keyset_ids(77).1;
    let row = keyset_store(&rows)
        .await
        .catalogue_track("u1", &recording.to_ascii_uppercase())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (row.recording_mbid, row.release_mbid),
        (recording, keyset_ids(25).0)
    );
    for missing in [keyset_ids(12).1, keyset_ids(99).1] {
        let found = keyset_store(&rows)
            .await
            .catalogue_track("u1", &missing)
            .await
            .unwrap();
        assert_eq!(found, None, "{missing}");
    }
    let other = keyset_store(&rows)
        .await
        .mirror_track(&keyset_ids(12).1)
        .await
        .unwrap();
    assert_eq!(other.map(|row| row.release_mbid), Some(keyset_ids(12).0));
    let absent = keyset_store(&rows)
        .await
        .mirror_track(&keyset_ids(99).1)
        .await
        .unwrap();
    assert_eq!(absent, None);
    // An id MusicBrainz merged away reads as the recording it merged into, one hop only, while
    // the mirror vouches for its redirects (`filled_sequence`); without them it reads as absent, as above.
    let (merged, onward) = (keyset_ids(98).1, keyset_ids(97).1);
    let (old, older) = (merged.clone(), onward.clone());
    let redirects = move |filled: &str| {
        format!(
            "CREATE TEMP TABLE mb_recording_redirect (old_mbid uuid PRIMARY KEY, recording_mbid uuid NOT NULL);
             INSERT INTO mb_recording_redirect VALUES ('{old}', '{}'), ('{older}', '{old}');
             CREATE TEMP TABLE mb_cc0_refresh_state (singleton boolean PRIMARY KEY, sequence bigint, filled_sequence bigint);
             INSERT INTO mb_cc0_refresh_state VALUES (true, 7, {filled});",
            keyset_ids(12).1
        )
    };
    let read = |mbid: String, filled: &'static str| {
        let redirects = redirects(filled);
        let rows = &rows;
        async move {
            let store = keyset_store_with(rows, &redirects).await;
            let found = store.mirror_track(&mbid).await.unwrap();
            found.map(|row| (row.recording_mbid, row.release_mbid))
        }
    };
    let survivor = (keyset_ids(12).1, keyset_ids(12).0);
    assert_eq!(read(merged.clone(), "7").await, Some(survivor));
    assert_eq!(read(onward, "7").await, None);
    assert_eq!(read(merged, "NULL").await, None);
}

async fn credits_mirror() -> Client {
    let id = |kind: u32, n: u32| synthetic_uuid(kind, n);
    let (me, other, third) = (id(1, 1), id(1, 2), id(1, 3));
    let (own_release, own_group, own_recording) = (id(2, 1), id(3, 1), id(4, 1));
    let mirror = mirror_client().await;
    mirror
        .batch_execute(&format!(
            "CREATE TEMP TABLE mb_release_group (mbid uuid PRIMARY KEY, name text, type text, artist_mbid uuid);
             CREATE TEMP TABLE mb_recording_credit (recording_mbid uuid, position smallint, artist_mbid uuid, credited_name text NOT NULL DEFAULT '', join_phrase text NOT NULL DEFAULT '', PRIMARY KEY (recording_mbid, position));
             CREATE TEMP TABLE mb_url (mbid uuid PRIMARY KEY, url text);
             CREATE TEMP TABLE mb_artist_url (artist_mbid uuid, url_mbid uuid, link_name text);
             INSERT INTO mb_artist VALUES ('{me}', 'Me', 'Me', 'Group', 'NO'), ('{other}', 'Other', 'Other', 'Person', 'US'), ('{third}', 'Third', 'Third', NULL, NULL);
             INSERT INTO mb_release_group VALUES ('{own_group}', 'Own', 'Album', '{me}');
             INSERT INTO mb_release VALUES ('{own_release}', 'Own', 'Album', 2001, '{me}', '{own_group}');
             INSERT INTO mb_recording VALUES ('{own_recording}', 'Own song', 1000);
             INSERT INTO mb_track VALUES ('{own_release}', '{own_recording}', 1, 1);
             INSERT INTO mb_recording_credit VALUES ('{own_recording}', 0, '{me}'), ('{own_recording}', 1, '{other}');
             INSERT INTO mb_url VALUES ('{u1}', 'https://wiki.example/me'), ('{u2}', 'javascript:alert(1)'), ('{u3}', 'https://wiki.example/me-too');
             INSERT INTO mb_artist_url VALUES ('{me}', '{u1}', 'wikipedia'), ('{me}', '{u2}', 'official homepage'), ('{me}', '{u3}', 'wikipedia');",
            u1 = id(5, 1),
            u2 = id(5, 2),
            u3 = id(5, 3),
        ))
        .await
        .unwrap();
    let n = |kind: &str, n: &str| {
        format!("('{kind}0000000-0000-4000-8000-' || lpad({n}::text, 12, '0'))::uuid")
    };
    let (group, release, recording) = (n("0", "n"), n("1", "n"), n("2", "n"));
    mirror
        .batch_execute(&format!(
            "INSERT INTO mb_release_group SELECT {group}, 'Group ' || n, 'Album', '{other}' FROM generate_series(1, 8) n;
             INSERT INTO mb_release SELECT {release}, 'Release ' || n, 'Album', 2010 + n, '{other}', {group} FROM generate_series(1, 8) n;
             INSERT INTO mb_recording SELECT {recording}, 'Song ' || n, 1000 FROM generate_series(1, 8) n;
             INSERT INTO mb_track SELECT {release}, {recording}, 1, 1 FROM generate_series(1, 8) n;
             INSERT INTO mb_recording_credit SELECT {recording}, 0, '{me}' FROM generate_series(1, 8) n;
             INSERT INTO mb_recording_credit SELECT {recording}, 1, '{other}' FROM generate_series(1, 2) n;
             INSERT INTO mb_recording_credit SELECT {recording}, 2, '{third}' FROM generate_series(1, 1) n;"
        ))
        .await
        .unwrap();
    mirror
}

#[tokio::test]
async fn artist_reads_rank_credits_and_link_only_one_web_url_per_label() {
    use nntune_api::catalogue_artist_extras::{Items, Section};
    let id = |kind: u32, n: u32| synthetic_uuid(kind, n);
    let me = id(1, 1);
    let (own_release, own_group, own_recording) = (id(2, 1), id(3, 1), id(4, 1));
    let store = || async {
        catalogue_store_for_postgres_test(
            client(false).await,
            true,
            Ok(credits_mirror().await),
            Default::default(),
        )
    };
    let about = store().await.artist_extras(&me).await.unwrap().unwrap();
    assert_eq!(about.r#type.as_deref(), Some("Group"));
    assert_eq!(
        about
            .links
            .iter()
            .map(|l| (l.label.as_str(), l.url.as_str()))
            .collect::<Vec<_>>(),
        [("Wikipedia", "https://wiki.example/me")],
        "the javascript: link is dropped and a label keeps its first URL"
    );

    let page = store()
        .await
        .artist_section(&me, Section::AppearsOn)
        .await
        .unwrap()
        .unwrap();
    let Items::Albums(albums) = &page.items else {
        panic!("appears-on holds albums");
    };
    assert_eq!(
        albums.iter().map(|a| a.year).collect::<Vec<_>>(),
        (2011..=2018).rev().map(Some).collect::<Vec<_>>(),
        "all 8 albums, newest first"
    );
    assert!(
        albums.iter().all(|a| a.mbid != own_group),
        "own release excluded"
    );
    let page = store()
        .await
        .artist_section(&me, Section::FansAlsoLike)
        .await
        .unwrap()
        .unwrap();
    let Items::Artists(fans) = &page.items else {
        panic!("fans also like holds artists");
    };
    assert_eq!(
        fans.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        ["Other", "Third"],
        "most shared recordings first, never the artist itself"
    );

    let found = store()
        .await
        .artist_pick_candidates(&me)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.artist.name, "Me");
    assert_eq!(
        found
            .recordings
            .iter()
            .map(|r| (r.mbid.as_str(), r.release_mbid.as_str(), r.year))
            .collect::<Vec<_>>(),
        [(own_recording.as_str(), own_release.as_str(), Some(2001))],
        "only the artist's own releases are candidates"
    );
    let unknown = id(1, 9);
    assert!(store()
        .await
        .artist_section(&unknown, Section::AppearsOn)
        .await
        .unwrap()
        .is_none());
    assert!(store()
        .await
        .artist_extras(&unknown)
        .await
        .unwrap()
        .is_none());
    assert!(store()
        .await
        .artist_pick_candidates(&unknown)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn artist_pick_needs_two_members_and_ignores_private_plays() {
    let accounts = disposable_accounts::Accounts::new(2).await;
    let (first, second) = (accounts.id(0).to_owned(), accounts.id(1).to_owned());
    let db = &accounts.observer;
    let result: Result<(), String> = async {
        let track = |name: &str| format!("pick-{first}-{name}");
        let play = |user: &str, name: &str, n: u32| format!("play:{user}:{}:{n}", track(name));
        let insert = "INSERT INTO public.stream_play_ledger (idempotency_key,user_id,track_id,period_month,stream_seconds,bytes_served,recorded_at) VALUES ($1,$2,$3,'2026-11',12,100,10)";
        for (name, user, n) in [
            ("shared", &first, 1), ("shared", &first, 2), ("shared", &second, 3),
            ("single", &first, 1), ("single", &first, 2), ("single", &first, 3), ("single", &first, 4), ("single", &first, 5),
            ("hidden", &first, 1), ("hidden", &second, 2),
            ("quiet", &first, 1), ("quiet", &second, 2),
        ] {
            db.execute(insert, &[&play(user, name, n), user, &track(name)]).await.map_err(|e| e.to_string())?;
        }
        db.execute(
            "INSERT INTO public.private_plays (user_id, play_key, marked_at) VALUES ($1, $2, 10)",
            &[&second, &play(&second, "hidden", 2)],
        ).await.map_err(|e| e.to_string())?;
        let pick = |names: &[&str]| {
            let ids: Vec<String> = names.iter().map(|n| track(n)).collect();
            async move {
                let store = catalogue_store_for_postgres_test(
                    private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)),
                );
                store.artist_pick(&ids).await.map_err(|_| "pick".to_owned())
            }
        };
        if pick(&["single", "hidden", "quiet", "shared"]).await? != Some(track("shared")) {
            return Err("most plays among two-member tracks must win".into());
        }
        if pick(&["single", "hidden"]).await? != None {
            return Err("one member, or one public member, must not qualify".into());
        }
        if pick(&["quiet"]).await? != Some(track("quiet")) || pick(&[]).await? != None {
            return Err("two members qualify; nothing to pick from is none".into());
        }
        Ok(())
    }.await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn member_library_keeps_saves_pins_and_the_cap_per_member() {
    use nntune_api::preference_rows::{LibraryDraft, LibraryKind, LIBRARY_MAX_ITEMS};

    let accounts = disposable_accounts::Accounts::new(2).await;
    let (owner, other) = (accounts.id(0).to_owned(), accounts.id(1).to_owned());
    let db = &accounts.observer;
    let id = |n: u32| format!("aaaaaaaa-0000-4000-8000-{n:012}");
    let draft = |kind, n: u32, title: &str, saved_at: Option<i64>| LibraryDraft {
        kind,
        id: id(n),
        title: title.into(),
        subtitle: String::new(),
        art_path: None,
        saved_at,
        track_ids: (kind == LibraryKind::Playlist).then(|| vec!["t1".into(), "t2".into()]),
    };
    let count = |user: String| async move {
        let sql = "SELECT count(*) FROM public.member_library_items WHERE user_id = $1";
        db.query_one(sql, &[&user])
            .await
            .map(|row| row.get::<_, i64>(0))
    };
    let fresh = || async {
        Ok::<_, String>(catalogue_store_for_postgres_test(
            private_client().await?,
            false,
            Err(StoreError),
            Rc::new(Cell::new(0)),
        ))
    };
    let result: Result<(), String> = async {
        let (album, artist, playlist) = (LibraryKind::Album, LibraryKind::Artist, LibraryKind::Playlist);
        let first = fresh().await?.library_save(&owner, &draft(album, 1, "One", None)).await.map_err(|_| "save")?.ok_or("full")?;
        let pinned = fresh().await?.library_pin(&owner, album, &id(1), true).await.map_err(|_| "pin")?.ok_or("pin missing")?;
        let again = fresh().await?.library_save(&owner, &draft(album, 1, "Renamed", None)).await.map_err(|_| "re-save")?.ok_or("full")?;
        if first.saved_at <= 0 || first.pinned_at.is_some() || pinned.pinned_at.is_none() {
            return Err("save or pin stamps wrong".into());
        }
        if (again.saved_at, again.pinned_at, again.title.as_str()) != (first.saved_at, pinned.pinned_at, "Renamed") {
            return Err("re-save lost its stamps".into());
        }
        let repinned = fresh().await?.library_pin(&owner, album, &id(1), true).await.map_err(|_| "re-pin")?.ok_or("pin missing")?;
        let unpinned = fresh().await?.library_pin(&owner, album, &id(1), false).await.map_err(|_| "unpin")?.ok_or("pin missing")?;
        if repinned.pinned_at != pinned.pinned_at || unpinned.pinned_at.is_some() {
            return Err("pin is not idempotent".into());
        }
        for (user, kind, n) in [(&owner, album, 9), (&owner, artist, 1), (&other, album, 1)] {
            if fresh().await?.library_pin(user, kind, &id(n), true).await.map_err(|_| "pin absent")?.is_some() {
                return Err("pinned an item the member has not saved".into());
            }
        }
        fresh().await?.library_save(&owner, &draft(playlist, 2, "Mix", None)).await.map_err(|_| "playlist")?;
        let imported = fresh().await?.library_import(&owner, &[
            draft(album, 1, "Device copy", Some(5)),
            draft(artist, 3, "Band", Some(300)),
            draft(album, 4, "Old", Some(100)),
        ]).await.map_err(|_| "import")?;
        let listed: Vec<_> = imported.iter().map(|i| (i.id.clone(), i.saved_at)).collect();
        if imported.len() != 4 || listed[2] != (id(3), 300) || listed[3] != (id(4), 100) {
            return Err(format!("import order or keys wrong: {listed:?}"));
        }
        let kept = imported.iter().find(|i| i.id == id(1)).ok_or("album missing")?;
        if kept.title != "Renamed" || kept.saved_at != first.saved_at {
            return Err("import overwrote a held item".into());
        }
        let list = fresh().await?.library_list(&owner).await.map_err(|_| "list")?;
        if list != imported || !fresh().await?.library_list(&other).await.map_err(|_| "other list")?.is_empty() {
            return Err("list differs from import or leaks across members".into());
        }
        let cap = LIBRARY_MAX_ITEMS;
        db.execute("DELETE FROM public.member_library_items WHERE user_id = $1", &[&owner]).await.map_err(|e| e.to_string())?;
        db.execute("INSERT INTO public.member_library_items (user_id, kind, item_id, title, subtitle, saved_at) SELECT $1, 'album', gen_random_uuid()::text, 'x', '', n FROM generate_series(1, $2::int - 1) AS n", &[&owner, &(cap as i32)]).await.map_err(|e| e.to_string())?;
        let room = fresh().await?.library_save(&owner, &draft(artist, 5, "Last", None)).await.map_err(|_| "last")?;
        if room.is_none() || count(owner.clone()).await.map_err(|e| e.to_string())? != cap {
            return Err("the 500th item was refused".into());
        }
        if fresh().await?.library_save(&owner, &draft(artist, 6, "Over", None)).await.map_err(|_| "over")?.is_some() {
            return Err("a new item was saved past the cap".into());
        }
        if fresh().await?.library_save(&owner, &draft(artist, 5, "Held", None)).await.map_err(|_| "held")?.is_none() {
            return Err("a held item was refused at the cap".into());
        }
        if fresh().await?.library_import(&owner, &[draft(artist, 7, "Extra", Some(1))]).await.map_err(|_| "full import")?.len() != cap as usize {
            return Err("import grew past the cap".into());
        }
        fresh().await?.library_remove(&owner, artist, &id(5)).await.map_err(|_| "remove")?;
        fresh().await?.library_remove(&owner, artist, &id(5)).await.map_err(|_| "repeat remove")?;
        let two = [draft(artist, 7, "Newer", Some(9_000_000_000_000)), draft(artist, 8, "Older", Some(2))];
        let after = fresh().await?.library_import(&owner, &two).await.map_err(|_| "room import")?;
        if after.len() != cap as usize || after[0].id != id(7) || after.iter().any(|i| i.id == id(8)) {
            return Err("import did not take only what fits, newest first".into());
        }
        db.execute("UPDATE public.users SET deleting_at = now() WHERE id = $1", &[&other]).await.map_err(|e| e.to_string())?;
        if fresh().await?.library_save(&other, &draft(album, 1, "Late", None)).await.is_ok()
            || fresh().await?.library_import(&other, &[draft(album, 1, "Late", Some(1))]).await.is_ok()
        {
            return Err("a deleting account saved".into());
        }
        db.execute("DELETE FROM public.users WHERE id = $1", &[&owner]).await.map_err(|e| e.to_string())?;
        if count(owner.clone()).await.map_err(|e| e.to_string())? != 0 {
            return Err("library outlived the account".into());
        }
        Ok(())
    }.await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn member_devices_sync_command_cap_and_isolation() {
    use nntune_api::member_devices::{Command, SignOff, Sync, SyncOutcome, SyncReply};

    let accounts = disposable_accounts::Accounts::new(2).await;
    let (alice, bob) = (accounts.id(0).to_owned(), accounts.id(1).to_owned());
    let db = &accounts.observer;
    let result: Result<(), String> = async {
        let fresh = || async {
            Ok::<_, String>(catalogue_store_for_postgres_test(
                private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)),
            ))
        };
        let sync = |id: &str, state: bool| {
            let state = if state {
                r#","state":{"track_id":"track-1","position_ms":9000,"paused":false,"volume":70}"#
            } else {
                ""
            };
            Sync::parse(format!(r#"{{"device_id":"{id}","label":"Device {id}","kind":"phone"{state}}}"#).as_bytes())
                .ok_or_else(|| "sync body".to_string())
        };
        let run = |user: &str, id: &str, state: bool| {
            let (user, id) = (user.to_owned(), id.to_owned());
            let (fresh, sync) = (&fresh, &sync);
            async move {
                match fresh().await?.device_sync(&user, "test-session", &sync(&id, state)?).await.map_err(|_| "sync failed")? {
                    SyncOutcome::Synced(reply) => Ok::<SyncReply, String>(reply),
                    SyncOutcome::Throttled => Err("throttled".to_string()),
                }
            }
        };
        let ids = |reply: &SyncReply| reply.devices.iter().map(|d| d.device_id.clone()).collect::<Vec<_>>();
        let both = vec![alice.clone(), bob.clone()];
        let age = |seconds: f64| {
            let both = &both;
            async move {
                db.execute("UPDATE public.member_devices SET seen_at = seen_at - make_interval(secs => $1) WHERE user_id = ANY($2)", &[&seconds, both])
                    .await
                    .map_err(|e| e.to_string())
            }
        };

        let first = run(&alice, "d-a", true).await?;
        if ids(&first) != ["d-a"] || first.poll_hint_ms() != 15_000 || !first.devices[0].is_self {
            return Err("first sync should list only itself".into());
        }
        let state = first.devices[0].state.as_ref().ok_or("state kept")?;
        if (state.track_id.as_deref(), state.position_ms, state.paused, state.volume) != (Some("track-1"), Some(9000), false, 70) {
            return Err("state not stored".into());
        }

        let second = run(&alice, "d-b", false).await?;
        if ids(&second) != ["d-a", "d-b"] || second.poll_hint_ms() != 2_000 || second.devices[1].state.is_some() {
            return Err("second device view wrong".into());
        }
        db.execute("UPDATE public.member_devices SET seen_at = now() + interval '10 seconds' WHERE user_id = $1 AND device_id = 'd-b'", &[&alice]).await.map_err(|e| e.to_string())?;
        let again = fresh().await?.device_sync(&alice, "test-session", &sync("d-b", false)?).await.map_err(|_| "resync failed")?;
        if again != SyncOutcome::Throttled {
            return Err("a rapid resync was not throttled".into());
        }
        db.execute("UPDATE public.member_devices SET seen_at = now() - interval '2 seconds' WHERE user_id = $1 AND device_id = 'd-b'", &[&alice]).await.map_err(|e| e.to_string())?;
        age(2.0).await?;

        let stranger = run(&bob, "d-x", true).await?;
        if ids(&stranger) != ["d-x"] {
            return Err("account isolation: foreign devices listed".into());
        }
        let volume = Command::parse(br#"{"kind":"volume","args":{"level":30}}"#).ok_or("volume")?;
        if fresh().await?.device_command(&bob, "d-b", &volume).await.map_err(|_| "cmd")? {
            return Err("account isolation: foreign command accepted".into());
        }
        if fresh().await?.device_command(&alice, "d-x", &volume).await.map_err(|_| "cmd")? {
            return Err("account isolation: foreign target accepted".into());
        }
        if fresh().await?.device_command(&alice, "d-missing", &volume).await.map_err(|_| "cmd")? {
            return Err("unknown target accepted".into());
        }

        if !fresh().await?.device_command(&alice, "d-b", &volume).await.map_err(|_| "cmd")? {
            return Err("command to a live device refused".into());
        }
        let own = run(&alice, "d-a", true).await?;
        if !own.commands.is_empty() {
            return Err("command delivered to the wrong device".into());
        }
        let target = run(&alice, "d-b", false).await?;
        let got: Vec<_> = target.commands.iter().map(|c| (c.kind.as_str(), c.args.to_string())).collect();
        if got != [("volume", r#"{"level":30}"#.to_string())] {
            return Err(format!("command not delivered: {got:?}"));
        }
        age(2.0).await?;
        if !run(&alice, "d-b", false).await?.commands.is_empty() {
            return Err("command delivered twice".into());
        }

        let transfer = Command::parse(br#"{"kind":"transfer","args":{"track_id":"t","position_ms":1,"paused":true,"queue":["u"]}}"#)
            .ok_or("transfer")?;
        fresh().await?.device_command(&alice, "d-b", &transfer).await.map_err(|_| "cmd")?;
        db.execute("UPDATE public.device_commands SET created_at = created_at - interval '31 seconds' WHERE user_id = $1", &[&alice]).await.map_err(|e| e.to_string())?;
        age(2.0).await?;
        if !run(&alice, "d-b", false).await?.commands.is_empty() {
            return Err("an expired command was delivered".into());
        }
        let left: i64 = db.query_one("SELECT count(*) FROM public.device_commands WHERE user_id = $1", &[&alice]).await.map_err(|e| e.to_string())?.get(0);
        if left != 0 {
            return Err("expired command not purged".into());
        }

        // A device's queue: stored as sent (repeats kept), kept across syncs without one, read only by name, only
        // within the account, and a transfer may carry the full bound.
        let with = |user: &str, id: &str, extra: &str| {
            let (user, body) = (user.to_owned(), format!(r#"{{"device_id":"{id}","label":"Device {id}","kind":"phone"{extra}}}"#));
            let fresh = &fresh;
            async move {
                let sync = Sync::parse(body.as_bytes()).ok_or("queue sync body")?;
                match fresh().await?.device_sync(&user, "test-session", &sync).await.map_err(|_| "queue sync failed")? {
                    SyncOutcome::Synced(reply) => Ok::<SyncReply, String>(reply),
                    SyncOutcome::Throttled => Err("throttled".to_string()),
                }
            }
        };
        let row = |reply: &SyncReply, id: &str| reply.devices.iter().find(|d| d.device_id == id).cloned();
        let stored = with(&alice, "d-a", r#","queue":{"rev":"3-a","ids":["t1","t2","t1"]}"#).await?;
        let own = row(&stored, "d-a").ok_or("own row")?;
        if (own.queue_rev.as_deref(), own.queue.is_some()) != (Some("3-a"), false) {
            return Err(format!("queue not stored, or sent back unasked: {own:?}"));
        }
        age(2.0).await?;
        let read = with(&alice, "d-b", r#","queue_of":"d-a""#).await?;
        let (other, me) = (row(&read, "d-a").ok_or("other row")?, row(&read, "d-b").ok_or("self row")?);
        if other.queue.as_deref() != Some(&["t1".to_string(), "t2".into(), "t1".into()][..]) || me.queue.is_some() || me.queue_rev.is_some() {
            return Err(format!("queue read by name wrong: {other:?} {me:?}"));
        }
        age(2.0).await?;
        let kept = with(&alice, "d-a", "").await?;
        if row(&kept, "d-a").and_then(|d| d.queue_rev).as_deref() != Some("3-a") {
            return Err("a sync without a queue dropped the stored one".into());
        }
        age(2.0).await?;
        let foreign = with(&bob, "d-x", r#","queue_of":"d-a""#).await?;
        if foreign.devices.iter().any(|d| d.device_id != "d-x" || d.queue.is_some()) {
            return Err("account isolation: another member read a queue".into());
        }
        let long: Vec<String> = (0..nntune_api::member_devices::MAX_QUEUE)
            .map(|n| format!("00000000-0000-4000-8000-{n:012}_ed{n:08}"))
            .collect();
        let full = serde_json::json!({"kind": "transfer", "args": {"track_id": long[0], "position_ms": 1, "paused": false, "queue": long}});
        let full = Command::parse(full.to_string().as_bytes()).ok_or("full transfer")?;
        if !fresh().await?.device_command(&alice, "d-b", &full).await.map_err(|_| "full transfer refused")? {
            return Err("a full transfer was not stored".into());
        }
        age(2.0).await?;
        let got = run(&alice, "d-b", false).await?;
        if got.commands.len() != 1 || got.commands[0].args["queue"].as_array().map(Vec::len) != Some(long.len()) {
            return Err("a full transfer did not arrive whole".into());
        }
        age(2.0).await?;

        db.execute("UPDATE public.member_devices SET seen_at = seen_at - interval '60 seconds' WHERE user_id = $1 AND device_id = 'd-a'", &[&alice]).await.map_err(|e| e.to_string())?;
        if fresh().await?.device_command(&alice, "d-a", &volume).await.map_err(|_| "cmd")? {
            return Err("a dead device accepted a command".into());
        }
        age(2.0).await?;
        if ids(&run(&alice, "d-b", false).await?) != ["d-b"] {
            return Err("a dead device was listed".into());
        }

        for id in ["e-1", "e-2", "e-3", "e-4", "e-5", "e-6"] {
            run(&alice, id, false).await?;
            age(1.0).await?;
        }
        let live = ids(&run(&alice, "e-7", false).await?);
        if live.len() != 8 || !live.contains(&"d-b".to_string()) {
            return Err(format!("eight devices should be live: {live:?}"));
        }
        let live = ids(&run(&alice, "e-8", false).await?);
        if live.len() != 8 || !live.contains(&"e-8".to_string()) || live.contains(&"d-b".to_string()) {
            return Err(format!("cap or eviction wrong: {live:?}"));
        }
        let rows: i64 = db.query_one("SELECT count(*) FROM public.member_devices WHERE user_id = $1", &[&alice]).await.map_err(|e| e.to_string())?.get(0);
        if rows != 8 {
            return Err("surplus device rows kept".into());
        }

        fresh().await?.device_remove(&bob, "e-8", &SignOff::default()).await.map_err(|_| "remove")?;
        let kept = db.query("SELECT 1 FROM public.member_devices WHERE user_id = $1 AND device_id = 'e-8'", &[&alice]).await.map_err(|e| e.to_string())?;
        if kept.len() != 1 {
            return Err("another member removed a device".into());
        }
        fresh().await?.device_remove(&alice, "e-8", &SignOff::default()).await.map_err(|_| "remove")?;
        let gone = db.query("SELECT 1 FROM public.member_devices WHERE user_id = $1 AND device_id = 'e-8'", &[&alice]).await.map_err(|e| e.to_string())?;
        if !gone.is_empty() {
            return Err("remove did not delete the device".into());
        }

        db.execute("UPDATE public.users SET deleting_at = now() WHERE id = $1", &[&bob]).await.map_err(|e| e.to_string())?;
        if fresh().await?.device_sync(&bob, "test-session", &sync("d-x", false)?).await.is_ok() {
            return Err("a deleting account synced".into());
        }
        db.execute("INSERT INTO public.device_commands (user_id, target_device_id, kind, args, created_at) VALUES ($1, 'd-x', 'pause', '{}', now())", &[&bob]).await.map_err(|e| e.to_string())?;
        db.execute("DELETE FROM public.users WHERE id = $1", &[&bob]).await.map_err(|e| e.to_string())?;
        let orphans: i64 = db
            .query_one("SELECT (SELECT count(*) FROM public.member_devices WHERE user_id = $1) + (SELECT count(*) FROM public.device_commands WHERE user_id = $1)", &[&bob])
            .await.map_err(|e| e.to_string())?.get(0);
        if orphans != 0 {
            return Err("account deletion left device rows".into());
        }
        Ok(())
    }.await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn member_handoffs_start_one_device_only_after_every_other_has_paused() {
    use nntune_api::member_devices::{
        Handoff, HandoffOutcome, SignOff, Sync, SyncOutcome, SyncReply,
    };

    let accounts = disposable_accounts::Accounts::new(2).await;
    let (alice, bob) = (accounts.id(0).to_owned(), accounts.id(1).to_owned());
    let db = &accounts.observer;
    let result: Result<(), String> = async {
        let fresh = || async {
            Ok::<_, String>(catalogue_store_for_postgres_test(
                private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)),
            ))
        };
        // Each sync first ages both accounts' rows past the 250 ms throttle, as the next poll would be.
        let both = &vec![alice.clone(), bob.clone()];
        let sync = |user: &str, id: &str, state: &str| {
            let (user, id, state) = (user.to_owned(), id.to_owned(), state.to_owned());
            let fresh = &fresh;
            Box::pin(async move {
                db.execute("UPDATE public.member_devices SET seen_at = seen_at - interval '1 second' WHERE user_id = ANY($1)", &[both]).await.map_err(|e| e.to_string())?;
                let accepted = if state.contains("\"accepted\"") { "" } else { r#","accepted":0"# };
                let body = format!(r#"{{"device_id":"{id}","label":"Device {id}","kind":"phone","coordinated":true,"queue_version":5{accepted}{state}}}"#);
                let sync = Sync::parse(body.as_bytes()).ok_or("sync body")?;
                match fresh().await?.device_sync(&user, "test-session", &sync).await.map_err(|_| "sync failed")? {
                    SyncOutcome::Synced(reply) => Ok::<SyncReply, String>(reply),
                    SyncOutcome::Throttled => Err("throttled".to_string()),
                }
            })
        };
        let playing = |track: &str, at: i32| format!(r#","state":{{"track_id":"{track}","position_ms":{at},"paused":false,"volume":70}}"#);
        let paused = |track: &str, at: i32| format!(r#","state":{{"track_id":"{track}","position_ms":{at},"paused":true,"volume":70}}"#);
        let idle = r#","state":{"track_id":null,"position_ms":0,"paused":true,"volume":70}"#.to_string();
        let handoff = |user: &str, to: &str, from: &str, after: Option<i64>| {
            let (user, to) = (user.to_owned(), to.to_owned());
            let request = Handoff { from: from.to_owned(), after, local: false, displaced: false, follow: None, solo: None };
            let fresh = &fresh;
            async move { fresh().await?.device_handoff(&user, &to, &request).await.map_err(|_| "handoff failed".to_string()) }
        };
        let kinds = |reply: &SyncReply| reply.commands.iter().map(|c| (c.kind.clone(), c.handoff)).collect::<Vec<_>>();
        let notice = |reply: &SyncReply| reply.handoff.as_ref().map(|h| (h.seq, h.destination.clone()));
        let waits = || async {
            db.query_one("SELECT waits FROM public.member_handoffs WHERE user_id = $1", &[&alice]).await.map(|row| row.get::<_, Vec<String>>(0)).map_err(|e| e.to_string())
        };
        let check = |ok: bool, what: &str| if ok { Ok(()) } else { Err(what.to_string()) };

        sync(&alice, "phone", &format!(r#"{},"queue":{{"rev":"q5-a","ids":["t1","t2","t1"]}}"#, playing("t1", 9_000))).await?;
        sync(&alice, "computer", &idle).await?;
        sync(&alice, "fresh", &idle).await?;
        sync(&bob, "other", &playing("t9", 1)).await?;

        // Two Play here requests from devices that both still list the phone: server order makes the second the newest,
        // and neither may start while the phone plays.
        check(handoff(&alice, "computer", "phone", None).await? == HandoffOutcome::Accepted(1), "first handoff")?;
        check(handoff(&alice, "fresh", "phone", None).await? == HandoffOutcome::Accepted(2), "second handoff")?;
        check(waits().await? == ["phone"], "the playing phone is the only wait")?;
        let computer = sync(&alice, "computer", &idle).await?;
        check(computer.commands.is_empty() && notice(&computer) == Some((2, "fresh".into())), "the earlier destination hears it was replaced")?;
        check(sync(&alice, "fresh", &idle).await?.commands.is_empty(), "no start while the phone plays")?;
        let phone = sync(&alice, "phone", &playing("t1", 9_200)).await?;
        check(kinds(&phone) == [("pause".into(), None), ("pause".into(), None)], "each handoff pauses the phone, in the reply that shows it")?;
        check(sync(&alice, "fresh", &idle).await?.commands.is_empty(), "a report from before the phone heard the handoff is not a pause")?;
        sync(&alice, "phone", &paused("t1", 9_400)).await?;
        let started = sync(&alice, "fresh", &idle).await?;
        check(kinds(&started) == [("transfer".into(), Some(2))], "the newest destination starts once the phone has paused")?;
        check(started.commands[0].args == serde_json::json!({"track_id": "t1", "position_ms": 9_400, "paused": false, "queue": ["t1", "t2", "t1"]}), "from the phone's place and queue")?;
        check(sync(&alice, "fresh", &idle).await?.commands.is_empty(), "a start goes out once")?;
        check(sync(&alice, "computer", &idle).await?.commands.is_empty(), "the replaced request never starts")?;
        check(handoff(&alice, "phone", "phone", Some(1)).await? == HandoffOutcome::Superseded, "a fallback for a replaced request cannot revive it")?;
        check(handoff(&alice, "phone", "phone", Some(2)).await? == HandoffOutcome::Superseded, "a fallback cannot undo a start that went out")?;

        // Another account sees none of it and cannot name these devices.
        let other = sync(&bob, "other", &playing("t9", 2)).await?;
        check(other.handoff.is_none() && other.commands.is_empty(), "isolation: another account's sync")?;
        check(handoff(&bob, "fresh", "phone", None).await? == HandoffOutcome::Unknown, "isolation: another account's devices")?;
        check(handoff(&alice, "fresh", "nobody", None).await? == HandoffOutcome::Unknown, "a source that is not a device")?;
        check(handoff(&alice, "fresh", "computer", None).await? == HandoffOutcome::Unknown, "a source with no track")?;

        // Pulled again while the start to `fresh` may still be on its way: it reported paused before it heard of it, so it
        // is waited on as the destination that went out, and the new handoff goes on from there.
        sync(&alice, "fresh", &format!(r#"{},"accepted":2"#, playing("t1", 12_000))).await?;
        check(sync(&alice, "phone", &paused("t1", 9_400)).await?.handoff.is_some_and(|h| h.accepted), "the destination confirmed the start")?;
        check(handoff(&alice, "computer", "phone", None).await? == HandoffOutcome::Accepted(3), "third handoff")?;
        check(waits().await? == ["fresh"], "the earlier destination is waited on")?;
        sync(&alice, "fresh", &paused("t1", 12_500)).await?;
        check(sync(&alice, "computer", &idle).await?.commands.is_empty(), "a pause sent before hearing of the handoff does not count")?;
        sync(&alice, "fresh", &paused("t1", 12_500)).await?;
        let pulled = sync(&alice, "computer", &idle).await?;
        check(kinds(&pulled) == [("transfer".into(), Some(3))] && pulled.commands[0].args["position_ms"] == 12_500, "the place it moved to, not the phone's")?;

        // A device that says it is leaving stops being waited on. One whose row is gone does not.
        sync(&alice, "phone", &playing("t1", 20_000)).await?;
        check(handoff(&alice, "fresh", "phone", None).await? == HandoffOutcome::Accepted(4), "fourth handoff")?;
        check(waits().await? == ["computer", "phone"], "the playing phone and the computer the start went to")?;
        fresh().await?.device_remove(&alice, "computer", &SignOff::default()).await.map_err(|_| "remove")?;
        check(waits().await? == ["phone"], "a forgotten device is no longer waited on")?;
        db.execute("DELETE FROM public.member_devices WHERE user_id = $1 AND device_id = 'phone'", &[&alice]).await.map_err(|e| e.to_string())?;
        check(sync(&alice, "fresh", &idle).await?.commands.is_empty(), "a device that vanished is not taken as silent")?;

        // Expired: once the 30 s hold is over a handoff never starts, and a fallback naming it still can.
        sync(&alice, "phone", &playing("t1", 30_000)).await?;
        check(handoff(&alice, "computer", "phone", None).await? == HandoffOutcome::Unknown, "a removed device is not a destination")?;
        sync(&alice, "computer", &idle).await?;
        check(handoff(&alice, "computer", "phone", Some(4)).await? == HandoffOutcome::Accepted(5), "a fallback naming the newest handoff")?;
        db.execute("UPDATE public.member_handoffs SET created_at = created_at - interval '31 seconds' WHERE user_id = $1", &[&alice]).await.map_err(|e| e.to_string())?;
        sync(&alice, "phone", &playing("t1", 30_000)).await?;
        sync(&alice, "phone", &paused("t1", 30_100)).await?;
        check(sync(&alice, "computer", &idle).await?.commands.is_empty(), "an expired handoff never starts")?;

        // Give-back: the source is the destination, so it is told to play on.
        check(handoff(&alice, "phone", "phone", Some(5)).await? == HandoffOutcome::Accepted(6), "give back")?;
        let back = sync(&alice, "phone", &paused("t1", 30_100)).await?;
        check(kinds(&back) == [("play".into(), Some(6))], "the source resumes")?;

        // A paused row may be older than a local selection. Losing the POST reply must still send the source a pause.
        sync(&alice, "phone", &paused("ed05a", 10_000)).await?;
        let push = Handoff { from: "phone".into(), after: None, local: true, displaced: false, follow: None, solo: None };
        let request = fresh().await?.device_handoff(&alice, "computer", &push).await.map_err(|_| "push")?;
        check(request == HandoffOutcome::Accepted(7) && waits().await? == ["phone"], "even a cached pause needs a fresh report")?;
        check(sync(&alice, "computer", &idle).await?.commands.is_empty(), "a cached selection cannot start")?;
        check(kinds(&sync(&alice, "phone", &playing("ed05b", 26_900)).await?) == [("pause".into(), None)], "pause without a POST reply")?;
        check(sync(&alice, "computer", &idle).await?.commands.is_empty(), "a delayed report cannot confirm silence")?;
        let order = r#","queue":{"rev":"q5-order","ids":["ed05b","ed25a","ed05a","ed05b"]}"#;
        sync(&alice, "phone", &format!("{}{order}", paused("ed05b", 27_000))).await?;
        let delivered = sync(&alice, "computer", &idle).await?;
        check(kinds(&delivered) == [("transfer".into(), Some(7))] && delivered.commands[0].args ==
            serde_json::json!({"track_id":"ed05b", "position_ms":27000, "paused":false, "queue":["ed05b","ed25a","ed05a","ed05b"]}), "fresh edition, place and order")?;

        // Eviction clears the report, not responsibility for the start. A different member cannot release the wait.
        sync(&alice, "computer", &format!(r#"{},"accepted":7"#, playing("ed05b", 28_000))).await?;
        db.execute("UPDATE public.member_devices SET seen_at = seen_at - interval '50 seconds' WHERE user_id = $1 AND device_id = 'computer'", &[&alice]).await.map_err(|e| e.to_string())?;
        sync(&alice, "phone", &paused("ed05b", 27_000)).await?;
        for seq in [8, 9] {
            let back = Handoff { from: "phone".into(), local: false, displaced: false, after: None, follow: Some("computer".into()), solo: None };
            check(fresh().await?.device_handoff(&alice, "phone", &back).await.map_err(|_| "return")? == HandoffOutcome::Accepted(seq), "ordinary Play")?;
            sync(&bob, "computer", &idle).await?;
            fresh().await?.device_remove(&bob, "computer", &SignOff::default()).await.map_err(|_| "remove")?;
            check(waits().await? == ["computer"] && sync(&alice, "phone", &paused("ed05b", 27_000)).await?.commands.is_empty(), "no start while absent")?;
        }
        sync(&alice, "computer", &playing("ed05b", 78_000)).await?;
        check(sync(&alice, "phone", &paused("ed05b", 27_000)).await?.commands.is_empty(), "reconnecting is not silence")?;
        sync(&alice, "computer", &format!("{}{order}", paused("ed05b", 78_100))).await?;
        let resumed = sync(&alice, "phone", &paused("ed05b", 27_000)).await?;
        check(kinds(&resumed) == [("transfer".into(), Some(9))] && resumed.commands[0].args["position_ms"] == 78_100 &&
            resumed.commands[0].args["queue"] == delivered.commands[0].args["queue"], "resume the last position and order")?;

        // A post-delivery pause releases the wait even if the tab never sends DELETE.
        sync(&alice, "phone", &paused("ed05b", 79_000)).await?;
        check(waits().await?.is_empty(), "a pause after delivery clears the destination")?;
        db.execute("UPDATE public.member_devices SET seen_at = seen_at - interval '1 day' WHERE user_id = $1", &[&alice]).await.map_err(|e| e.to_string())?;
        sync(&alice, "new-source", &playing("t2", 27_000)).await?;
        sync(&alice, "new-target", &idle).await?;
        check(handoff(&alice, "new-target", "new-source", None).await? == HandoffOutcome::Accepted(10), "fresh pair")?;
        check(waits().await? == ["new-source"], "the old tab's confirmed pause survives eviction")?;
        sync(&alice, "new-source", &paused("t2", 27_000)).await?;
        sync(&alice, "new-source", &paused("t2", 27_000)).await?;
        let moved = sync(&alice, "new-target", &idle).await?;
        check(kinds(&moved) == [("transfer".into(), Some(10))] && moved.commands[0].args["position_ms"] == 27_000, "fresh pair starts")?;
        sync(&alice, "new-target", &paused("t2", 28_000)).await?;

        // A listed peer, even with a track, is not proof of displacement. The member's lease must name it.
        let reclaim = Handoff { from: "new-target".into(), after: None, local: false, displaced: true, follow: None, solo: None };
        let request = || async {
            fresh().await?.device_handoff(&alice, "new-target", &reclaim).await.map_err(|_| "reclaim failed".to_string())
        };
        check(request().await? == HandoffOutcome::Unknown, "no lease cannot prove displacement")?;
        db.execute("INSERT INTO public.playback_leases (user_id, session_id, track_id, play_id, epoch, expires_at, updated_at) VALUES ($1,'new-target','t2','test-play',1,200,100)", &[&alice]).await.map_err(|e| e.to_string())?;
        check(request().await? == HandoffOutcome::Unknown, "a missing confirmation from the owner fails closed")?;
        db.execute("UPDATE public.playback_leases SET session_id = 'new-source' WHERE user_id = $1", &[&alice]).await.map_err(|e| e.to_string())?;
        check(request().await? == HandoffOutcome::Accepted(11) && waits().await? == ["new-source"], "a confirmed takeover needs silence even with a cached pause")?;
        sync(&alice, "new-source", &paused("t2", 30_000)).await?;
        sync(&alice, "new-source", &paused("t2", 30_000)).await?;
        let displaced = sync(&alice, "new-target", &paused("t2", 28_000)).await?;
        check(kinds(&displaced) == [("play".into(), Some(11))] && displaced.commands[0].args["displaced"] == true, "resume the displaced selection")?;

        // Committing a start does not prove that the poll carrying it reached the destination.
        for (i, stale) in ["t2", "t1"].into_iter().enumerate() {
            let seq = 12 + 2 * i as i64;
            sync(&alice, "new-target", &paused(stale, 7_000)).await?;
            sync(&alice, "new-source", &playing("t2", 27_000)).await?;
            check(handoff(&alice, "new-target", "new-source", None).await? == HandoffOutcome::Accepted(seq), "move")?;
            sync(&alice, "new-source", &paused("t2", 27_000)).await?;
            sync(&alice, "new-source", &paused("t2", 27_000)).await?;
            let lost = sync(&alice, "new-target", &paused(stale, 7_000)).await?;
            check(kinds(&lost) == [("transfer".into(), Some(seq))], "lost delivery")?;
            let pending = sync(&alice, "new-source", &paused("t2", 27_000)).await?;
            check(pending.handoff.is_some_and(|h| h.pending && !h.accepted && h.source == "new-source"), "delivery is unresolved until the receiver answers")?;
            sync(&alice, "new-target", &format!(r#"{},"accepted":11"#, paused(stale, 7_000))).await?;
            let report = sync(&alice, "new-source", &paused("t2", 27_000)).await?;
            check(waits().await?.is_empty() && report.handoff.is_some_and(|h| !h.accepted && !h.pending), "silence cannot accept this delivery")?;
            check(handoff(&alice, "new-source", "new-source", None).await? == HandoffOutcome::Accepted(seq+1), "ordinary resume")?;
            let back = sync(&alice, "new-source", &paused("t2", 27_000)).await?;
            check(kinds(&back) == [("play".into(), Some(seq+1))] && back.commands[0].args == serde_json::json!({}), "confirm the original play")?;
        }

        // Two more moves while a start is still on its way: the device it went to may yet play, so the last one waits.
        sync(&alice, "new-source", &playing("t2", 40_000)).await?;
        check(handoff(&alice, "new-target", "new-source", None).await? == HandoffOutcome::Accepted(16), "move away")?;
        sync(&alice, "new-source", &paused("t2", 40_000)).await?;
        sync(&alice, "new-source", &paused("t2", 40_000)).await?;
        check(kinds(&sync(&alice, "new-target", &paused("t2", 7_000)).await?) == [("transfer".into(), Some(16))], "a start on its way")?;
        check(handoff(&alice, "new-target", "new-source", None).await? == HandoffOutcome::Accepted(17), "move asked for again")?;
        check(handoff(&alice, "new-source", "new-source", None).await? == HandoffOutcome::Accepted(18), "play here after all")?;
        check(kinds(&sync(&alice, "new-source", &paused("t2", 40_000)).await?) == [("pause".into(), None)], "no second start while the first can still play")?;
        let told = sync(&alice, "new-target", &format!(r#"{},"accepted":16"#, playing("t2", 40_100))).await?;
        check(kinds(&told) == [("pause".into(), None)], "the device that got the first start is asked to pause")?;
        sync(&alice, "new-target", &paused("t2", 40_200)).await?;
        check(kinds(&sync(&alice, "new-source", &paused("t2", 40_000)).await?) == [("play".into(), Some(18))], "then this device plays on")?;

        // A player that says what it had heard answers a move only with a pause it sent after that, whatever lands when.
        let heard = |state: String, seq: i64| format!(r#"{state},"heard":{seq}"#);
        let settled = |reply: &SyncReply| reply.handoff.as_ref().map(|h| h.heard);
        sync(&alice, "new-source", &heard(playing("t2", 40_300), 18)).await?;
        check(handoff(&alice, "new-target", "new-source", None).await? == HandoffOutcome::Accepted(19), "move away once more")?;
        let lost = sync(&alice, "new-source", &heard(playing("t2", 41_000), 18)).await?;
        check(kinds(&lost) == [("pause".into(), None)] && settled(&lost) == Some(19), "the reply that shows the move, which the player never gets")?;
        // It pauses, plays again, and the pause also lands once more after that.
        for state in [paused("t2", 41_100), playing("t2", 41_200), paused("t2", 41_100)] {
            sync(&alice, "new-source", &heard(state, 18)).await?;
            let target = sync(&alice, "new-target", &heard(paused("t2", 7_000), 17)).await?;
            check(waits().await? == ["new-source"] && target.commands.is_empty(), "a pause from before it heard of the move starts nothing")?;
            check(settled(&target) == Some(18), "nor is the move settled for a device whose start is still to come")?;
        }
        sync(&alice, "new-source", &heard(paused("t2", 41_300), 19)).await?;
        check(waits().await?.is_empty(), "a pause sent after it heard answers at once")?;
        let start = sync(&alice, "new-target", &heard(paused("t2", 7_000), 18)).await?;
        check(kinds(&start) == [("transfer".into(), Some(19))] && start.commands[0].args["position_ms"] == 41_300 && settled(&start) == Some(19), "one start, from the last place")?;
        // The receiver's own pause from before its start lands after it, and the member takes the music back.
        sync(&alice, "new-target", &heard(paused("t2", 7_000), 18)).await?;
        check(waits().await? == ["new-target"], "the start on its way is still waited on")?;
        check(handoff(&alice, "new-source", "new-source", None).await? == HandoffOutcome::Accepted(20), "taken back")?;
        check(sync(&alice, "new-source", &heard(paused("t2", 41_300), 19)).await?.commands.is_empty(), "no start beside the receiver")?;
        sync(&alice, "new-target", &format!(r#"{},"accepted":19"#, heard(playing("t2", 41_400), 19))).await?;
        sync(&alice, "new-target", &heard(paused("t2", 41_500), 20)).await?;
        let back = sync(&alice, "new-source", &heard(paused("t2", 41_300), 19)).await?;
        check(back.commands.len() == 1 && back.commands[0].handoff == Some(20), "one start once the receiver is silent")?;

        // Legacy players start pulls locally and can truncate a queue. Only compatible peers may offer a move.
        let legacy = Sync::parse(br#"{"device_id":"old","label":"Legacy","kind":"phone","state":{"track_id":"t1","position_ms":0,"paused":true,"volume":70}}"#).ok_or("legacy sync")?;
        let SyncOutcome::Synced(view) = fresh().await?.device_sync(&alice, "test-session", &legacy).await.map_err(|_| "legacy store")? else { return Err("legacy throttle".into()) };
        check(view.devices.iter().all(|d| d.is_self), "no legacy pull from a coordinated device")?;
        check(!sync(&alice, "new-target", &idle).await?.devices.iter().any(|d| d.device_id == "old"), "no coordinated pull from legacy")?;
        check(handoff(&alice, "new-source", "old", None).await? == HandoffOutcome::Unknown, "no legacy source")?;
        check(handoff(&alice, "old", "new-source", None).await? == HandoffOutcome::Unknown, "no legacy destination")?;
        let direct = nntune_api::member_devices::Command::parse(br#"{"kind":"transfer","args":{"track_id":"t1","position_ms":0,"paused":false,"queue":["t1"]}}"#).ok_or("legacy transfer")?;
        check(!fresh().await?.device_command(&alice, "new-source", &direct).await.map_err(|_| "legacy command")?, "no direct transfer into a coordinated player")?;

        let older = Sync::parse(br#"{"device_id":"q4","label":"Older","kind":"phone","coordinated":true,"accepted":0,"state":{"track_id":"t1","position_ms":7000,"paused":true,"volume":70}}"#).ok_or("q4 sync")?;
        let SyncOutcome::Synced(view) = fresh().await?.device_sync(&alice, "test-session", &older).await.map_err(|_| "q4 sync")? else { return Err("q4 throttled".into()) };
        check(view.devices.iter().all(|d| d.is_self), "the previous client cannot pick a new source")?;
        check(handoff(&alice, "q4", "new-source", None).await? == HandoffOutcome::Unknown, "no move to an older receiver")?;
        check(handoff(&alice, "new-source", "q4", None).await? == HandoffOutcome::Unknown, "no move from an older sender")?;

        // An older page hears of no handoff, so the API itself pauses it, but only while a newer page has the music.
        let older = |state: String| {
            let (fresh, alice) = (&fresh, &alice);
            async move {
                db.execute("UPDATE public.member_devices SET seen_at = seen_at - interval '1 second' WHERE user_id = $1", &[alice]).await.map_err(|e| e.to_string())?;
                let body = format!(r#"{{"device_id":"old","label":"Legacy","kind":"phone"{state}}}"#);
                let sync = Sync::parse(body.as_bytes()).ok_or("legacy body")?;
                match fresh().await?.device_sync(alice, "test-session", &sync).await.map_err(|_| "legacy sync")? {
                    SyncOutcome::Synced(reply) => Ok::<SyncReply, String>(reply),
                    SyncOutcome::Throttled => Err("throttled".to_string()),
                }
            }
        };
        let told = older(playing("t1", 1_000)).await?;
        check(kinds(&told) == [("pause".into(), None)] && told.poll_hint_ms() == 2_000, "a start on its way to a newer page")?;
        check(older(paused("t1", 1_000)).await?.commands.is_empty(), "nothing to tell a silent page")?;
        sync(&alice, "new-source", &heard(playing("t2", 41_600), 20)).await?;
        check(kinds(&older(playing("t1", 1_000)).await?) == [("pause".into(), None)], "a newer page plays")?;
        // A newer page that asks for a start may yet be refused, so it stops nothing until the lease is its own.
        let asking = format!(r#"{},"accepted":20"#, heard(idle.replace("true", "false"), 20));
        for (holder, stops) in [("new-target", false), ("new-source", true)] {
            db.execute("UPDATE public.playback_leases SET session_id = $2 WHERE user_id = $1", &[&alice, &holder]).await.map_err(|e| e.to_string())?;
            sync(&alice, "new-source", &asking).await?;
            check(older(playing("t1", 1_000)).await?.commands.is_empty() != stops, holder)?;
        }
        sync(&alice, "new-source", &heard(paused("t2", 41_700), 20)).await?;
        check(older(playing("t1", 1_000)).await?.commands.is_empty(), "the older page may play beside silent ones")?;
        let seen = sync(&alice, "new-source", &heard(paused("t2", 41_700), 20)).await?;
        check(seen.beside.older_ago_ms.is_some_and(|ago| (1_000..5_000).contains(&ago)), "and a newer page hears that it does")?;

        // It takes its turn in a handoff like any other device. If it is gone for good, it holds up no later request.
        let own = |seq: i64| {
            let request = handoff(&alice, "new-source", "new-source", None);
            async move { check(request.await? == HandoffOutcome::Accepted(seq), "Play") }
        };
        own(21).await?;
        let silent = heard(paused("t2", 41_700), 20);
        check(waits().await? == ["old"] && sync(&alice, "new-source", &silent).await?.commands.is_empty(), "no start while the older page plays")?;
        db.execute("UPDATE public.member_devices SET seen_at = seen_at - interval '50 seconds' WHERE user_id = $1 AND device_id = 'old'", &[&alice]).await.map_err(|e| e.to_string())?;
        check(kinds(&sync(&alice, "new-source", &silent).await?) == [("play".into(), Some(21))], "it starts once that page has said nothing for 45 s")?;

        // The same goes for a move away from a device that cannot be reached: its queue stays until the move is over.
        sync(&alice, "new-source", &heard(paused("t2", 41_700), 21)).await?;
        sync(&alice, "gone", &format!(r#"{},"queue":{{"rev":"q5-gone","ids":["t3","t4"]}}"#, playing("t3", 5_000))).await?;
        check(handoff(&alice, "new-source", "gone", None).await? == HandoffOutcome::Accepted(22), "Play here")?;
        check(sync(&alice, "new-source", &silent).await?.commands.is_empty(), "no start while it may still play")?;
        db.execute("UPDATE public.member_devices SET seen_at = seen_at - interval '50 seconds' WHERE user_id = $1 AND device_id = 'gone'", &[&alice]).await.map_err(|e| e.to_string())?;
        let taken = sync(&alice, "new-source", &silent).await?;
        check(kinds(&taken) == [("transfer".into(), Some(22))] && taken.commands[0].args["queue"] == serde_json::json!(["t3", "t4"]), "its queue moves here")?;
        check(taken.devices.iter().all(|d| d.device_id != "gone"), "it is not listed any more")?;

        // A page whose own syncs fail asks over the start route. Every device that plays, or is about to, gets one pause.
        let visit = Cell::new(0);
        let stop = |user: &str| {
            let (user, fresh, visit) = (user.to_owned(), &fresh, visit.get());
            async move { fresh().await?.device_stop_others(&user, "mute", visit).await.map(|(playing, _)| playing).map_err(|_| "stop".to_string()) }
        };
        check(stop(&alice).await?, "the start to new-source is on its way")?;
        sync(&alice, "new-source", &heard(playing("t3", 6_000), 22)).await?;
        check(stop(&alice).await? && stop(&alice).await?, "it plays")?;
        check(kinds(&sync(&alice, "new-source", &heard(playing("t3", 7_000), 22)).await?) == [("pause".into(), None)], "asked once")?;
        sync(&alice, "new-source", &heard(paused("t3", 7_100), 22)).await?;
        check(!stop(&alice).await?, "nobody plays")?;
        check(sync(&bob, "other", &playing("t9", 3)).await?.commands.is_empty(), "isolation: another account is not asked")?;

        // It says there what it does as well. A start elsewhere waits for it, and it hears there that it has to stop.
        let report = |user: &str, label: &str, paused: bool| {
            let (user, fresh, visit) = (user.to_owned(), &fresh, visit.get());
            let device = serde_json::from_value(serde_json::json!({ "label": label, "kind": "phone", "state": { "track_id": null, "position_ms": 0, "paused": paused, "volume": 70 } }));
            Box::pin(async move { fresh().await?.device_unsynced(&user, "test-session", "mute", visit, &device.map_err(|e| e.to_string())?).await.map_err(|_| "report".to_string()) })
        };
        check(report(&alice, "Mute", false).await? == Some(false), "nobody has asked it to stop")?;
        check(report(&alice, " ", false).await?.is_none(), "a label is required")?;
        check(handoff(&alice, "new-source", "new-source", None).await? == HandoffOutcome::Accepted(23), "Play elsewhere")?;
        let silent = heard(paused("t3", 7_100), 23);
        check(waits().await? == ["mute"] && sync(&alice, "new-source", &silent).await?.commands.is_empty(), "no start while it plays")?;
        check(report(&alice, "Mute", false).await? == Some(true) && report(&alice, "Mute", false).await? == Some(true), "asked until it has stopped")?;
        check(report(&bob, "Mute", false).await? == Some(false), "isolation: another account's device of that name plays on")?;
        check(sync(&alice, "new-source", &silent).await?.commands.is_empty(), "no start before it says that it has stopped")?;
        check(report(&alice, "Mute", true).await? == Some(false) && waits().await?.is_empty(), "it has stopped")?;
        check(kinds(&sync(&alice, "new-source", &silent).await?) == [("play".into(), Some(23))], "the start goes out")?;
        check(report(&alice, "Mute", false).await? == Some(false), "that pause does not stop its next play")?;
        report(&alice, "Mute", true).await?;

        // A start that went out to it can still sound there, whatever an earlier report says.
        sync(&alice, "new-source", &silent).await?;
        check(handoff(&alice, "mute", "new-source", None).await? == HandoffOutcome::Accepted(24), "Play there")?;
        sync(&alice, "new-source", &heard(paused("t3", 7_100), 24)).await?;
        check(kinds(&sync(&alice, "mute", &heard(idle.clone(), 24)).await?) == [("transfer".into(), Some(24))], "the start goes there")?;
        report(&alice, "Mute", true).await?;
        check(waits().await? == ["mute"], "it still counts")?;

        // The browser can bring a page back before its sign-off lands, however late that is. It names the visit that it
        // ends, so it says nothing about what the page has said since, over either route.
        let sign_off = |visit: Option<u32>| {
            let (fresh, alice, said) = (&fresh, &alice, SignOff { visit });
            Box::pin(async move { fresh().await?.device_remove(alice, "mute", &said).await.map_err(|_| "sign off".to_string()) })
        };
        visit.set(1);
        stop(&alice).await?;
        sign_off(Some(0)).await?;
        check(waits().await? == ["mute"], "it is back and has asked over the start route")?;
        visit.set(2);
        report(&alice, "Mute", false).await?;
        sign_off(Some(1)).await?;
        check(waits().await? == ["mute"], "it is back again and says there that it plays")?;
        db.execute("DELETE FROM public.member_devices WHERE user_id = $1 AND device_id = 'mute'", &[&alice]).await.map_err(|e| e.to_string())?;
        report(&alice, "Mute", false).await?;
        sign_off(Some(1)).await?;
        check(waits().await? == ["mute"], "its row had expired, and its report made a new one")?;
        let pick = heard(paused("t3", 7_100), 24);
        let row = Handoff { from: "new-source".into(), local: true, displaced: false, after: None, follow: None, solo: None };
        check(fresh().await?.device_handoff(&alice, "new-source", &row).await.map_err(|_| "row")? == HandoffOutcome::Accepted(25), "a row pressed elsewhere")?;
        sync(&alice, "mute", &format!(r#"{},"visit":3"#, heard(playing("t3", 8_000), 24))).await?;
        // A report from the visit before can arrive after that.
        report(&alice, "Mute", false).await?;
        sign_off(Some(2)).await?;
        check(sync(&alice, "new-source", &pick).await?.commands.is_empty(), "no start while the page that is back plays")?;
        sign_off(Some(3)).await?;
        check(kinds(&sync(&alice, "new-source", &pick).await?) == [("play".into(), Some(25))], "a closed page holds up nothing")?;
        // An older page names no visit.
        report(&alice, "Mute", false).await?;
        sign_off(None).await?;
        check(!sync(&alice, "new-source", &pick).await?.devices.iter().any(|d| d.device_id == "mute"), "an older page signs off as before")?;

        // Nothing would wait for a device that has no row, so it must not hear that it can play on.
        db.execute("INSERT INTO public.member_devices (user_id, device_id, label, kind, paused, volume, seen_at) SELECT $1, 'more-' || n, 'More', 'phone', TRUE, 70, now() FROM generate_series(1, 8) n", &[&bob]).await.map_err(|e| e.to_string())?;
        check(report(&bob, "Mute", false).await.is_err(), "a ninth device gets no answer")?;

        db.execute("DELETE FROM public.users WHERE id = $1", &[&alice]).await.map_err(|e| e.to_string())?;
        let left: i64 = db.query_one("SELECT count(*) FROM public.member_handoffs WHERE user_id = $1", &[&alice]).await.map_err(|e| e.to_string())?.get(0);
        check(left == 0, "account deletion left a handoff")?;
        Ok(())
    }.await;
    accounts.cleanup().await;
    result.unwrap();
}

/// A device that played alone plays on without a network. Losing contact with it says nothing about whether it has stopped.
#[tokio::test]
async fn member_start_waits_for_a_device_that_played_alone_until_it_is_heard_of() {
    use nntune_api::member_devices::{
        Handoff, HandoffOutcome, SignOff, SoloRule, Sync, SyncOutcome, SyncReply,
    };

    let accounts = disposable_accounts::Accounts::new(1).await;
    let alice = accounts.id(0).to_owned();
    let db = &accounts.observer;
    let result: Result<(), String> = async {
        let fresh = || async {
            Ok::<_, String>(catalogue_store_for_postgres_test(
                private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)),
            ))
        };
        let age = |device: &str, seconds: i32| {
            let device = device.to_owned();
            let alice = &alice;
            async move {
                db.execute("UPDATE public.member_devices SET seen_at = seen_at - $3 * interval '1 second', state_at = state_at - $3 * interval '1 second' WHERE user_id = $1 AND device_id = $2", &[alice, &device, &f64::from(seconds)]).await.map_err(|e| e.to_string())?;
                db.execute("UPDATE public.member_away SET seen_at = seen_at - $3 * interval '1 second' WHERE user_id = $1 AND device_id = $2", &[alice, &device, &f64::from(seconds)]).await.map_err(|e| e.to_string())
            }
        };
        // `known` is what the device says of other pages, as `bounded`.
        let sync = |id: &str, paused: bool, known: bool, heard: i64| {
            let (id, fresh, age, alice) = (id.to_owned(), &fresh, &age, &alice);
            async move {
                age(&id, 1).await?;
                let body = format!(r#"{{"device_id":"{id}","label":"Device {id}","kind":"phone","coordinated":true,"queue_version":5,"accepted":0,"heard":{heard},"bounded":{known},"queue":{{"rev":"q5-{id}","ids":["t"]}},"state":{{"track_id":"t","position_ms":5000,"paused":{paused},"volume":70}}}}"#);
                let sync = Sync::parse(body.as_bytes()).ok_or("sync body")?;
                match fresh().await?.device_sync(alice, "test-session", &sync).await.map_err(|_| "sync failed")? {
                    SyncOutcome::Synced(reply) => Ok::<SyncReply, String>(reply),
                    SyncOutcome::Throttled => Err("throttled".to_string()),
                }
            }
        };
        let ask = |to: &str, after: Option<i64>, displaced: bool, solo: Option<SoloRule>| {
            let (to, fresh, alice) = (to.to_owned(), &fresh, &alice);
            async move {
                let request = Handoff { from: to.clone(), after, local: true, displaced, follow: None, solo };
                fresh().await?.device_handoff(alice, &to, &request).await.map_err(|_| "handoff failed".to_string())
            }
        };
        let gone = |id: &str| {
            let (id, fresh, alice) = (id.to_owned(), &fresh, &alice);
            async move { fresh().await?.device_remove(alice, &id, &SignOff::default()).await.map_err(|_| "remove".to_string()) }
        };
        let kinds = |reply: &SyncReply| reply.commands.iter().map(|c| c.kind.clone()).collect::<Vec<_>>();
        let named = |reply: &SyncReply| reply.beside.solo.as_ref().map(|solo| solo.device_id.clone());
        let check = |ok: bool, what: &str| if ok { Ok(()) } else { Err(what.to_string()) };
        let wait = Some(SoloRule::Wait);

        // The phone plays alone and is lost for ten hours. The computer opens then.
        sync("phone", false, false, 0).await?;
        age("phone", 36_000).await?;
        sync("computer", true, false, 0).await?;
        let reply = sync("computer", true, false, 0).await?;
        check(reply.devices.len() == 1 && named(&reply) == Some("phone".into()), "its row is gone, its name is not")?;
        check(ask("computer", None, false, wait).await? == HandoffOutcome::Accepted(1), "a pick")?;
        check(kinds(&sync("computer", true, false, 0).await?).is_empty(), "no time makes that start safe")?;
        check(ask("computer", Some(1), false, wait).await? == HandoffOutcome::Accepted(2), "it asks again before its 30 s end")?;
        check(kinds(&sync("computer", true, false, 1).await?).is_empty(), "and still waits")?;
        // The phone is back, still playing. It hears the pause, and the computer starts once it has stopped.
        check(kinds(&sync("phone", false, false, 0).await?) == ["pause", "pause"], "the phone is told to pause, once for each request")?;
        check(kinds(&sync("computer", true, false, 1).await?).is_empty(), "it has not said that it did")?;
        sync("phone", true, true, 2).await?;
        let reply = sync("computer", true, true, 1).await?;
        check(kinds(&reply) == ["play"] && named(&reply).is_none(), "then the computer starts, and nobody is named")?;

        // The member no longer wants it: whoever comes back plays on.
        for id in ["phone", "computer"] { gone(id).await?; }
        sync("phone", false, false, 3).await?;
        age("phone", 60).await?;
        sync("computer", true, false, 3).await?;
        check(ask("computer", None, false, wait).await? == HandoffOutcome::Accepted(3), "another pick")?;
        check(ask("computer", Some(3), false, Some(SoloRule::Cancel)).await? == HandoffOutcome::Accepted(3), "canceled")?;
        check(ask("computer", Some(2), false, Some(SoloRule::Cancel)).await? == HandoffOutcome::Superseded, "an older one cannot be")?;
        check(kinds(&sync("phone", false, false, 3).await?).is_empty(), "the phone hears nothing of it")?;
        sync("phone", true, true, 3).await?;
        check(kinds(&sync("computer", true, true, 3).await?).is_empty(), "and nothing starts once it pauses later")?;

        // A device that knew of the other one stops by itself, so its name is not kept. One whose replies were lost did not know.
        for (known, held) in [(true, false), (false, true)] {
            sync("phone", false, known, 3).await?;
            age("phone", 60).await?;
            sync("computer", true, true, 3).await?;
            check(named(&sync("computer", true, true, 3).await?).is_some() == held, "only a device that did not know plays on")?;
        }

        // The member says to start anyway: that is a request without a wait. The next one waits again.
        check(ask("computer", None, false, None).await? == HandoffOutcome::Accepted(4), "anyway")?;
        check(kinds(&sync("computer", true, false, 3).await?) == ["play"], "it starts")?;
        check(ask("computer", None, false, wait).await? == HandoffOutcome::Accepted(5), "a new pick")?;
        check(kinds(&sync("computer", true, false, 4).await?).is_empty(), "is a new question")?;

        // The phone's play took the account's stream before it was lost. That proves who has it, whether the start waits or not.
        db.execute("INSERT INTO public.playback_leases (user_id,session_id,track_id,play_id,epoch,expires_at,updated_at) VALUES ($1,'phone','t',gen_random_uuid(),1,1045,1000)", &[&alice]).await.map_err(|e| e.to_string())?;
        check(ask("computer", None, true, wait).await? == HandoffOutcome::Accepted(6), "a lost device that played alone holds it")?;
        check(kinds(&sync("computer", true, false, 5).await?).is_empty(), "and is waited for")?;
        check(ask("computer", None, true, None).await? == HandoffOutcome::Accepted(7), "anyway")?;
        check(kinds(&sync("computer", true, false, 5).await?) == ["play"], "or is not")?;

        // The phone is back and starts. The newest move is its own, and that holds up only a start that waits for it.
        for (solo, seq) in [(None, 9), (wait, 11)] {
            sync("phone", true, true, seq - 2).await?;
            check(ask("phone", None, false, None).await? == HandoffOutcome::Accepted(seq - 1), "the phone starts")?;
            sync("computer", true, true, seq - 1).await?;
            sync("computer", true, true, seq - 1).await?;
            check(kinds(&sync("phone", true, false, seq - 2).await?) == ["play"], "once the computer is silent")?;
            sync("phone", false, false, seq - 1).await?;
            age("phone", 60).await?;
            sync("computer", true, false, seq - 1).await?;
            check(named(&sync("computer", true, false, seq - 1).await?) == Some("phone".into()), "and is lost")?;
            check(ask("computer", None, false, solo).await? == HandoffOutcome::Accepted(seq), "the computer asks")?;
            check(kinds(&sync("computer", true, false, seq - 1).await?).is_empty() == solo.is_some(), "only one of the two waits")?;
        }

        // One that is out of reach is named before one that plays now: nobody has to stop for a start that waits anyway.
        sync("tablet", false, false, 6).await?;
        check(named(&sync("computer", true, true, 5).await?) == Some("phone".into()), "the lost one goes first")?;
        let (playing, solo) = fresh().await?.device_stop_others(&alice, "computer", 0).await.map_err(|_| "stop")?;
        check(playing && solo.is_some_and(|solo| solo.device_id == "phone"), "on the start route as well")?;
        gone("tablet").await?;

        // The player lets a new start wait for 24 h. The name goes an hour later, so none disappears under a start that waits.
        age("phone", 86_400).await?;
        sync("computer", true, false, 5).await?;
        check(named(&sync("computer", true, false, 5).await?) == Some("phone".into()), "24 h later")?;
        age("phone", 3_600).await?;
        sync("computer", true, false, 5).await?;
        check(named(&sync("computer", true, false, 5).await?).is_none(), "25 h later")?;

        // Seven names are kept, like seven other devices.
        for n in 0..8 {
            sync(&format!("tab-{n}"), false, false, 6).await?;
            age(&format!("tab-{n}"), 60 + (8 - n) * 10).await?;
        }
        for _ in 0..2 { sync("computer", true, false, 5).await?; }
        let kept: Vec<String> = db.query_one("SELECT array_agg(device_id ORDER BY device_id) FROM public.member_away WHERE user_id = $1", &[&alice]).await.map_err(|e| e.to_string())?.get(0);
        check(kept == (1..8).map(|n| format!("tab-{n}")).collect::<Vec<_>>(), "the newest seven")?;
        gone("tab-7").await?;
        check(named(&sync("computer", true, false, 5).await?) == Some("tab-6".into()), "a sign-off takes a name back")
    }.await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn taste_exclusion_put_waits_for_the_account_fence_and_loses_to_deletion() {
    use nntune_api::preference_rows::ExclusionKind;
    let accounts = disposable_accounts::Accounts::new(1).await;
    let owner = accounts.id(0).to_owned();
    let observer = &accounts.observer;
    let locker = client(false).await;
    let result: Result<(), String> = async {
        locker
            .batch_execute("BEGIN")
            .await
            .map_err(|e| e.to_string())?;
        locker
            .execute(
                "UPDATE public.users SET deleting_at=now() WHERE id=$1",
                &[&owner],
            )
            .await
            .map_err(|e| e.to_string())?;
        let locker_pid: i32 = locker
            .query_one("SELECT pg_backend_pid()", &[])
            .await
            .map_err(|e| e.to_string())?
            .get(0);
        let writer = private_client().await?;
        let writer_pid: i32 = writer
            .query_one("SELECT pg_backend_pid()", &[])
            .await
            .map_err(|e| e.to_string())?
            .get(0);
        let store = catalogue_store_for_postgres_test(
            writer,
            false,
            Err(StoreError),
            Rc::new(Cell::new(0)),
        );
        let put = store.taste_exclusion_put(&owner, ExclusionKind::Track, "excluded-track", 1);
        tokio::pin!(put);
        blocker_observer::observe_blocked(observer, locker_pid, writer_pid, put.as_mut()).await?;
        locker
            .batch_execute("COMMIT")
            .await
            .map_err(|e| e.to_string())?;
        if put.await.is_ok() {
            return Err("a deleting account wrote a taste exclusion".into());
        }
        let count: i64 = observer
            .query_one(
                "SELECT count(*) FROM public.taste_exclusions WHERE user_id=$1",
                &[&owner],
            )
            .await
            .map_err(|e| e.to_string())?
            .get(0);
        if count != 0 {
            return Err("taste exclusion persisted for a deleting account".into());
        }
        Ok(())
    }
    .await;
    let _ = locker.batch_execute("ROLLBACK").await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn account_export_reads_only_the_callers_hidden_items() {
    let accounts = disposable_accounts::Accounts::new(2).await;
    let (owner, other) = (accounts.id(0).to_owned(), accounts.id(1).to_owned());
    let observer = &accounts.observer;
    let result: Result<(), String> = async {
        for (user, title) in [(&owner, "Mine"), (&other, "Theirs")] {
            observer
                .execute(
                    "INSERT INTO public.member_hidden (user_id, kind, mbid, title, artist, created_at) \
                     VALUES ($1, 'track', gen_random_uuid(), $2, 'Artist', 1)",
                    &[user, &title],
                )
                .await
                .map_err(|e| e.to_string())?;
        }
        let store = catalogue_store_for_postgres_test(private_client().await?, false, Err(StoreError), Rc::new(Cell::new(0)));
        let export = store
            .account_export_data(&owner)
            .await
            .map_err(|_| "export failed")?
            .ok_or("export found no account")?;
        let titles: Vec<&str> = export.hidden.iter().map(|item| item.title.as_str()).collect();
        if titles != ["Mine"] {
            return Err(format!("export carried another member's hidden items: {titles:?}"));
        }
        Ok(())
    }
    .await;
    accounts.cleanup().await;
    result.unwrap();
}

#[tokio::test]
async fn ripping_log_writes_only_while_on_and_never_for_a_service_account() {
    use nntune_api::ripping::Signal;
    let accounts = disposable_accounts::Accounts::new(2).await;
    let (member, service) = (accounts.id(0).to_owned(), accounts.id(1).to_owned());
    let observer = &accounts.observer;
    let key = nntune_api::admin::SettingKey::RippingDetector.as_str();
    let result: Result<(), String> = async {
        observer
            .execute(
                "INSERT INTO public.service_accounts (user_id, created_at) VALUES ($1, 1)",
                &[&service],
            )
            .await
            .map_err(|e| e.to_string())?;
        let set = async |on: bool| {
            observer
                .execute(
                    "INSERT INTO public.app_settings (key, value, updated_at) VALUES ($1, $2, 1) \
                     ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
                    &[&key, &if on { "1" } else { "0" }],
                )
                .await
                .map_err(|e| e.to_string())
        };
        // The switch is cached for a minute: the second signal rereads it and
        // the last two run on the cached "on", so only the SQL can refuse them.
        let record = async |user: &str, play: &str, seconds: u64| {
            let store = catalogue_store_for_postgres_test(
                private_client().await?,
                false,
                Err(StoreError),
                Rc::new(Cell::new(0)),
            );
            let now_ms = 4_000_000_000_000 + seconds * 1000;
            let signal = Signal {
                user_id: user,
                track_id: "track",
                play_id: play,
                now_ms,
                range_start: 0,
                asn: None,
            };
            store
                .record_play_signal(&signal)
                .await
                .map_err(|_| "signal write failed".to_owned())
        };
        let logged = async |play: &str| -> Result<i64, String> {
            Ok(observer
                .query_one(
                    "SELECT count(*) FROM public.play_signals WHERE play_id = $1",
                    &[&play],
                )
                .await
                .map_err(|e| e.to_string())?
                .get(0))
        };
        let off = format!("rip-off-{member}");
        let on = format!("rip-on-{member}");
        let headless = format!("rip-service-{service}");
        let stale = format!("rip-stale-{member}");
        set(false).await?;
        record(&member, &off, 0).await?;
        set(true).await?;
        record(&member, &on, 61).await?;
        record(&service, &headless, 62).await?;
        set(false).await?;
        record(&member, &stale, 63).await?;
        let counts = (
            logged(&off).await?,
            logged(&on).await?,
            logged(&headless).await?,
            logged(&stale).await?,
        );
        if counts != (0, 1, 0, 0) {
            return Err(format!(
                "wrong signal rows (off, on, service, switched off): {counts:?}"
            ));
        }
        Ok(())
    }
    .await;
    let _ = observer
        .execute("DELETE FROM public.app_settings WHERE key = $1", &[&key])
        .await;
    accounts.cleanup().await;
    result.unwrap();
}

async fn track_request_mirror() -> Result<Client, StoreError> {
    let mirror = private_client().await.map_err(|_| StoreError)?;
    for table in [
        "mb_artist",
        "mb_release",
        "mb_recording",
        "mb_track",
        "mb_recording_display_title",
    ] {
        mirror
            .batch_execute(&format!(
                "CREATE TEMP TABLE {table} (LIKE public.{table} INCLUDING DEFAULTS)"
            ))
            .await
            .map_err(|_| StoreError)?;
    }
    mirror
        .batch_execute(&format!(
            "INSERT INTO mb_artist (mbid, name) VALUES ('{OTHER_RELEASE}', 'Synthetic Artist');
             INSERT INTO mb_release (mbid, artist_mbid, title, year)
             VALUES ('{RELEASE}', '{OTHER_RELEASE}', 'Synthetic Album', 2001);
             INSERT INTO mb_recording (mbid, release_mbid, title)
             VALUES ('{RECORDING}', '{RELEASE}', 'Synthetic Song');
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
             VALUES ('{RELEASE}', '{RECORDING}', 1, 1)"
        ))
        .await
        .map_err(|_| StoreError)?;
    Ok(mirror)
}

/// The titles that the release search, release page and request target read, each with
/// the number of mirror connections it tried. `None` is a store error.
async fn track_request_reads(
    configured: bool,
    mirror: impl AsyncFn() -> Result<Client, StoreError>,
) -> [(&'static str, Option<Vec<String>>, usize); 3] {
    let fresh = async || {
        let attempts = Rc::new(Cell::new(0));
        let app = private_client().await.unwrap();
        let store =
            catalogue_store_for_postgres_test(app, configured, mirror().await, attempts.clone());
        (store, attempts)
    };
    let (store, attempts) = fresh().await;
    let search = store.track_request_search("synthetic").await.ok();
    let search = (
        "search",
        search.map(|hits| hits.into_iter().map(|hit| hit.title).collect()),
        attempts.get(),
    );
    let (store, attempts) = fresh().await;
    let release = store.track_request_release(RELEASE).await.ok();
    let release = (
        "release",
        release.map(|found| {
            let (release, tracks) = found.expect("the seeded release");
            let tracks = tracks.into_iter().map(|track| track.title);
            std::iter::once(release.title).chain(tracks).collect()
        }),
        attempts.get(),
    );
    let (store, attempts) = fresh().await;
    let target = store
        .track_request_target(TargetKind::Recording, RECORDING, None, None)
        .await
        .ok();
    let target = (
        "target",
        target.map(|found| vec![found.expect("the seeded recording").title]),
        attempts.get(),
    );
    [search, release, target]
}

#[tokio::test]
async fn track_request_reads_never_connect_to_an_unconfigured_mirror() {
    assert_eq!(
        track_request_reads(false, async || Err(StoreError)).await,
        [
            ("search", None, 0),
            ("release", None, 0),
            ("target", None, 0)
        ]
    );
}

#[tokio::test]
async fn track_request_reads_try_a_configured_mirror_once() {
    assert_eq!(
        track_request_reads(true, async || Err(StoreError)).await,
        [
            ("search", None, 1),
            ("release", None, 1),
            ("target", None, 1)
        ]
    );
    let titles = |titles: &[&str]| Some(titles.iter().map(|title| title.to_string()).collect());
    assert_eq!(
        track_request_reads(true, track_request_mirror).await,
        [
            ("search", titles(&["Synthetic Album"]), 1),
            ("release", titles(&["Synthetic Album", "Synthetic Song"]), 1),
            ("target", titles(&["Synthetic Song"]), 1),
        ]
    );
}

#[tokio::test]
async fn member_sweep_counts_the_requests_it_fulfilled() {
    let accounts = disposable_accounts::Accounts::new(3).await;
    let [member, other, deleting] = [0, 1, 2].map(|index| accounts.id(index).to_owned());
    let observer = &accounts.observer;
    let request = async |user: &str, kind: &str| -> Result<String, String> {
        let row = observer
            .query_one(
                "WITH request AS (INSERT INTO public.track_requests \
                   (id, target_kind, target_mbid, title, created_at) \
                   SELECT id, $2, id, 'Synthetic', 1 FROM (SELECT gen_random_uuid()::text AS id) \
                   RETURNING id) \
                 INSERT INTO public.track_request_supporters (request_id, user_id, requested_at) \
                 SELECT id, $1, 1 FROM request RETURNING request_id",
                &[&user, &kind],
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok(row.get(0))
    };
    let share = async |ids: &[&String]| {
        observer
            .execute(
                "INSERT INTO public.library \
                   (idempotency_key, job_id, user_id, release_mbid, recording_mbids) \
                 SELECT 'sweep-' || id, 'sweep-' || id, NULL, \
                   CASE target_kind WHEN 'release' THEN id END, \
                   CASE target_kind WHEN 'recording' THEN ARRAY[id] ELSE ARRAY[]::text[] END \
                 FROM public.track_requests WHERE id = ANY($1)",
                &[&ids],
            )
            .await
            .map_err(|e| e.to_string())
    };
    let sweep = async |user: &str| {
        catalogue_store_for_postgres_test(
            private_client().await?,
            false,
            Err(StoreError),
            Rc::new(Cell::new(0)),
        )
        .sweep_track_requests(9, Some(user))
        .await
        .map_err(|_| "sweep failed".to_owned())
    };
    let result: Result<_, String> = async {
        let first = request(&member, "recording").await?;
        let second = request(&member, "recording").await?;
        let third = request(&member, "recording").await?;
        // Only fulfilment can prove all positions of a release. A library
        // row naming the release must leave its status and revision alone.
        let release = request(&member, "release").await?;
        let unavailable = request(&member, "recording").await?;
        let others = request(&other, "recording").await?;
        let fenced = request(&deleting, "recording").await?;
        observer
            .execute(
                "UPDATE public.users SET deleting_at = now() WHERE id = $1",
                &[&deleting],
            )
            .await
            .map_err(|e| e.to_string())?;

        share(&[&others, &fenced, &release]).await?;
        let none = sweep(&member).await?;
        share(&[&first]).await?;
        let one = sweep(&member).await?;
        share(&[&second, &third]).await?;
        let several = sweep(&member).await?;
        let repeated = sweep(&member).await?;
        let counts = (none, one, several, repeated, sweep(&deleting).await?);

        let mut statuses = Vec::new();
        for id in [
            &first,
            &second,
            &third,
            &release,
            &unavailable,
            &others,
            &fenced,
        ] {
            let row = observer
                .query_one(
                    "SELECT status, revision FROM public.track_requests WHERE id = $1",
                    &[id],
                )
                .await
                .map_err(|e| e.to_string())?;
            statuses.push((row.get::<_, String>(0), row.get::<_, i64>(1)));
        }
        Ok((counts, statuses))
    }
    .await;
    let cleaned = observer
        .batch_execute(&format!(
            "DELETE FROM public.library WHERE idempotency_key IN (SELECT 'sweep-' || request_id \
               FROM public.track_request_supporters WHERE user_id IN ('{member}', '{other}', '{deleting}')); \
             DELETE FROM public.track_requests WHERE id IN (SELECT request_id \
               FROM public.track_request_supporters WHERE user_id IN ('{member}', '{other}', '{deleting}'))"
        ))
        .await;
    accounts.cleanup().await;
    cleaned.unwrap();
    let (counts, statuses) = result.unwrap();
    assert_eq!(
        counts,
        (0, 1, 2, 0, 0),
        "none, one, several, repeated, deleting"
    );
    let fulfilled = || ("fulfilled".to_owned(), 1);
    let open = || ("open".to_owned(), 0);
    assert_eq!(
        statuses,
        [
            fulfilled(),
            fulfilled(),
            fulfilled(),
            open(),
            open(),
            open(),
            open()
        ]
    );
}

include!("fixtures/catalogue_extras_postgres.rs");
