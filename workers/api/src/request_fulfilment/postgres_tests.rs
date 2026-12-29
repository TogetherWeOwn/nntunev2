use serde_json::json;
use tokio_postgres::{config::Host, Client, Config, NoTls};

use super::fixtures::REL;
use super::TargetKind::{Recording, Release};
use super::{FulfilmentJob, FulfilmentStore, Origin, PgFulfilmentStore, State};

const NOW: i64 = 1_796_212_800;
const REC: &str = "abcdef12-3456-4789-8abc-def123456789";

pub(super) async fn connect() -> Client {
    connect_to("nntune_fulfilment_ci").await
}

async fn connect_to(database: &str) -> Client {
    let url = std::env::var("NNTUNE_TEST_DATABASE_URL").expect("the disposable Actions database");
    let mut config: Config = url.parse().unwrap();
    assert_eq!(config.get_dbname(), Some("nntune_track_requests_ci"));
    config.dbname(database);
    assert!(config.get_hostaddrs().is_empty());
    assert!(matches!(config.get_hosts(), [Host::Tcp(host)]
        if matches!(host.as_str(), "127.0.0.1" | "::1")));
    let (client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    let isolation = "SET default_transaction_isolation = 'repeatable read'";
    client.batch_execute(isolation).await.unwrap();
    client
}

fn job(id: &str, kind: &str, mbid: &str, origin: Origin) -> FulfilmentJob {
    serde_json::from_value(json!({
        "request_id": id, "target": {"kind": kind, "mbid": mbid}, "origin": origin,
        "priority": origin.priority(), "state": {"state": "queued"}, "attempts": 0,
        "due_at": NOW, "created_at": NOW, "updated_at": NOW, "version": 0, "last_error": null,
    }))
    .unwrap()
}

async fn admit(store: &PgFulfilmentStore<Client>, id: &str, mbid: &str, origin: Origin) -> bool {
    store
        .insert(&job(id, "recording", mbid, origin))
        .await
        .unwrap()
}

fn fetching(source_job_id: Option<&str>) -> State {
    let candidate = json!({"source_id": "s", "artist": "a", "title": "t"});
    serde_json::from_value(json!({
        "state": "fetching", "scope": "track", "source_job_id": source_job_id,
        "slot_reserved": source_job_id.is_some(),
        "chosen": {"candidate": candidate, "release_mbid": null, "recording_mbid": null},
    }))
    .unwrap()
}

async fn await_blocked(blocker: &Client) {
    let sql = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
               WHERE pg_backend_pid() = ANY (pg_blocking_pids(pid)))";
    await_queued(blocker, sql).await;
}

async fn await_queued(blocker: &Client, sql: &str) {
    for _ in 0..400 {
        if blocker.query_one(sql, &[]).await.unwrap().get(0) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("nothing queued behind the blocker");
}

async fn text(client: &Client, sql: &str) -> String {
    client.query_one(sql, &[]).await.unwrap().get(0)
}

#[tokio::test]
async fn production_fulfilment_requires_ownerless_namespace() {
    let mut observer = connect().await;
    let tx = observer.transaction().await.unwrap();
    let environment = "a0a00000-0000-4000-8000-000000000101";
    let shared = "a0a00000-0000-4000-8000-000000000102";
    let owned = "a0a00000-0000-4000-8000-000000000103";
    tx.batch_execute(&format!(
        "INSERT INTO users (id, email, created_at) VALUES ('rf-ns', 'rf-ns@example.test', 1);
         INSERT INTO storage_environments VALUES ('{environment}');
         INSERT INTO storage_library_namespaces VALUES
             ('{shared}', '{environment}', NULL), ('{owned}', '{environment}', 'rf-ns');"
    ))
    .await
    .unwrap();
    for (library, accepted) in [(shared, true), (owned, false)] {
        let row = tx
            .query_opt(super::OWNERLESS_CATALOGUE_SQL, &[&environment, &library])
            .await
            .unwrap();
        assert_eq!(row.is_some(), accepted);
    }
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn store_admits_joins_and_fulfils_open_requests() {
    let observer = connect().await;
    let seed = format!(
        "INSERT INTO users (id, email, created_at, deleting_at) VALUES \
           ('rf-a', 'rf-a@example.test', 1, NULL), ('rf-b', 'rf-b@example.test', 1, now()), \
           ('rf-c', 'rf-c@example.test', 1, NULL);
         INSERT INTO track_requests (id, target_kind, target_mbid, title, status, created_at, \
           resolved_at) VALUES ('req-a', 'recording', '{REC}', 'Song', 'open', 1, NULL), \
           ('req-declined', 'recording', '{REC}', 'Song', 'declined', 1, 2), \
           ('req-x', 'release', '{REL}', 'Album', 'open', 1, NULL);
         INSERT INTO track_request_supporters (request_id, user_id, requested_at) VALUES \
           ('req-a', 'rf-a', 1), ('req-a', 'rf-b', 1), ('req-declined', 'rf-b', 1), \
           ('req-x', 'rf-b', 1);"
    );
    observer.batch_execute(&seed).await.unwrap();
    let store = PgFulfilmentStore::new(connect().await);
    let auto_id = format!("auto-popular.recording.{REC}");
    let auto = job(&auto_id, "recording", REC, Origin::AutoPopular);
    assert!(store.insert(&auto).await.unwrap());
    assert!(!store.insert(&auto).await.unwrap());
    assert_eq!(store.auto_popular_since(NOW - 1).await.unwrap(), 1);
    assert_eq!(store.auto_popular_since(NOW).await.unwrap(), 0);
    assert!(admit(&store, "req-h", REL, Origin::Human).await);
    assert!(!admit(&store, "auto-popular.recording.x", REL, Origin::AutoPopular).await);

    let upper = REC.to_ascii_uppercase();
    for id in ["req-a", "req-declined"] {
        let human = job(id, "recording", &upper, Origin::Human);
        assert!(store.insert(&human).await.unwrap());
        assert!(!store.insert(&human).await.unwrap());
    }
    assert!(!admit(&store, "req-x", REC, Origin::Human).await);
    assert!(store
        .insert(&job("req-x", "release", REL, Origin::Human))
        .await
        .unwrap());
    let mut live = store.get(&auto.request_id).await.unwrap().unwrap();
    let got = (live.origin, live.priority, live.version);
    assert_eq!(got, (Origin::Human, 100, 0));
    assert_eq!(store.auto_popular_since(NOW - 1).await.unwrap(), 1);

    live.state = State::Playable;
    live.updated_at = NOW + 5;
    assert!(!store.save(&live, 1).await.unwrap());
    let joiner = connect().await;
    let join = "BEGIN; SELECT 1 FROM track_requests WHERE id = 'req-a' FOR UPDATE; \
                INSERT INTO track_request_supporters VALUES ('req-a', 'rf-c', 2);";
    joiner.batch_execute(join).await.unwrap();
    let commit = async {
        await_blocked(&joiner).await;
        joiner.batch_execute("COMMIT").await.unwrap();
    };
    assert!(tokio::join!(store.save(&live, 0), commit).0.unwrap());
    let requests = "SELECT string_agg(id || ':' || status, ',' ORDER BY id) FROM track_requests \
                    WHERE id LIKE 'req-%'";
    let got = text(&observer, requests).await;
    assert_eq!(got, "req-a:fulfilled,req-declined:declined,req-x:open");
    let notices = "SELECT string_agg(request_id || ':' || user_id || ':' || created_at, ',' \
                   ORDER BY user_id) FROM track_request_notices WHERE request_id LIKE 'req-%'";
    let got = text(&observer, notices).await;
    assert_eq!(got, format!("req-a:rf-a:{0},req-a:rf-c:{0}", NOW + 5));
    assert!(admit(&store, "req-c", REC, Origin::Human).await);
    assert_eq!(store.get("req-c").await.unwrap().unwrap().version, 0);
}

#[tokio::test]
async fn the_postgres_store_keeps_the_contract() {
    let store = PgFulfilmentStore::new(connect_to("nntune_admission_ci").await);
    super::contract_tests::joins_and_saves(&store).await;
}

#[tokio::test]
async fn a_playable_save_fulfils_the_join_it_waited_for() {
    const MBID: &str = "c0c00000-0000-4000-8000-000000000004";
    let (pg, rival) = (connect().await, connect().await);
    let (joiner, saver) = (connect().await, connect().await);
    let (joiner, saver) = (
        PgFulfilmentStore::new(joiner),
        PgFulfilmentStore::new(saver),
    );
    let seed = format!(
        "INSERT INTO users (id, email, created_at) VALUES ('sj-a', 'sj-a@example.test', 1); \
         INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) \
           VALUES ('sj-request', 'recording', '{MBID}', 'Song', 1); \
         INSERT INTO track_request_supporters VALUES ('sj-request', 'sj-a', 1);"
    );
    pg.batch_execute(&seed).await.unwrap();
    assert!(admit(&saver, "sj-feed", MBID, Origin::AutoPopular).await);
    let mut done = saver.get("sj-feed").await.unwrap().unwrap();
    done.state = State::Playable;

    // The rival stops the join after it changed the job and before it commits.
    let hold = "BEGIN; INSERT INTO fulfilment_job_requests VALUES ('sj-request', 'sj-feed')";
    rival.batch_execute(hold).await.unwrap();
    let save = async {
        await_blocked(&rival).await;
        saver.save(&done, 0).await.unwrap()
    };
    let release = async {
        let queued = "SELECT EXISTS (SELECT FROM pg_stat_activity save JOIN pg_stat_activity held \
                        ON held.pid = ANY (pg_blocking_pids(save.pid)) \
                      WHERE pg_backend_pid() = ANY (pg_blocking_pids(held.pid)))";
        await_queued(&rival, queued).await;
        rival.batch_execute("ROLLBACK").await.unwrap();
    };
    let join = admit(&joiner, "sj-request", MBID, Origin::Human);
    let (joined, saved, ()) = tokio::join!(join, save, release);
    assert!(joined && saved);
    let job = saver.job_for_request("sj-request").await.unwrap().unwrap();
    let seen = (job.request_id.as_str(), job.origin, job.state);
    assert_eq!(seen, ("sj-feed", Origin::Human, State::Playable));
    let told = "SELECT r.status || ':' || n.user_id FROM track_requests r \
                JOIN track_request_notices n ON n.request_id = r.id WHERE r.id = 'sj-request'";
    assert_eq!(text(&pg, told).await, "fulfilled:sj-a");
}

#[tokio::test]
async fn an_owner_retry_leaves_one_live_job_for_its_target() {
    const MBID: &str = "c0c00000-0000-4000-8000-000000000003";
    const WEEK: i64 = 7 * 86_400;
    let (pg, store) = (connect().await, PgFulfilmentStore::new(connect().await));
    let seed = format!(
        "INSERT INTO users (id, email, created_at, role) \
           VALUES ('rt-owner', 'rt-owner@example.test', 1, 'admin'); \
         INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) \
           VALUES ('rt-request', 'recording', '{MBID}', 'Song', 1); \
         INSERT INTO track_request_supporters VALUES ('rt-request', 'rt-owner', 1);"
    );
    pg.batch_execute(&seed).await.unwrap();
    let live = "SELECT string_agg(request_id || ':' || state, ',' ORDER BY request_id) \
                FROM fulfilment_jobs WHERE target_mbid LIKE 'c0c%3' AND state <> 'failed'";
    let stop = async |id: &str, reason: &str, now| {
        let mut job = store.get(id).await.unwrap().unwrap();
        job.state = State::Failed {
            reason: reason.into(),
        };
        (job.due_at, job.updated_at) = (now, now);
        assert!(store.save(&job, job.version).await.unwrap());
    };
    let client = futures_util::lock::Mutex::new(connect().await);
    let retry = async |now: i64| {
        let version = store.get("rt-request").await.unwrap().unwrap().version;
        let client = &mut *client.lock().await;
        super::retry_owner_request(client, "rt-owner", "rt-request", version, now as u64)
            .await
            .unwrap()
    };

    // A follow-up for the song stopped first, then the owner's own request did.
    let follow_up = super::follow_up(Recording, MBID, NOW).request_id;
    assert!(store.queue_follow_up(Recording, MBID, NOW).await.unwrap());
    stop(&follow_up, "not_on_source", NOW + WEEK).await;
    assert!(admit(&store, "rt-request", MBID, Origin::Human).await);
    stop("rt-request", "source_job_failed", NOW).await;

    assert!(store
        .queue_follow_up(Recording, MBID, NOW + WEEK)
        .await
        .unwrap());
    let running = format!("{follow_up}:queued");
    assert!(!retry(NOW + WEEK).await, "the follow-up is on it already");
    assert_eq!(text(&pg, live).await, running);

    stop(&follow_up, "not_on_source", NOW + 2 * WEEK).await;
    assert!(retry(NOW + WEEK).await, "nothing else works on the song");
    assert_eq!(text(&pg, live).await, "rt-request:queued");
    assert!(!store
        .queue_follow_up(Recording, MBID, NOW + 2 * WEEK)
        .await
        .unwrap());

    // A retry waits for an admission that holds the target, then sees its job.
    stop("rt-request", "source_job_failed", NOW).await;
    let rival = connect().await;
    let admit_first = format!(
        "BEGIN; SELECT pg_advisory_xact_lock(hashtext('fulfilment_target:recording:{MBID}')); \
         UPDATE fulfilment_jobs SET job = jsonb_set(job, '{{state}}', '{{\"state\": \"queued\"}}') \
         WHERE request_id = '{follow_up}'"
    );
    rival.batch_execute(&admit_first).await.unwrap();
    let commit = async {
        await_blocked(&rival).await;
        rival.batch_execute("COMMIT").await.unwrap();
    };
    assert!(!tokio::join!(retry(NOW + 2 * WEEK), commit).0);
    assert_eq!(text(&pg, live).await, running);
    stop(&follow_up, "source_rejected", NOW).await;
}

#[tokio::test]
async fn store_orders_due_work_and_guards_plans_and_the_lease() {
    let (observer, store) = (connect().await, PgFulfilmentStore::new(connect().await));
    let other = "0e0e0e0e-0000-4000-8000-00000000000e";
    let key = format!("SELECT pg_advisory_lock(hashtext('fulfilment_target:recording:{other}'))");
    observer.batch_execute(&key).await.unwrap();
    let admission = admit(&store, "req-l", other, Origin::Human);
    let unlock = async {
        await_blocked(&observer).await;
        let sql = "SELECT pg_advisory_unlock_all()";
        observer.batch_execute(sql).await.unwrap();
    };
    assert!(tokio::join!(admission, unlock).0);

    let finisher = connect().await;
    let finish = "BEGIN; UPDATE fulfilment_jobs SET job = jsonb_set(job, '{state}', \
                  '{\"state\": \"playable\"}') WHERE request_id = 'req-l'";
    finisher.batch_execute(finish).await.unwrap();
    let commit = async {
        await_blocked(&finisher).await;
        finisher.batch_execute("COMMIT").await.unwrap();
    };
    let (late, ()) = tokio::join!(admit(&store, "req-m", other, Origin::Human), commit);
    assert!(late && store.get("req-m").await.unwrap().is_some());

    let song = "0d0d0d0d-0000-4000-8000-00000000000d";
    let seed = format!(
        "INSERT INTO users (id, email, created_at) VALUES \
           ('rf-d', 'rf-d@example.test', 1), ('rf-e', 'rf-e@example.test', 1); \
         INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) VALUES \
           ('er-e', 'recording', '{song}', 'Song', 1); \
         INSERT INTO track_request_supporters VALUES ('er-e', 'rf-d', 1), ('er-e', 'rf-e', 1);"
    );
    observer.batch_execute(&seed).await.unwrap();
    assert!(admit(&store, "er-e", song, Origin::Human).await);
    let mut done = store.get("er-e").await.unwrap().unwrap();
    done.state = State::Playable;
    let eraser = connect().await;
    let erase = "BEGIN; DELETE FROM track_request_supporters WHERE user_id = 'rf-e'";
    eraser.batch_execute(erase).await.unwrap();
    let commit = async {
        await_blocked(&eraser).await;
        eraser.batch_execute("COMMIT").await.unwrap();
    };
    assert!(tokio::join!(store.save(&done, 0), commit).0.unwrap());
    let notices = "SELECT string_agg(user_id, ',') FROM track_request_notices \
                   WHERE request_id = 'er-e'";
    assert_eq!(text(&observer, notices).await, "rf-d");

    let t = NOW - 1_000;
    let at = |j: FulfilmentJob| FulfilmentJob {
        due_at: t,
        created_at: t,
        ..j
    };
    let other = "0f0f0f0f-0000-4000-8000-00000000000f";
    let album = "0c0c0c0c-0000-4000-8000-00000000000c";
    let mut slot = at(job("pg-slot", "recording", other, Origin::Human));
    slot.priority = 1;
    let auto = at(job(
        "auto-popular.release.x",
        "release",
        album,
        Origin::AutoPopular,
    ));
    assert!(store.insert(&slot).await.unwrap() && store.insert(&auto).await.unwrap());

    slot.state = fetching(Some("src-9"));
    assert!(store.save(&slot, 0).await.unwrap());
    assert_eq!(store.source_slots_held().await.unwrap(), 1);
    let found = store.find_by_source_job("src-9").await.unwrap().unwrap();
    assert_eq!((found.request_id.as_str(), found.version), ("pg-slot", 1));
    let due = store.due(t, 10).await.unwrap();
    let ids: Vec<_> = due.iter().map(|j| j.request_id.as_str()).collect();
    assert_eq!(ids, ["pg-slot", "auto-popular.release.x"]);
    assert!(store.due(t - 1, 10).await.unwrap().is_empty());

    let mut planned = FulfilmentJob {
        state: fetching(None),
        ..auto
    };
    assert!(store.save(&planned, 0).await.unwrap());
    assert!(store
        .insert(&job("pg-join", "release", album, Origin::Human))
        .await
        .unwrap());
    let joined = store.get(&planned.request_id).await.unwrap().unwrap();
    let got = (joined.state, joined.origin, joined.priority, joined.version);
    assert_eq!(got, (State::Matching, Origin::Human, 100, 1));
    planned.state = State::Matching;
    assert!(!store.save(&planned, 1).await.unwrap());
    planned.origin = Origin::Human;
    assert!(store.save(&planned, 1).await.unwrap());
    let saved = store.get(&planned.request_id).await.unwrap().unwrap();
    assert_eq!((saved.priority, saved.version), (100, 2));

    use crate::popular_feed_run::RunLock;
    assert!(store.acquire("run-a", t, t + 100).await.unwrap());
    assert!(!store.acquire("run-b", t + 99, t + 200).await.unwrap());
    store.release("run-b").await.unwrap();
    assert!(!store.acquire("run-b", t + 99, t + 200).await.unwrap());
    assert!(store.acquire("run-b", t + 100, t + 200).await.unwrap());
    store.release("run-b").await.unwrap();
    assert!(store.acquire("run-c", t, t + 1).await.unwrap());
    let rival = connect().await;
    let sql = format!("BEGIN; UPDATE fulfilment_run_locks SET holder = 'r', expires_at = {t} + 50");
    rival.batch_execute(&sql).await.unwrap();
    let commit = async {
        await_blocked(&rival).await;
        rival.batch_execute("COMMIT").await.unwrap();
    };
    let (won, ()) = tokio::join!(store.acquire("run-d", t + 2, t + 9), commit);
    assert!(!won.unwrap());
    let held = text(&observer, "SELECT holder FROM fulfilment_run_locks").await;
    assert_eq!(held, "r");
}

#[tokio::test]
async fn owner_tick_ignores_member_and_feed_jobs() {
    let database = "nntune_owner_fulfilment_ci";
    let observer = connect_to(database).await;
    let owner = "rf-private-owner";
    let recording = "a0a00000-0000-4000-8000-000000000001";
    let member_track = "a0a00000-0000-4000-8000-000000000002";
    observer
        .batch_execute(&format!(
            "INSERT INTO users (id, email, created_at, role) VALUES
           ('{owner}', 'rf-private-owner@example.test', 1, 'admin'),
           ('rf-private-member', 'rf-private-member@example.test', 1, 'member');
         INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) VALUES
           ('rf-private-request', 'recording', '{recording}', 'Owner track', 1),
           ('rf-member-request', 'recording', '{member_track}', 'Member track', 1);
         INSERT INTO track_request_supporters VALUES
           ('rf-private-request', '{owner}', 1), ('rf-member-request', 'rf-private-member', 1);"
        ))
        .await
        .unwrap();
    let all = PgFulfilmentStore::new(connect_to(database).await);
    assert!(admit(&all, "rf-member-request", member_track, Origin::Human).await);
    let feed = format!("auto-popular.recording.{recording}");
    let mut feed = job(&feed, "recording", recording, Origin::AutoPopular);
    feed.created_at = NOW - 1;
    assert!(all.insert(&feed).await.unwrap());

    let scoped = PgFulfilmentStore::for_owner(connect_to(database).await, owner.to_owned());
    assert!(!admit(&scoped, "rf-private-request", recording, Origin::Human).await);
    let mut previous = all.get(&feed.request_id).await.unwrap().unwrap();
    previous.state = State::Playable;
    assert!(all.save(&previous, 0).await.unwrap());
    let unrelated = "a0a00000-0000-4000-8000-000000000003";
    assert!(admit(&all, "unrelated-feed", unrelated, Origin::AutoPopular).await);
    assert!(admit(&scoped, "rf-private-request", recording, Origin::Human).await);
    let due = scoped.due(NOW, 16).await.unwrap();
    let [only] = due.as_slice() else {
        panic!("expected exactly one owner job");
    };
    assert_eq!(only.request_id, "rf-private-request");
    let follow_up = super::follow_up(Recording, "a0a00000-0000-4000-8000-0000000000f1", NOW);
    assert!(all.insert(&follow_up).await.unwrap());
    let due = scoped.due(NOW, 16).await.unwrap();
    assert_eq!(due.len(), 2);
    assert_eq!(due[1].request_id, follow_up.request_id);
    let ahead = (
        scoped.jobs_waiting_above(follow_up.priority).await.unwrap(),
        all.jobs_waiting_above(follow_up.priority).await.unwrap(),
    );
    assert_eq!(ahead, (1, 2));
    let retry = async |actor, version| {
        let mut client = connect_to(database).await;
        super::retry_owner_request(&mut client, actor, &only.request_id, version, NOW as u64).await
    };
    let mut stopped = only.clone();
    for (version, reason, can_retry) in
        [(0, "ingest_overdue", false), (1, "source_job_failed", true)]
    {
        stopped.state = State::Failed {
            reason: reason.into(),
        };
        assert!(scoped.save(&stopped, version).await.unwrap());
        let progress = super::owner_progress(&observer, owner).await.unwrap();
        let revision = version + 1;
        assert_eq!(
            progress[&only.request_id]["retry_version"].as_u64(),
            can_retry.then_some(revision)
        );
        assert!(!retry("rf-private-member", revision).await.unwrap());
        assert!(!retry(owner, version).await.unwrap());
        assert_eq!(retry(owner, revision).await.unwrap(), can_retry);
        assert!(!retry(owner, revision).await.unwrap());
    }
    let mut member_job = all.get("rf-member-request").await.unwrap().unwrap();
    member_job.state = fetching(Some("sj-member-scope"));
    member_job.due_at = NOW + 60;
    assert!(all.save(&member_job, member_job.version).await.unwrap());
    let mut owner_job = scoped.get(&only.request_id).await.unwrap().unwrap();
    owner_job.state = fetching(Some("sj-owner-scope"));
    owner_job.due_at = NOW + 60;
    assert!(scoped.save(&owner_job, owner_job.version).await.unwrap());
    let wake = super::queue::make_source_job_due;
    assert!(!wake(&scoped, "sj-member-scope", NOW).await.unwrap());
    assert!(wake(&scoped, "sj-owner-scope", NOW).await.unwrap());
    assert_eq!(
        scoped.get(&only.request_id).await.unwrap().unwrap().due_at,
        NOW
    );
    assert_eq!(
        all.get("rf-member-request").await.unwrap().unwrap().due_at,
        NOW + 60
    );
    observer.execute(
        "INSERT INTO track_request_supporters VALUES ('rf-private-request', 'rf-private-member', 2)",
        &[],
    ).await.unwrap();
    let mut complete = scoped.get(&only.request_id).await.unwrap().unwrap();
    complete.state = State::Playable;
    assert!(scoped.save(&complete, complete.version).await.unwrap());
    let counts =
        "SELECT count(*) FROM track_request_notices WHERE request_id = 'rf-private-request'";
    let count: i64 = observer.query_one(counts, &[]).await.unwrap().get(0);
    assert_eq!(count, 0);
    assert_eq!(
        text(
            &observer,
            "SELECT status FROM track_requests WHERE id = 'rf-private-request'"
        )
        .await,
        "open"
    );

    let live_mbid = "a0a00000-0000-4000-8000-000000000004";
    observer
        .batch_execute(&format!(
            "INSERT INTO users (id, email, created_at, role) VALUES
               ('rf-bot', 'rf-bot@example.test', 1, 'member');
             INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) VALUES
               ('rf-live-request', 'recording', '{live_mbid}', 'Live track', 1);
             INSERT INTO track_request_supporters VALUES
               ('rf-live-request', 'rf-bot', 1), ('rf-live-request', 'rf-private-member', 2);"
        ))
        .await
        .unwrap();
    let mut live = job("rf-live-request", "recording", live_mbid, Origin::Human);
    live.priority = super::LIVE_PRIORITY;
    live.state = fetching(Some("sj-live-scope"));
    live.due_at = NOW + 60;
    assert!(scoped.insert(&live).await.unwrap());
    assert!(wake(&scoped, "sj-live-scope", NOW).await.unwrap());
    let due = scoped.due(NOW, 16).await.unwrap();
    assert!(due.iter().any(|j| j.request_id == "rf-live-request"));
    let seen = scoped.job_for_request("rf-live-request").await.unwrap();
    assert_eq!(seen.unwrap().priority, super::LIVE_PRIORITY);
    assert!(scoped
        .job_for_request("no-such-request")
        .await
        .unwrap()
        .is_none());
    let mut done = scoped.get("rf-live-request").await.unwrap().unwrap();
    done.state = State::Playable;
    assert!(scoped.save(&done, done.version).await.unwrap());
    let status = "SELECT status FROM track_requests WHERE id = 'rf-live-request'";
    assert_eq!(text(&observer, status).await, "fulfilled");

    let shared = "a0a00000-0000-4000-8000-000000000005";
    observer
        .batch_execute(&format!(
            "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) VALUES
               ('rf-sole', 'recording', '{shared}', 'Sole', 1),
               ('rf-shared', 'recording', 'a0a00000-0000-4000-8000-000000000006', 'Shared', 1);
             INSERT INTO track_request_supporters VALUES
               ('rf-sole', 'rf-bot', 1), ('rf-shared', 'rf-bot', 1), ('rf-shared', 'rf-private-member', 2);"
        ))
        .await
        .unwrap();
    for id in ["rf-sole", "rf-shared"] {
        crate::track_requests::decline_sole_on(&observer, id, NOW as u64)
            .await
            .unwrap();
    }
    let state = |id| format!("SELECT status FROM track_requests WHERE id = '{id}'");
    assert_eq!(text(&observer, &state("rf-sole")).await, "declined");
    assert_eq!(text(&observer, &state("rf-shared")).await, "open");

    use super::fixtures::{deps, isrc_match, REC as FIXTURE_REC};
    use super::{match_live, start_live, LiveMatch, LiveStart};
    let source = deps(isrc_match());
    let LiveMatch::Confirmed(chosen) = match_live(&source, FIXTURE_REC, 0).await.unwrap() else {
        panic!("not confirmed");
    };
    observer
        .batch_execute(&format!(
            "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at)
               VALUES ('rf-live-join', 'recording', '{FIXTURE_REC}', 'Joined', 1);
             INSERT INTO track_request_supporters VALUES
               ('rf-live-join', 'rf-bot', 1), ('rf-live-join', 'rf-private-member', 2);"
        ))
        .await
        .unwrap();
    for _ in 0..3 {
        let started = start_live(
            &source.source,
            &all,
            None,
            "rf-live-join",
            FIXTURE_REC,
            *chosen.clone(),
            NOW,
        );
        assert_eq!(started.await.unwrap(), LiveStart::Started);
    }
    assert_eq!(source.source.started.borrow().len(), 1, "one start in all");
    let joined = all.get("rf-live-join").await.unwrap().unwrap();
    assert_eq!(joined.priority, super::LIVE_PRIORITY);
    assert!(joined.state.source_job_id().is_some());
    assert!(!scoped.due(NOW + 3600, 16).await.unwrap().is_empty());
    owner_requests_pass_older_ones_a_parked_job_blocks(&observer, database).await;
}

async fn owner_requests_pass_older_ones_a_parked_job_blocks(pg: &Client, database: &str) {
    let owner = "rf-queue-owner";
    let mbid = |n: i64| format!("a1a00000-0000-4000-8000-{n:012}");
    let ask = |n: i64| {
        let sql = format!(
            "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) \
               VALUES ('rf-queue-{n:02}', 'recording', '{}', 'Song', {n}); \
             INSERT INTO track_request_supporters VALUES ('rf-queue-{n:02}', '{owner}', {n});",
            mbid(n)
        );
        async move { pg.batch_execute(&sql).await.unwrap() }
    };
    let ids = |range: std::ops::RangeInclusive<i64>| -> Vec<String> {
        range.map(|n| format!("rf-queue-{n:02}")).collect()
    };
    pg.batch_execute(&format!(
        "INSERT INTO users (id, email, created_at, role) \
         VALUES ('{owner}', '{owner}@example.test', 1, 'admin')"
    ))
    .await
    .unwrap();
    let all = PgFulfilmentStore::new(connect_to(database).await);
    let scoped = PgFulfilmentStore::for_owner(connect_to(database).await, owner.to_owned());
    let tick = || async {
        let batch = super::postgres::owner_admissions(pg, owner).await.unwrap();
        assert!(batch.len() <= 16);
        let mut admitted = Vec::new();
        for (id, target) in batch {
            if admit(&scoped, &id, &target.mbid, Origin::Human).await {
                admitted.push(id);
            }
        }
        admitted
    };

    let mut parked = Vec::new();
    for n in 1..=16 {
        let origin = [Origin::AutoPopular, Origin::Human][usize::from(n == 16)];
        let mut job = job(&format!("rf-parked-{n}"), "recording", &mbid(n), origin);
        job.state = State::NeedsReview {
            reasons: vec!["ambiguous".into()],
            candidates: Vec::new(),
        };
        assert!(all.insert(&job).await.unwrap());
        parked.push(job);
        ask(n).await;
    }
    assert!(tick().await.is_empty());

    ask(0).await;
    assert_eq!(tick().await, ids(0..=0), "the oldest request can proceed");
    ask(17).await;
    assert_eq!(tick().await, ids(17..=17), "16 older requests are blocked");
    assert!(tick().await.is_empty());

    for mut job in parked {
        job.state = State::Failed {
            reason: "rejected_in_review".into(),
        };
        assert!(all.save(&job, 0).await.unwrap());
    }
    ask(18).await;
    assert_eq!(tick().await, ids(1..=16), "a finished job frees its target");
    assert_eq!(tick().await, ids(18..=18));
    let live = "SELECT count(*), count(DISTINCT target_mbid) FROM fulfilment_jobs \
                WHERE target_mbid LIKE 'a1a%' AND state = 'queued'";
    let row = pg.query_one(live, &[]).await.unwrap();
    assert_eq!((row.get(0), row.get(1)), (19_i64, 19_i64));
}

#[tokio::test]
async fn member_admission_orders_by_live_requesters_then_age_within_the_budget() {
    let database = "nntune_member_fulfilment_ci";
    let mbid = |n: usize| format!("b0b00000-0000-4000-8000-0000000000{n:02}");
    let mut seed = String::from(
        "INSERT INTO users (id, email, created_at, deleting_at) VALUES \
           ('fs-a', 'fs-a@example.test', 1, NULL), ('fs-b', 'fs-b@example.test', 1, NULL), \
           ('fs-gone', 'fs-gone@example.test', 1, now());",
    );
    let requests = [
        ("a1", "fs-a"),
        ("a2", "fs-a"),
        ("a3", "fs-a"),
        ("b1", "fs-gone fs-b fs-a"),
    ];
    let requests = requests
        .into_iter()
        .chain([("gone", "fs-gone"), ("bq", "fs-b")]);
    for (n, (id, supporters)) in requests.enumerate() {
        seed += &format!(
            "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) \
             VALUES ('{id}', 'recording', '{}', 'Song', {n});",
            mbid(n)
        );
        for (at, user) in supporters.split(' ').enumerate() {
            seed += &format!(
                "INSERT INTO track_request_supporters (request_id, user_id, requested_at) \
                 VALUES ('{id}', '{user}', {at});"
            );
        }
    }
    connect_to(database)
        .await
        .batch_execute(&seed)
        .await
        .unwrap();
    let pg = connect_to(database).await;
    let store = PgFulfilmentStore::new(connect_to(database).await);
    assert!(admit(&store, "bq", &mbid(5), Origin::Human).await);
    let admitted = |max_concurrent, max_jobs_per_hour, now| {
        let budget = super::fair_share::SourceBudget {
            max_concurrent,
            max_jobs_per_hour,
        };
        let pg = &pg;
        async move {
            let picked = super::postgres::member_admissions(pg, budget, now)
                .await
                .unwrap();
            picked.into_iter().map(|(id, _)| id).collect::<Vec<_>>()
        }
    };
    assert_eq!(admitted(8, 600, NOW + 7200).await, ["b1", "a1", "a2", "a3"]);
    assert_eq!(admitted(1, 600, NOW + 7200).await, ["b1"]);
    assert_eq!(admitted(8, 2, NOW + 1).await, ["b1"]);
    assert!(admitted(8, 1, NOW + 1).await.is_empty());
    assert_eq!(admitted(8, 1, NOW + 3600).await, ["b1"]);

    let room = |max_jobs_per_hour, now| {
        let budget = super::fair_share::SourceBudget {
            max_concurrent: 8,
            max_jobs_per_hour,
        };
        store.follow_up_room(budget, now)
    };
    assert_eq!(room(6, NOW + 1).await, Ok(3));
    for n in 10..13 {
        assert!(store
            .queue_follow_up(Recording, &mbid(n), NOW)
            .await
            .unwrap());
    }
    assert_eq!(room(6, NOW + 1).await, Ok(0));
    assert_eq!(room(6, NOW + 3600).await, Ok(3));
    assert_eq!(admitted(8, 6, NOW + 1).await, ["b1", "a1"]);
    assert!(admitted(8, 4, NOW + 1).await.is_empty());
    assert_eq!(admitted(1, 600, NOW + 1).await, ["b1"]);
    follow_ups_of_every_kind_leave_members_half_of_each_hour(&pg, database).await;
    follow_ups_keep_moving_at_a_limit_of_one(&pg, database).await;
    an_early_cron_gives_members_the_hour_and_follow_ups_what_they_leave(&pg, database).await;
}

struct PgTick {
    fakes: super::MemoryDeps,
    store: PgFulfilmentStore<Client>,
}

impl super::FulfilmentDeps for PgTick {
    type Source = super::memory::MemorySource;
    type Store = PgFulfilmentStore<Client>;
    type Mirror = super::memory::MemoryMirror;
    type Ingest = super::memory::FakeIngest;
    fn settings(&self) -> &super::FulfilmentSettings {
        &self.fakes.settings
    }
    fn source(&self) -> &Self::Source {
        &self.fakes.source
    }
    fn store(&self) -> &Self::Store {
        &self.store
    }
    fn mirror(&self) -> &Self::Mirror {
        &self.fakes.mirror
    }
    fn ingest(&self) -> &Self::Ingest {
        &self.fakes.ingest
    }
    async fn delay(&self, _: u64) {}
}

async fn follow_ups_of_every_kind_leave_members_half_of_each_hour(pg: &Client, database: &str) {
    const WEEK: i64 = 7 * 86_400;
    const HOUR: i64 = 3600;
    let waiting = "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) \
           SELECT 'w' || n, 'recording', 'b1b00000-0000-4000-8000-' || lpad(n::text, 12, '0'), \
             'Song', 10 + n FROM generate_series(1, 8) n; \
         INSERT INTO track_request_supporters SELECT 'w' || n, 'fs-a', n FROM generate_series(1, 8) n;";
    pg.batch_execute(waiting).await.unwrap();
    let mut tick = PgTick {
        fakes: super::fixtures::deps(super::fixtures::isrc_match()),
        store: PgFulfilmentStore::new(connect_to(database).await),
    };
    let budget = super::fair_share::SourceBudget {
        max_concurrent: 8,
        max_jobs_per_hour: 12,
    };
    let start = NOW + WEEK;
    let mut hints = tick.fakes.mirror.hints[super::fixtures::REC].clone();
    hints.isrcs.clear();
    for n in 0..12 {
        let mbid = format!("c1c00000-0000-4000-8000-{n:012}");
        tick.fakes.mirror.hints.insert(mbid.clone(), hints.clone());
        assert!(tick
            .store
            .queue_follow_up(Recording, &mbid, start)
            .await
            .unwrap());
    }
    super::run_tick(&tick, start).await.unwrap();
    let parked = "SELECT count(*) FROM fulfilment_jobs WHERE target_mbid LIKE 'c1c%' \
                  AND job->'state'->>'reason' = 'not_on_source' AND due_at <= $1";
    let due = |now: i64| async move {
        let row = pg.query_one(parked, &[&now]).await.unwrap();
        row.get::<_, i64>(0)
    };
    let members = |now| async move {
        let admitted = super::postgres::member_admissions(pg, budget, now).await;
        admitted.unwrap().len()
    };

    let weekly = start + WEEK;
    assert_eq!((due(weekly - 1).await, due(weekly).await), (0, 12));
    for (hour, rechecked, left) in [(0, 6, 6), (1, 6, 0), (2, 0, 0)] {
        let now = weekly + hour * HOUR;
        let queued = tick.store.recheck_follow_ups(budget, now).await;
        assert_eq!(queued, Ok(rechecked));
        assert_eq!(tick.store.recheck_follow_ups(budget, now).await, Ok(0));
        super::run_tick(&tick, now).await.unwrap();
        assert_eq!(due(now).await, left);
        let free = 12 - rechecked as usize;
        assert_eq!(members(now + 300).await, free);
        assert_eq!(members(now + HOUR - 1).await, free);
    }

    let mixed = weekly + WEEK + HOUR;
    assert_eq!(due(mixed).await, 12);
    let room = tick.store.follow_up_room(budget, mixed).await;
    assert_eq!(room, Ok(6));
    for n in 0..6 {
        let fresh = format!("c2c00000-0000-4000-8000-{n:012}");
        assert!(tick
            .store
            .queue_follow_up(Recording, &fresh, mixed)
            .await
            .unwrap());
    }
    for (hour, rechecked, left) in [(0, 0, 12), (1, 6, 6), (2, 6, 0)] {
        let now = mixed + hour * HOUR;
        let queued = tick.store.recheck_follow_ups(budget, now).await;
        assert_eq!(queued, Ok(rechecked));
        super::run_tick(&tick, now).await.unwrap();
        assert_eq!(due(now).await, left);
        assert_eq!(members(now + 300).await, 6);
    }

    let one = super::fair_share::SourceBudget {
        max_jobs_per_hour: 1,
        ..budget
    };
    let idle = mixed + 4 * HOUR;
    let room = || tick.store.follow_up_room(one, idle);
    assert_eq!(room().await, Ok(0));
    let close = "UPDATE track_requests SET status = 'declined', resolved_at = 1 \
                 WHERE status = 'open'";
    pg.batch_execute(close).await.unwrap();
    assert_eq!(room().await, Ok(1));
}

const SIM_HOUR: i64 = 3600;
const NEW: &str = "c3c";
const TRANSIENT: &str = "c4c";
const WEEKLY: &str = "c5c";
const MEMBER: &str = "b3b";

/// Hourly checks and five-minute ticks on a synthetic clock, against one real database.
struct Cron<'a> {
    pg: &'a Client,
    tick: PgTick,
    budget: super::fair_share::SourceBudget,
    start: i64,
    /// Seconds each hour's cron starts late, repeating.
    late: &'static [i64],
    each: usize,
}

impl<'a> Cron<'a> {
    /// `each` new, transient and weekly follow-ups are due at `start`, and nothing else is open or live.
    async fn new(
        pg: &'a Client,
        store: PgFulfilmentStore<Client>,
        max_jobs_per_hour: u32,
        week: i64,
        late: &'static [i64],
        each: usize,
    ) -> Self {
        let start = NOW + week * 7 * 86_400;
        pg.batch_execute(
            "UPDATE track_requests SET status = 'declined', resolved_at = 1 WHERE status = 'open'; \
             UPDATE fulfilment_jobs SET holds_slot = false, \
               job = job || '{\"state\": {\"state\": \"playable\"}}'::jsonb",
        )
        .await
        .unwrap();
        for (kind, reason) in [(TRANSIENT, "source_unavailable"), (WEEKLY, "not_on_source")] {
            for n in 0..each {
                let mut failed =
                    super::follow_up(Recording, &sim_mbid(kind, week, n), start - 86_400);
                failed.state = State::Failed {
                    reason: reason.into(),
                };
                assert!(store.insert(&failed).await.unwrap());
            }
        }
        let mut fakes = super::fixtures::deps(super::fixtures::isrc_match());
        fakes.settings.paid_member_requests = true;
        let budget = super::fair_share::SourceBudget {
            max_concurrent: 8,
            max_jobs_per_hour,
        };
        Self {
            pg,
            tick: PgTick { fakes, store },
            budget,
            start,
            late,
            each,
        }
    }

    fn week(&self) -> i64 {
        (self.start - NOW) / (7 * 86_400)
    }

    async fn ask(&self, prefix: &str, count: usize, user: &str) {
        for n in 0..count {
            let id = format!("{prefix}-{}-{n}", self.week());
            let mbid = sim_mbid(MEMBER, self.week(), n + 1000 * prefix.len());
            let sql = format!(
                "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) \
                   VALUES ('{id}', 'recording', '{mbid}', 'Song', {n}); \
                 INSERT INTO track_request_supporters VALUES ('{id}', '{user}', 1);"
            );
            self.pg.batch_execute(&sql).await.unwrap();
        }
    }

    async fn run_hour(&self, hour: i64, paid: bool) {
        let store = &self.tick.store;
        let late = self.late[usize::try_from(hour).unwrap() % self.late.len()];
        let now = self.start + hour * SIM_HOUR + late;
        let mut room = store.follow_up_room(self.budget, now).await.unwrap();
        for n in 0..self.each {
            for kind in [NEW, TRANSIENT] {
                let mbid = sim_mbid(kind, self.week(), n);
                if room > 0 && store.queue_follow_up(Recording, &mbid, now).await.unwrap() {
                    room -= 1;
                }
            }
        }
        store.recheck_follow_ups(self.budget, now).await.unwrap();
        for now in (0..12).map(|tick| now + tick * 300) {
            if paid {
                let members = super::postgres::member_admissions(self.pg, self.budget, now).await;
                for (id, target) in members.unwrap() {
                    let member = super::Requester::Member;
                    let queued = super::enqueue_request(&self.tick, &id, target, member, now).await;
                    assert_eq!(queued, Ok(super::EnqueueOutcome::Queued));
                }
            }
            super::run_tick(&self.tick, now).await.unwrap();
        }
    }

    /// Jobs of one kind queued in each of the first `hours` hours. No rolling hour may pass the limit.
    async fn queued(&self, hours: i64, kinds: &[&str]) -> Vec<usize> {
        let sql = "SELECT left(target_mbid, 3), created_at FROM fulfilment_jobs \
                   WHERE created_at >= $1 ORDER BY created_at";
        let rows = self.pg.query(sql, &[&self.start]).await.unwrap();
        let jobs: Vec<(String, i64)> = rows.iter().map(|r| (r.get(0), r.get(1))).collect();
        for (_, end) in &jobs {
            let hour = |at: i64| at <= *end && at > end - SIM_HOUR;
            let within = jobs.iter().filter(|(_, at)| hour(*at)).count();
            assert!(within <= self.budget.max_jobs_per_hour as usize, "{within}");
        }
        let mut by_hour = vec![0; usize::try_from(hours).unwrap()];
        for (_, at) in jobs
            .iter()
            .filter(|(kind, _)| kinds.contains(&kind.as_str()))
        {
            by_hour[usize::try_from((at - self.start) / SIM_HOUR).unwrap()] += 1;
        }
        by_hour
    }
}

fn sim_mbid(kind: &str, week: i64, n: usize) -> String {
    format!("{kind}00000-0000-4000-8000-{week:04}{n:08}")
}

const FOLLOW_UPS: [&str; 3] = [NEW, TRANSIENT, WEEKLY];

async fn follow_ups_keep_moving_at_a_limit_of_one(pg: &Client, database: &str) {
    pg.batch_execute(
        "INSERT INTO users (id, email, created_at, role) \
         VALUES ('fs-owner', 'fs-owner@example.test', 1, 'admin')",
    )
    .await
    .unwrap();
    let owner_only = || async {
        PgFulfilmentStore::for_owner(connect_to(database).await, "fs-owner".to_owned())
    };

    // Requests owner-only mode never admits: a member's, a shared one, and one behind a parked job.
    let refused = |cron: &Cron<'_>| {
        let week = cron.week();
        let parked = sim_mbid(MEMBER, week, 1);
        let mut review = job("", "recording", &parked, Origin::AutoPopular);
        review.request_id = format!("auto-popular.recording.{parked}");
        review.state = State::NeedsReview {
            reasons: Vec::new(),
            candidates: Vec::new(),
        };
        let sql = format!(
            "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) VALUES \
               ('shared-{week}', 'recording', '{}', 'Song', 1), \
               ('parked-{week}', 'recording', '{parked}', 'Song', 1); \
             INSERT INTO track_request_supporters VALUES ('shared-{week}', 'fs-owner', 1), \
               ('shared-{week}', 'fs-a', 1), ('parked-{week}', 'fs-owner', 1);",
            sim_mbid(MEMBER, week, 2),
        );
        (review, sql)
    };
    for (week, late, expected) in [
        (20, &[0][..], vec![1; 6]),
        (21, &[2, 0][..], vec![1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0]),
    ] {
        let cron = Cron::new(pg, owner_only().await, 1, week, late, 2).await;
        let (review, sql) = refused(&cron);
        assert!(cron.tick.store.insert(&review).await.unwrap());
        pg.batch_execute(&sql).await.unwrap();
        cron.ask("member", 1, "fs-a").await;
        let hours = i64::try_from(expected.len()).unwrap();
        for hour in 0..hours {
            cron.run_hour(hour, false).await;
        }
        assert_eq!(cron.queued(hours, &FOLLOW_UPS).await, expected);
        for kind in FOLLOW_UPS {
            assert_eq!(cron.queued(hours, &[kind]).await.iter().sum::<usize>(), 2);
        }
    }

    // The owner's own request takes the slot first, then follow-ups go on.
    let cron = Cron::new(pg, owner_only().await, 1, 22, &[0], 1).await;
    cron.ask("own", 1, "fs-owner").await;
    let store = &cron.tick.store;
    let room = |now| store.follow_up_room(cron.budget, now);
    assert_eq!(room(cron.start).await, Ok(0));
    let own = sim_mbid(MEMBER, 22, 3000);
    let mut own = job("own-22-0", "recording", &own, Origin::Human);
    own.created_at = cron.start;
    assert!(store.insert(&own).await.unwrap());
    assert_eq!(room(cron.start + SIM_HOUR - 1).await, Ok(0));
    assert_eq!(room(cron.start + SIM_HOUR).await, Ok(1));

    // With paid members on, every waiting member goes first.
    let all = PgFulfilmentStore::new(connect_to(database).await);
    let cron = Cron::new(pg, all, 1, 23, &[0], 1).await;
    cron.ask("member", 3, "fs-a").await;
    for hour in 0..6 {
        cron.run_hour(hour, true).await;
    }
    assert_eq!(cron.queued(6, &[MEMBER]).await, [1, 1, 1, 0, 0, 0]);
    assert_eq!(cron.queued(6, &FOLLOW_UPS).await, [0, 0, 0, 1, 1, 1]);
}

async fn an_early_cron_gives_members_the_hour_and_follow_ups_what_they_leave(
    pg: &Client,
    database: &str,
) {
    let all = || async { PgFulfilmentStore::new(connect_to(database).await) };

    let cron = Cron::new(pg, all().await, 12, 24, &[0], 6).await;
    cron.ask("member", 100, "fs-a").await;
    for hour in 0..4 {
        cron.run_hour(hour, true).await;
    }
    assert_eq!(cron.queued(4, &FOLLOW_UPS).await, [6, 6, 6, 0]);
    assert_eq!(cron.queued(4, &[MEMBER]).await, [6, 6, 6, 12]);

    // Hour 1 starts 2 s early, so hour 0 still fills the limit and members take the next room.
    let cron = Cron::new(pg, all().await, 12, 25, &[2, 0], 6).await;
    cron.ask("member", 54, "fs-a").await;
    for hour in 0..8 {
        cron.run_hour(hour, true).await;
    }
    let (follow_ups, members) = (
        cron.queued(8, &FOLLOW_UPS).await,
        cron.queued(8, &[MEMBER]).await,
    );
    assert_eq!(members, [6, 12, 12, 12, 12, 0, 0, 0]);
    assert_eq!(follow_ups, [6, 0, 0, 0, 0, 0, 6, 0]);
    for hour in 8..12 {
        cron.run_hour(hour, true).await;
    }
    for kind in FOLLOW_UPS {
        assert_eq!(cron.queued(12, &[kind]).await.iter().sum::<usize>(), 6);
    }
}

#[tokio::test]
async fn a_follow_up_the_source_was_down_for_is_queued_again_a_bounded_number_of_times() {
    let store = PgFulfilmentStore::new(connect().await);
    let mbid = "c0c00000-0000-4000-8000-000000000001";
    let id = super::follow_up(Recording, mbid, NOW).request_id;
    let fail = |reason: &'static str, now| {
        let (store, id) = (&store, &id);
        async move {
            let mut job = store.get(id).await.unwrap().unwrap();
            job.state = State::Failed {
                reason: reason.into(),
            };
            job.updated_at = now;
            assert!(store.save(&job, job.version).await.unwrap());
        }
    };
    assert!(store.queue_follow_up(Recording, mbid, NOW).await.unwrap());
    assert!(!store
        .queue_follow_up(Recording, mbid, NOW + 9_999_999)
        .await
        .unwrap());

    let (mut now, mut retries) = (NOW, 0);
    for reason in ["source_unavailable", "source_throttled"].iter().cycle() {
        fail(reason, now).await;
        let wait = 3600 << retries;
        assert!(!store
            .queue_follow_up(Recording, mbid, now + wait - 1)
            .await
            .unwrap());
        now += wait;
        if !store.queue_follow_up(Recording, mbid, now).await.unwrap() {
            break;
        }
        retries += 1;
        let job = store.get(&id).await.unwrap().unwrap();
        assert_eq!(job.state, State::Queued);
        assert_eq!((job.created_at, job.due_at), (now, now));
    }
    assert_eq!(retries, 7);

    let refused = "c0c00000-0000-4000-8000-000000000002";
    let id = super::follow_up(Recording, refused, NOW).request_id;
    assert!(store
        .queue_follow_up(Recording, refused, NOW)
        .await
        .unwrap());
    let mut job = store.get(&id).await.unwrap().unwrap();
    job.state = State::Failed {
        reason: "source_rejected".into(),
    };
    assert!(store.save(&job, 0).await.unwrap());
    assert!(!store
        .queue_follow_up(Recording, refused, NOW + 9_999_999)
        .await
        .unwrap());

    job.state = State::Failed {
        reason: "source_unavailable".into(),
    };
    assert!(store.save(&job, 1).await.unwrap());
    assert!(admit(&store, "fu-member", refused, Origin::Human).await);
    assert!(!store
        .queue_follow_up(Recording, refused, NOW + 9_999_999)
        .await
        .unwrap());
}

#[tokio::test]
async fn a_live_play_starts_on_a_stream_its_revoked_key_still_held() {
    use crate::private_listening::PrivateListening;
    use crate::private_playback::{browser::ServiceOpen, PrivatePlayback};
    use std::time::{Duration, UNIX_EPOCH};

    let mut client = connect_to("nntune_admission_ci").await;
    let mbid = "0a0a0a0a-0000-4000-8000-0000000000c2";
    let held = |play: &str| {
        format!(
            r#"'t', '{play}', 1, {end}, 1, '{{"play":"{play}","epoch":1,"service_credential":"ntc-old"}}'"#,
            end = NOW + 900
        )
    };
    client
        .batch_execute(&format!(
            "INSERT INTO users (id, email, created_at, role, invite_code_hash) VALUES
               ('rotate-owner', 'rotate-owner@example.test', 1, 'admin', NULL),
               ('rotate-bot', 'rotate-bot@example.test', 1, 'member', 'h-rotate-bot');
             INSERT INTO service_accounts (user_id, created_at, max_concurrent_streams)
               VALUES ('rotate-bot', 1, 2);
             INSERT INTO invite_codes (id, code_hash, used, created_at, issued_by, kind, email,
                 expires_at, redeemed_by, redeemed_at) VALUES
               (712, 'h-rotate-bot', TRUE, 1, 'rotate-owner', 'admin',
                'rotate-bot@example.test', 100, 'rotate-bot', 2);
             INSERT INTO native_rest_credentials (id, user_id, key_prefix, key_hmac,
                 pepper_version, scopes, created_at, expires_at, created_from_ip) VALUES
               ('ntc-old', 'rotate-bot', 'ntk_fixture', 'ntc-old', 1, ARRAY['stream:read'], 1,
                4000000000, '192.0.2.1');
             INSERT INTO playback_leases (user_id, session_id, track_id, play_id, epoch,
                 expires_at, updated_at, browser_receipt)
               VALUES ('rotate-bot', 'guild-1', {});
             INSERT INTO playback_lease_slots (user_id, slot, session_id, track_id, play_id, epoch,
                 expires_at, updated_at, browser_receipt, continuation_deadline)
               VALUES ('rotate-bot', 1, 'guild-2', {}, {end});
             INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at)
               VALUES ('rotate-play', 'recording', '{mbid}', 'Song', 1);
             INSERT INTO track_request_supporters VALUES ('rotate-play', 'rotate-bot', 1);",
            held("private_browser_a"),
            held("private_browser_b"),
            end = NOW + 900,
        ))
        .await
        .unwrap();
    let observer = connect_to("nntune_admission_ci").await;
    let store = PgFulfilmentStore::new(connect_to("nntune_admission_ci").await);
    let mut live = job("rotate-play", "recording", mbid, Origin::Human);
    live.priority = super::LIVE_PRIORITY;
    live.state = fetching(Some("sj-rotate-play"));
    assert!(store.insert(&live).await.unwrap());

    let policy = PrivateListening::parse(
        r#"{"owner_user_id":"rotate-owner","invite_ids":[712],"expires_at":4000000000}"#,
    );
    let service = PrivatePlayback {
        policy: policy.as_ref(),
        grant_secret: b"synthetic live play grant secret 02",
    };
    let mut start = async || {
        let at = || UNIX_EPOCH + Duration::from_secs(u64::try_from(NOW).unwrap());
        service
            .open_live_key(&mut client, "rotate-bot", mbid, "guild-3", at)
            .await
            .unwrap()
    };
    assert!(matches!(
        start().await,
        ServiceOpen::Held {
            max_streams: 2,
            retry_after_secs: 900
        }
    ));
    let revoke = "UPDATE native_rest_credentials SET revoked_at = 2 WHERE id = 'ntc-old'";
    observer.batch_execute(revoke).await.unwrap();
    assert!(
        matches!(start().await, ServiceOpen::Opened(_)),
        "a revoked key's library plays no longer hold the streams"
    );
}

#[tokio::test]
async fn a_published_track_is_admitted_only_to_service_accounts_that_asked_for_it() {
    use super::service_admission::{admit_recording, admit_requesters};
    use super::Admission;
    use crate::private_listening::PrivateListening;

    let client = connect_to("nntune_admission_ci").await;
    let mut writer = connect_to("nntune_admission_ci").await;
    let (owner, bot, plain) = ("adm-owner", "adm-bot", "adm-plain");
    let (mbid, track) = (REC, "a0a00000-0000-4000-8000-0000000000a1");
    client
        .batch_execute(&format!(
            "{schema}
             CREATE TABLE public.catalogue_s3_sources (track_id UUID, source_job_id TEXT,
               accepted_seq BIGINT, object_id UUID);
             INSERT INTO users (id, email, created_at, role, invite_code_hash) VALUES
               ('{owner}', 'adm-owner@example.test', 1, 'admin', NULL),
               ('{bot}', 'adm-bot@example.test', 1, 'member', 'h-bot'),
               ('{plain}', 'adm-plain@example.test', 1, 'member', 'h-plain');
             INSERT INTO service_accounts (user_id, created_at) VALUES ('{bot}', 1);
             INSERT INTO invite_codes (id, code_hash, used, created_at, issued_by, kind, email,
                 expires_at, redeemed_by, redeemed_at) VALUES
               (701, 'h-bot', TRUE, 1, '{owner}', 'admin', 'adm-bot@example.test', 100, '{bot}', 2),
               (702, 'h-plain', TRUE, 1, '{owner}', 'admin', 'adm-plain@example.test', 100, '{plain}', 2);
             INSERT INTO tracks (id, mbid, release_id, title, medium_no, track_no)
               VALUES ('{track}', '{mbid}', gen_random_uuid(), 'Song', 1, 1);
             INSERT INTO catalogue_s3_sources VALUES
               ('{track}', 'ticket-1', 1, 'a0a00000-0000-4000-8000-0000000000b1');
             INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at)
               VALUES ('adm-request', 'recording', '{mbid}', 'Song', 1);
             INSERT INTO track_request_supporters VALUES
               ('adm-request', '{bot}', 1), ('adm-request', '{plain}', 2);",
            schema = include_str!("../private_library_schema.sql"),
        ))
        .await
        .unwrap();
    let policy = |owner: &str, invites: &str| {
        PrivateListening::parse(&format!(
            r#"{{"owner_user_id":"{owner}","invite_ids":{invites},"expires_at":4000000000}}"#
        ))
        .unwrap()
    };
    let ticket = (track, "ticket-1");
    let admissions = "SELECT recipient_id FROM private_library_admissions ORDER BY 1";
    let mut admit = async |policy: Option<&PrivateListening>, who: &str, ticket| {
        let mut tx = writer.transaction().await.unwrap();
        let count = admit_requesters(&mut tx, policy, who, ticket).await;
        tx.commit().await.unwrap();
        count
    };

    let all = policy(owner, "[701, 702]");
    assert_eq!(
        admit(Some(&policy("someone-else", "[701]")), owner, ticket).await,
        0
    );
    assert_eq!(admit(Some(&all), "someone-else", ticket).await, 0);
    assert_eq!(admit(None, owner, ticket).await, 0);
    assert_eq!(admit(Some(&all), owner, (track, "other-ticket")).await, 0);
    assert_eq!(admit(Some(&policy(owner, "[702]")), owner, ticket).await, 0);
    assert_eq!(admit(Some(&all), owner, ticket).await, 1);
    assert_eq!(text(&client, admissions).await, bot);
    assert_eq!(
        admit(Some(&all), owner, ticket).await,
        0,
        "replay changes nothing"
    );

    client
        .batch_execute(
            "DELETE FROM private_library_admissions;
             UPDATE invite_codes SET revoked_at = 3 WHERE id = 701;",
        )
        .await
        .unwrap();
    assert_eq!(
        admit(Some(&all), owner, ticket).await,
        0,
        "a revoked invite admits nothing"
    );
    client
        .batch_execute(
            "UPDATE invite_codes SET revoked_at = NULL WHERE id = 701;
             UPDATE track_requests SET status = 'declined', resolved_at = 3;",
        )
        .await
        .unwrap();
    assert_eq!(
        admit(Some(&all), owner, ticket).await,
        0,
        "a closed request admits nothing"
    );

    let admit_mbid = async |policy: Option<&PrivateListening>, who: &str, mbid: &str| {
        admit_recording(&writer, policy, owner, (who, mbid))
            .await
            .unwrap()
    };
    let none = "0b0b0000-0000-4000-8000-000000000000";
    let published =
        |mbid: &'static str| crate::track_requests::published_recording_on(&client, mbid);
    assert!(published(mbid).await.unwrap() && !published(none).await.unwrap());
    assert_eq!(admit_mbid(None, bot, mbid).await, Admission::Unpublished);
    let other = policy("someone-else", "[701]");
    assert_eq!(
        admit_mbid(Some(&other), bot, mbid).await,
        Admission::Unpublished
    );
    assert_eq!(
        admit_mbid(Some(&all), bot, none).await,
        Admission::Unpublished
    );
    assert_eq!(
        admit_mbid(Some(&all), plain, mbid).await,
        Admission::Unadmittable
    );
    let none_held = "SELECT count(*)::text FROM private_library_admissions";
    assert_eq!(text(&client, none_held).await, "0");
    assert_eq!(admit_mbid(Some(&all), bot, mbid).await, Admission::Admitted);
    assert_eq!(text(&client, admissions).await, bot);
    assert_eq!(
        admit_mbid(Some(&all), bot, &mbid.to_uppercase()).await,
        Admission::Admitted,
        "admitting again is a no-op, whatever the id's case"
    );
    client
        .batch_execute("UPDATE invite_codes SET revoked_at = 3 WHERE id = 701")
        .await
        .unwrap();
    assert_eq!(
        admit_mbid(Some(&all), bot, mbid).await,
        Admission::Unadmittable
    );
}

#[tokio::test]
async fn a_live_play_follows_the_private_listening_cohort_and_its_deadline() {
    use crate::private_listening::PrivateListening;
    use crate::private_playback::{browser::ServiceOpen, PrivatePlayback};
    use std::time::{Duration, UNIX_EPOCH};

    let mut client = connect_to("nntune_admission_ci").await;
    let mbid = "0a0a0a0a-0000-4000-8000-0000000000c1";
    client
        .batch_execute(&format!(
            "INSERT INTO users (id, email, created_at, role, invite_code_hash) VALUES
               ('live-owner', 'live-owner@example.test', 1, 'admin', NULL),
               ('live-bot', 'live-bot@example.test', 1, 'member', 'h-live-bot');
             INSERT INTO service_accounts (user_id, created_at) VALUES ('live-bot', 1);
             INSERT INTO invite_codes (id, code_hash, used, created_at, issued_by, kind, email,
                 expires_at, redeemed_by, redeemed_at) VALUES
               (711, 'h-live-bot', TRUE, 1, 'live-owner', 'admin', 'live-bot@example.test', 100,
                'live-bot', 2);
             INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at)
               VALUES ('live-play', 'recording', '{mbid}', 'Song', 1);
             INSERT INTO track_request_supporters VALUES ('live-play', 'live-bot', 1);"
        ))
        .await
        .unwrap();
    let observer = connect_to("nntune_admission_ci").await;
    let store = PgFulfilmentStore::new(connect_to("nntune_admission_ci").await);
    let mut live = job("live-play", "recording", mbid, Origin::Human);
    live.priority = super::LIVE_PRIORITY;
    live.state = fetching(Some("sj-live-play"));
    assert!(store.insert(&live).await.unwrap());

    let now = u64::try_from(NOW).unwrap();
    let mut end_of_play = async |invites: &str, deadline: u64| {
        let policy = PrivateListening::parse(&format!(
            r#"{{"owner_user_id":"live-owner","invite_ids":{invites},"expires_at":{deadline}}}"#
        ));
        let service = PrivatePlayback {
            policy: policy.as_ref(),
            grant_secret: b"synthetic live play grant secret 01",
        };
        let at = || UNIX_EPOCH + Duration::from_secs(now);
        match service
            .open_live_key(&mut client, "live-bot", mbid, "guild-1", at)
            .await
            .unwrap()
        {
            ServiceOpen::Opened(play) => {
                assert_eq!(play.grant.exp_unix, play.lease.expires_at);
                Some(play.lease.expires_at - now)
            }
            ServiceOpen::Refused => None,
            _ => panic!("expected an opened or a refused live play"),
        }
    };
    let far = now + 86_400;
    let named = end_of_play("[711]", far).await;
    let near_the_deadline = end_of_play("[711]", now + 60).await;
    let after_the_deadline = end_of_play("[711]", now).await;
    let removed_from_the_cohort = end_of_play("[]", far).await;
    let revoke = "UPDATE invite_codes SET revoked_at = 3 WHERE id = 711";
    observer.batch_execute(revoke).await.unwrap();
    let revoked_invite = end_of_play("[711]", far).await;
    assert_eq!(
        [
            named,
            near_the_deadline,
            after_the_deadline,
            removed_from_the_cohort,
            revoked_invite
        ],
        [Some(900), Some(60), None, None, None]
    );
}

#[tokio::test]
async fn a_live_request_is_charged_and_started_only_inside_the_private_listening_cohort() {
    use super::fixtures::{deps, isrc_match, REC as SONG};
    use crate::handlers::tests::live_request_on;
    use crate::private_listening::PrivateListening;
    use crate::worker_entry::{search_store_for_postgres_test, TEST_LIVE_SOURCE};

    let database = "nntune_request_quota_ci";
    let client = connect_to(database).await;
    client
        .batch_execute(&format!(
            "CREATE TABLE IF NOT EXISTS public.catalogue_s3_sources (track_id UUID,
               source_job_id TEXT, accepted_seq BIGINT, object_id UUID);
             INSERT INTO users (id, email, created_at, role, invite_code_hash) VALUES
               ('ask-owner', 'ask-owner@example.test', 1, 'admin', NULL),
               ('ask-bot', 'ask-bot@example.test', 1, 'member', 'h-ask-bot');
             INSERT INTO service_accounts (user_id, created_at) VALUES ('ask-bot', 1);
             INSERT INTO invite_codes (id, code_hash, used, created_at, issued_by, kind, email,
                 expires_at, redeemed_by, redeemed_at) VALUES
               (721, 'h-ask-bot', TRUE, 1, 'ask-owner', 'admin', 'ask-bot@example.test', 100,
                'ask-bot', 2);
             INSERT INTO mb_artist (mbid, name)
               VALUES ('0a0a0a0a-0000-4000-8000-0000000000d1', 'Artist');
             INSERT INTO mb_release (mbid, artist_mbid, title) VALUES
               ('0a0a0a0a-0000-4000-8000-0000000000d2', '0a0a0a0a-0000-4000-8000-0000000000d1',
                'Album');
             INSERT INTO mb_recording (mbid, release_mbid, title)
               VALUES ('{SONG}', '0a0a0a0a-0000-4000-8000-0000000000d2', 'Song');"
        ))
        .await
        .unwrap();
    let source = std::rc::Rc::new(deps(isrc_match()));
    TEST_LIVE_SOURCE.set(Some(source.clone()));
    let connect = move || async move { Ok(connect_to(database).await) };
    let scope = ([1; 16], [2; 16], [3; 16], "synthetic-bucket", [4; 16]);
    let store = search_store_for_postgres_test(connect, scope);

    let now = u64::try_from(NOW).unwrap();
    let ask = async |cohort: Option<(&str, u64)>| {
        let policy = cohort.map(|(invites, deadline)| {
            PrivateListening::parse(&format!(
                r#"{{"owner_user_id":"ask-owner","invite_ids":{invites},"expires_at":{deadline}}}"#
            ))
            .unwrap()
        });
        let response = live_request_on(&store, policy, ("ask-bot", SONG), now).await;
        let said: serde_json::Value = serde_json::from_str(&response.body).unwrap();
        let charged =
            "SELECT count(*)::text FROM track_request_supporters WHERE user_id = 'ask-bot'";
        let charged = text(&client, charged).await;
        let started = source.source.started.borrow_mut().drain(..).count();
        client
            .batch_execute(&format!(
                "DELETE FROM fulfilment_jobs WHERE target_mbid = '{SONG}';
                 DELETE FROM track_requests WHERE target_mbid = '{SONG}';"
            ))
            .await
            .unwrap();
        let status = said["status"].as_str().unwrap_or_default();
        format!(
            "{} {status}, charged {charged}, started {started}",
            response.status
        )
    };
    let far = now + 86_400;
    let unset = ask(None).await;
    let named = ask(Some(("[721]", far))).await;
    let after_the_deadline = ask(Some(("[721]", now))).await;
    let removed_from_the_cohort = ask(Some(("[]", far))).await;
    let revoke = "UPDATE invite_codes SET revoked_at = 3 WHERE id = 721";
    client.batch_execute(revoke).await.unwrap();
    let revoked_invite = ask(Some(("[721]", far))).await;
    TEST_LIVE_SOURCE.set(None);

    let live = "200 live, charged 1, started 1";
    let refused = "200 not_available, charged 0, started 0";
    assert_eq!(
        [
            unset,
            named,
            after_the_deadline,
            removed_from_the_cohort,
            revoked_invite
        ],
        [live, live, refused, refused, refused]
    );
}

#[tokio::test]
async fn a_release_follow_up_can_repair_a_playable_job_and_recheck_the_same_edition() {
    let store = PgFulfilmentStore::new(connect().await);
    let mbid = "a0a00000-0000-4000-8000-000000000ecd";
    let mut old = job("old-release", "release", mbid, Origin::Human);
    old.state = State::Playable;
    assert!(store.insert(&old).await.unwrap());
    let id = format!("follow-up.release.{mbid}");
    let targets = [mbid];
    let reasons = || store.follow_up_reasons(Release, &targets);
    assert!(reasons().await.unwrap().is_empty());
    let mut repair = job(&id, "release", mbid, Origin::AutoPopular);
    assert!(store.insert(&repair).await.unwrap());
    assert!(!store.insert(&repair).await.unwrap());
    assert!(!store.queue_follow_up(Release, mbid, NOW).await.unwrap());
    assert_eq!(
        reasons().await.unwrap()[mbid].as_deref(),
        Some("fetch_pending")
    );
    let week = 7 * 86400;
    repair.state = State::Failed {
        reason: "not_on_source".into(),
    };
    repair.due_at = NOW + week;
    assert!(store.save(&repair, 0).await.unwrap());
    assert_eq!(
        reasons().await.unwrap()[mbid].as_deref(),
        Some("not_on_source")
    );
    let budget = super::fair_share::SourceBudget {
        max_jobs_per_hour: 12,
        max_concurrent: 1,
    };
    assert_eq!(
        store.recheck_follow_ups(budget, NOW + week - 1).await,
        Ok(0)
    );
    assert_eq!(store.recheck_follow_ups(budget, NOW + week).await, Ok(1));
    let requeued = store.get(&id).await.unwrap().unwrap();
    assert_eq!(requeued.state, State::Queued);
    assert_eq!(requeued.target, old.target);
    assert_eq!(store.follow_up_room(budget, NOW + week).await, Ok(5));
    assert_eq!(store.get("old-release").await.unwrap(), Some(old));
}

/// What the member list says of a gap: nothing is known of it, or the stage of its follow-up.
async fn stage(pg: &Client, kind: super::TargetKind, mbid: &str) -> Option<Option<String>> {
    let jobs = super::follow_up_jobs(pg, kind, &[mbid]).await.unwrap();
    jobs.into_values().next().map(|job| job.1)
}

#[tokio::test]
async fn a_follow_up_is_promised_only_while_it_runs_or_will_be_tried_again() {
    let pg = connect().await;
    let store = PgFulfilmentStore::new(connect().await);
    let queued = Some(Some("queued".to_owned()));
    for (kind, mbid) in [
        (Release, "a0a00000-0000-4000-8000-000000000ed1"),
        (Recording, "a0a00000-0000-4000-8000-000000000ed2"),
    ] {
        let fail = |reason: &'static str, now| {
            let (store, id) = (&store, super::follow_up(kind, mbid, NOW).request_id);
            async move {
                let mut job = store.get(&id).await.unwrap().unwrap();
                (job.state, job.updated_at) = (
                    State::Failed {
                        reason: reason.into(),
                    },
                    now,
                );
                job.due_at = now + 7 * 86_400;
                let version = job.version;
                assert!(store.save(&job, version).await.unwrap());
            }
        };
        assert_eq!(stage(&pg, kind, mbid).await, None);
        assert!(store.queue_follow_up(kind, mbid, NOW).await.unwrap());
        assert_eq!(stage(&pg, kind, mbid).await, queued);

        let mut now = NOW;
        for retries in 0..7 {
            fail("source_unavailable", now).await;
            assert_eq!(stage(&pg, kind, mbid).await, queued, "{retries}");
            now += 3600 << retries;
            assert!(store.queue_follow_up(kind, mbid, now).await.unwrap());
        }
        for reason in [
            "source_unavailable",
            "not_on_source",
            "album_tracklist_mismatch",
        ] {
            fail(reason, now).await;
            assert_eq!(stage(&pg, kind, mbid).await, Some(None), "{reason}");
        }

        let mut job = store
            .get(&super::follow_up(kind, mbid, NOW).request_id)
            .await;
        let job = job.as_mut().unwrap().as_mut().unwrap();
        job.state = fetching(Some("source-job"));
        assert!(store.save(job, job.version).await.unwrap());
        assert_eq!(stage(&pg, kind, mbid).await, Some(Some("fetching".into())));
        job.version += 1;
        job.state = State::Playable;
        assert!(store.save(job, job.version).await.unwrap());
        assert_eq!(stage(&pg, kind, mbid).await, Some(None));
    }

    // Nothing tries a member's own failed job again, so it is no promise either.
    let song = "a0a00000-0000-4000-8000-000000000ed3";
    let mut own = job("stage-own", "recording", song, Origin::Human);
    own.state = State::Failed {
        reason: "source_unavailable".into(),
    };
    assert!(store.insert(&own).await.unwrap());
    assert_eq!(stage(&pg, Recording, song).await, Some(None));
}

#[tokio::test]
async fn the_member_list_keeps_a_link_that_plays_for_an_edition_the_mirror_has_no_tracks_of() {
    use crate::handlers::tests::track_requests_http::{listed_on, RELEASE, SONG_A, SONG_B};
    let group = "7a1c0e1e-0000-4000-8000-0000000000e0";
    let sibling = "7a1c0e1e-0000-4000-8000-0000000000e1";
    let pg = connect().await;
    pg.batch_execute(&format!(
        "INSERT INTO mb_release_group (mbid, name) VALUES ('{group}', 'Fixture');
         INSERT INTO mb_release (mbid, title, year, release_group_mbid) VALUES
           ('{RELEASE}', 'Fixture', 2020, '{group}'), ('{sibling}', 'Fixture', 2000, '{group}');
         INSERT INTO mb_recording (mbid, title) VALUES ('{SONG_A}', 'A'), ('{SONG_B}', 'B');
         INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
           VALUES ('{sibling}', '{SONG_B}', 1, 1);"
    ))
    .await
    .unwrap();
    // What the row's link opens: the edition shown, its playable songs and the editions that play.
    let opened = async |pg: &Client, song: &str, release: &str| {
        let mut copies = crate::catalogue::Playable::default();
        let audio = crate::catalogue::Audio {
            release: Some(release.into()),
            track_id: None,
        };
        copies.add(song.into(), audio);
        let kind = crate::catalogue_detail::Kind::ReleaseGroup;
        let page = crate::catalogue_detail::read(pg, kind, RELEASE, None).await;
        let page = page.unwrap().unwrap().render(
            &copies,
            &Default::default(),
            true,
            &Default::default(),
            &Default::default(),
        );
        let ids = |list: &str, key: &str| -> Vec<String> {
            let rows = page[list].as_array().unwrap().iter();
            rows.map(|row| row[key].as_str().unwrap().into()).collect()
        };
        (
            page["album"]["release_mbid"].as_str().unwrap().to_owned(),
            ids("tracks", "mbid"),
            ids("versions", "release_mbid"),
        )
    };
    let page = |shown: &str, songs: &[&str], versions: &[&str]| {
        let owned = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        (shown.to_owned(), owned(songs), owned(versions))
    };
    assert_eq!(
        opened(&pg, SONG_B, sibling).await,
        page(sibling, &[SONG_B], &[sibling])
    );
    let mut pg = pg;
    for copies in [&[(SONG_B, sibling)][..], &[]] {
        let (back, progress, playable) = listed_on(pg, copies).await;
        assert_eq!((progress.as_str(), playable), ("incomplete", Some(true)));
        pg = back;
    }
    pg.batch_execute(&format!(
        "INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
           VALUES ('{RELEASE}', '{SONG_A}', 1, 1);"
    ))
    .await
    .unwrap();
    assert_eq!(
        opened(&pg, SONG_A, RELEASE).await,
        page(RELEASE, &[SONG_A], &[RELEASE])
    );
    assert_eq!(
        opened(&pg, SONG_B, sibling).await,
        page(RELEASE, &[], &[sibling, RELEASE])
    );
    for (copies, expected) in [
        (&[(SONG_A, RELEASE)][..], ("ready", None)),
        (&[(SONG_B, sibling)], ("incomplete", Some(true))),
        (&[], ("incomplete", Some(false))),
    ] {
        let (back, progress, playable) = listed_on(pg, copies).await;
        assert_eq!((progress.as_str(), playable), expected, "{copies:?}");
        pg = back;
    }
}

#[tokio::test]
async fn the_member_list_can_look_up_an_edition_by_release_without_losing_its_siblings() {
    let pg = connect().await;
    let group = "a0a00000-0000-4000-8000-000000000ec0";
    let first = "a0a00000-0000-4000-8000-000000000ec1";
    let later = "a0a00000-0000-4000-8000-000000000ec2";
    let song = "a0a00000-0000-4000-8000-000000000ec3";
    pg.batch_execute(&format!(
        "INSERT INTO mb_release_group (mbid, name) VALUES ('{group}', 'Fixture');
         INSERT INTO mb_release (mbid, title, year, release_group_mbid) VALUES
           ('{first}', 'Fixture', 2000, '{group}'), ('{later}', 'Fixture', 2020, '{group}');
         INSERT INTO mb_recording (mbid, title) VALUES ('{song}', 'Song');
         INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES
           ('{first}', '{song}', 1, 1), ('{later}', '{song}', 1, 1);"
    ))
    .await
    .unwrap();
    let mut copies = crate::catalogue::Playable::default();
    copies.add(
        song.into(),
        crate::catalogue::Audio {
            release: Some(first.into()),
            track_id: None,
        },
    );
    let pages = crate::catalogue_detail::group_editions(&pg, &[later])
        .await
        .unwrap();
    assert_eq!(pages.len(), 1);
    let mut page = pages.into_iter().next().unwrap();
    page.requested = Some(later.into());
    assert_eq!(page.shown_playable(&copies), (Some(later.into()), false));
    let pages = crate::catalogue_detail::group_editions(&pg, &[group])
        .await
        .unwrap();
    assert_eq!(
        pages[0].clone().shown_playable(&copies),
        (Some(first.into()), true)
    );
}
