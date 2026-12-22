use serde_json::json;
use tokio_postgres::{config::Host, Client, Config, NoTls};

use super::fixtures::REL;
use super::{FulfilmentJob, FulfilmentStore, Origin, PgFulfilmentStore, State};

const NOW: i64 = 1_796_212_800;
const REC: &str = "abcdef12-3456-4789-8abc-def123456789";

pub(super) async fn connect() -> Client {
    connect_to("nntune_fulfilment_ci").await
}

pub(super) async fn connect_to(database: &str) -> Client {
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

pub(super) fn job(id: &str, kind: &str, mbid: &str, origin: Origin) -> FulfilmentJob {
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
    let follow_up = super::follow_up("a0a00000-0000-4000-8000-0000000000f1", NOW);
    assert!(all.insert(&follow_up).await.unwrap());
    let due = scoped.due(NOW, 16).await.unwrap();
    assert_eq!(due.len(), 2);
    assert_eq!(due[1].request_id, follow_up.request_id);
    let ahead = (
        scoped.jobs_waiting_above(follow_up.priority).await.unwrap(),
        all.jobs_waiting_above(follow_up.priority).await.unwrap(),
    );
    assert_eq!(ahead, (1, 2));
    let retry = |actor, version| {
        super::retry_owner_request(&observer, actor, &only.request_id, version, NOW as u64)
    };
    let mut stopped = only.clone();
    for (version, reason, can_retry) in [
        (0, "ingest_overdue", false),
        (1, "source_job_failed", true),
        (3, "fulfilment_invalid_flac", true),
        (5, "fulfilment_unreadable_tags", true),
    ] {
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

    use super::fixtures::{confirmed_match, deps, REC as FIXTURE_REC};
    use super::{match_live, start_live, LiveMatch, LiveStart};
    let source = deps(confirmed_match());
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
    creek_releases(database, true).await;
    creek_releases("nntune_manual_album_ci", false).await;
    assert_eq!(admitted(8, 1, NOW + 3600).await, ["b1"]);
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
    client
        .batch_execute("UPDATE track_request_supporters SET release_mbid = gen_random_uuid()::text")
        .await
        .unwrap();
    assert_eq!(admit(Some(&all), owner, ticket).await, 0);
    client
        .batch_execute("UPDATE track_request_supporters SET release_mbid = (SELECT release_id::text FROM tracks WHERE title = 'Song')")
        .await
        .unwrap();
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

/// The owner's Reopen outlives every sweep and tick once the audio is here,
/// and never costs a supporter a second notice. A reopen with no audio yet
/// only puts the request back in line.
#[tokio::test]
async fn a_reopened_delivery_stays_open_until_the_owner_resolves_it() {
    use crate::track_requests::{
        admin_queue_on, admin_set_status_on, member_job_states_on, member_requests_on,
        member_stage, member_sweep_on, sweep_fulfilled_on,
        RequestStatus::{self, Declined, Fulfilled, Open},
        StatusOutcome,
    };
    let database = "nntune_reopen_ci";
    let mbid = |n: u8| format!("c0c0c0c0-0000-4000-8000-0000000003{n:02}");
    let mut pg = connect_to(database).await;
    pg.batch_execute(&format!(
        "INSERT INTO users (id, email, created_at, role) VALUES
           ('ro-admin', 'ro-admin@example.test', 1, 'admin'),
           ('ro-a', 'ro-a@example.test', 1, 'member');
         INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) VALUES
           ('ro-job', 'recording', '{}', 'Fetched', 1), ('ro-shared', 'recording', '{}', 'Shared', 1),
           ('ro-undo', 'recording', '{}', 'Undone', 1), ('ro-back', 'recording', '{}', 'Back', 1);
         INSERT INTO track_request_supporters (request_id, user_id, requested_at)
           SELECT id, 'ro-a', 1 FROM track_requests;
         INSERT INTO library (idempotency_key, job_id, user_id, release_mbid, recording_mbids)
           VALUES ('ro-shared', 'ro-shared', NULL, NULL, ARRAY['{}']);",
        mbid(1),
        mbid(2),
        mbid(3),
        mbid(4),
        mbid(2),
    ))
    .await
    .unwrap();
    let store = PgFulfilmentStore::new(connect_to(database).await);
    let observer = connect_to(database).await;
    let statuses = async || {
        let sql = "SELECT string_agg(id || ':' || status, ',' ORDER BY id) FROM track_requests";
        text(&observer, sql).await
    };
    let notices = async || {
        let sql = "SELECT COALESCE(string_agg(request_id || ':' || created_at, ',' \
                   ORDER BY request_id), '') FROM track_request_notices";
        text(&observer, sql).await
    };
    let deliver = async |id: &str, at: i64| {
        let rewind =
            "UPDATE fulfilment_jobs SET job = job || '{\"state\": {\"state\": \"queued\"}}' \
                      WHERE request_id = $1";
        observer.execute(rewind, &[&id]).await.unwrap();
        let mut job = store.get(id).await.unwrap().unwrap();
        (job.state, job.updated_at) = (State::Playable, at);
        assert!(store.save(&job, job.version).await.unwrap());
    };
    let set = async |pg: &mut Client, id: &str, from: RequestStatus, to: RequestStatus| {
        let sql = "SELECT revision FROM track_requests WHERE id = $1";
        let revision: i64 = observer.query_one(sql, &[&id]).await.unwrap().get(0);
        let (revision, ip) = (u64::try_from(revision).unwrap(), "198.51.100.9");
        let set = admin_set_status_on(pg, "ro-admin", id, from, revision, to, ip, 50).await;
        assert_eq!(set.unwrap(), StatusOutcome::Applied { previous: from });
    };

    // One request is delivered by its job, one by a shared library row.
    assert!(admit(&store, "ro-job", &mbid(1), Origin::Human).await);
    deliver("ro-job", 10).await;
    admin_queue_on(&mut pg, "ro-admin", 20).await.unwrap();
    for id in ["ro-job", "ro-shared"] {
        set(&mut pg, id, Fulfilled, Open).await;
    }
    // Two are resolved by hand and put back before any audio arrives.
    set(&mut pg, "ro-undo", Open, Fulfilled).await;
    set(&mut pg, "ro-undo", Fulfilled, Open).await;
    set(&mut pg, "ro-back", Open, Declined).await;
    set(&mut pg, "ro-back", Declined, Open).await;

    let all_open = "ro-back:open,ro-job:open,ro-shared:open,ro-undo:open";
    let queue = admin_queue_on(&mut pg, "ro-admin", 60).await.unwrap();
    assert!(queue
        .unwrap()
        .iter()
        .all(|row| row.request.status == "open"));
    assert!(member_sweep_on(&mut pg, "ro-a", 61).await.unwrap());
    assert_eq!(sweep_fulfilled_on(&pg, 62, None).await.unwrap(), 0);
    deliver("ro-job", 63).await;
    assert_eq!(statuses().await, all_open);
    assert_eq!(notices().await, "ro-job:10");
    // The member's list reads the same two queries as GET /v1/me/track-requests.
    let stage = async |id: &str| {
        let rows = member_requests_on(&observer, "ro-a").await.unwrap();
        let jobs = member_job_states_on(&observer, "ro-a").await.unwrap();
        let row = rows.iter().find(|row| row.id == id).unwrap();
        member_stage(&row.status, jobs.get(id).map(String::as_str))
    };
    assert_eq!(stage("ro-job").await, "queued");

    // The source fetches only what still lacks audio, then delivers it as usual.
    let budget = super::fair_share::SourceBudget::from_vars(|_| Some("8".into()));
    let mut waiting = super::postgres::member_admissions(&pg, budget, 70)
        .await
        .unwrap();
    waiting.sort_by(|a, b| a.0.cmp(&b.0));
    let waiting: Vec<_> = waiting.into_iter().map(|(id, _)| id).collect();
    assert_eq!(waiting, ["ro-back", "ro-undo"]);
    for (id, n) in [("ro-undo", 3), ("ro-back", 4)] {
        assert!(admit(&store, id, &mbid(n), Origin::Human).await);
        deliver(id, 80).await;
    }
    assert_eq!(
        statuses().await,
        "ro-back:fulfilled,ro-job:open,ro-shared:open,ro-undo:fulfilled"
    );

    // Only the owner resolves a reopened delivery, and nobody is told twice.
    set(&mut pg, "ro-job", Open, Fulfilled).await;
    set(&mut pg, "ro-shared", Open, Fulfilled).await;
    admin_queue_on(&mut pg, "ro-admin", 90).await.unwrap();
    assert!(!statuses().await.contains("open"));
    assert_eq!(stage("ro-job").await, "ready");
    assert_eq!(notices().await, "ro-back:80,ro-job:10,ro-undo:80");

    // A held wrong edition is asked about again only while one of its requests
    // waits. Feed and follow-up work keeps its own weekly recheck.
    let ids = ["ro-held", "ro-absent", "ro-running", "ro-follow"];
    for (id, n) in ids.into_iter().zip([5, 6, 7, 9]) {
        let sql = "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) \
                   VALUES ($1, 'recording', $2, 'Held', 1)";
        observer.execute(sql, &[&id, &mbid(n)]).await.unwrap();
        let sql = "INSERT INTO track_request_supporters VALUES ($1, 'ro-a', 1)";
        observer.execute(sql, &[&id]).await.unwrap();
    }
    let feed = format!("auto-popular.recording.{}", mbid(8));
    assert!(admit(&store, &feed, &mbid(8), Origin::AutoPopular).await);
    let follow_up = super::follow_up(&mbid(9), NOW).request_id;
    assert!(admit(&store, &follow_up, &mbid(9), Origin::AutoPopular).await);
    for (id, n) in ids.into_iter().zip([5, 6, 7, 9]) {
        assert!(admit(&store, id, &mbid(n), Origin::Human).await);
    }
    let hold = async |id: &str, reason: &str| {
        let mut job = store.get(id).await.unwrap().unwrap();
        (job.state, job.due_at) = (
            State::Failed {
                reason: reason.into(),
            },
            100,
        );
        assert!(store.save(&job, job.version).await.unwrap());
    };
    let due = async || {
        let jobs = store.due(100, 16).await.unwrap();
        let mut ids: Vec<_> = jobs.into_iter().map(|job| job.request_id).collect();
        ids.sort();
        ids.join(",")
    };
    hold("ro-held", "album_tracklist_mismatch").await;
    for id in ["ro-absent", feed.as_str(), follow_up.as_str()] {
        hold(id, "not_on_source").await;
    }
    let others = format!("{feed},{follow_up}");
    assert_eq!(due().await, format!("{others},ro-absent,ro-held"));
    for id in ["ro-held", "ro-absent", "ro-follow"] {
        set(&mut pg, id, Open, Declined).await;
    }
    assert_eq!(due().await, others);

    // A request made while a declined one's job still runs joins that job,
    // keeps it asked about while held, and alone is told when it arrives.
    set(&mut pg, "ro-running", Open, Declined).await;
    let again = format!(
        "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) \
         VALUES ('ro-again', 'recording', '{}', 'Again', 2); \
         INSERT INTO track_request_supporters VALUES ('ro-again', 'ro-a', 2)",
        mbid(7)
    );
    observer.batch_execute(&again).await.unwrap();
    assert!(admit(&store, "ro-again", &mbid(7), Origin::Human).await);
    hold("ro-running", "not_on_source").await;
    assert_eq!(due().await, format!("{others},ro-running"));
    deliver("ro-running", 110).await;
    let held = vec!["ro-again", "ro-held", "ro-running"];
    let sql = "SELECT string_agg(id || ':' || status, ',' ORDER BY id) FROM track_requests \
               WHERE id = ANY($1)";
    let got: String = observer.query_one(sql, &[&held]).await.unwrap().get(0);
    assert_eq!(
        got,
        "ro-again:fulfilled,ro-held:declined,ro-running:declined"
    );
    let told = "ro-again:110,ro-back:80,ro-job:10,ro-undo:80";
    assert_eq!(notices().await, told);

    // Reopening puts a held job back in the weekly recheck at once.
    set(&mut pg, "ro-held", Declined, Open).await;
    assert_eq!(due().await, format!("{others},ro-held"));
}

/// The store, with the catalogue and mirror as the tick reads them.
struct Settling {
    store: PgFulfilmentStore<Client>,
    source: super::memory::MemorySource,
    mirror: super::memory::MemoryMirror,
    ingest: super::memory::FakeIngest,
    settings: super::FulfilmentSettings,
}

impl super::FulfilmentDeps for Settling {
    type Source = super::memory::MemorySource;
    type Store = PgFulfilmentStore<Client>;
    type Mirror = super::memory::MemoryMirror;
    type Ingest = super::memory::FakeIngest;
    fn settings(&self) -> &super::FulfilmentSettings {
        &self.settings
    }
    fn source(&self) -> &Self::Source {
        &self.source
    }
    fn store(&self) -> &Self::Store {
        &self.store
    }
    fn mirror(&self) -> &Self::Mirror {
        &self.mirror
    }
    fn ingest(&self) -> &Self::Ingest {
        &self.ingest
    }
    async fn delay(&self, _: u64) {}
}

#[tokio::test]
async fn a_held_request_finishes_from_the_catalogue_once_and_only_while_it_waits() {
    use super::settle::settle_held;
    let observer = connect().await;
    let release = "5e770000-0000-4000-8000-000000000100";
    let rec = |n: u32| format!("5e770000-0000-4000-8000-0000000001{n:02}");
    // Request, supporter, state, request status, resolved by.
    let review = || State::NeedsReview {
        reasons: vec!["title_only".into()],
        candidates: Vec::new(),
    };
    let failed = || State::Failed {
        reason: "source_job_failed".into(),
    };
    let rows = [
        ("st-held", "st-a", review(), "open", "NULL"),
        ("st-failed", "st-a", failed(), "open", "NULL"),
        ("st-own", "st-owner", review(), "open", "NULL"),
        ("st-stale", "st-a", review(), "open", "NULL"),
        ("st-reopened", "st-a", review(), "open", "'st-owner'"),
        ("st-declined", "st-a", failed(), "declined", "'st-owner'"),
        ("st-unsupported", "st-gone", review(), "open", "NULL"),
        ("st-queued", "st-a", State::Queued, "open", "NULL"),
        ("st-other", "st-a", review(), "open", "NULL"),
    ];
    observer
        .batch_execute(
            "INSERT INTO users (id, email, created_at, role, deleting_at) VALUES \
               ('st-owner', 'st-owner@example.test', 1, 'admin', NULL), \
               ('st-a', 'st-a@example.test', 1, 'member', NULL), \
               ('st-gone', 'st-gone@example.test', 1, 'member', now())",
        )
        .await
        .unwrap();
    let store = PgFulfilmentStore::new(connect().await);
    for (n, (id, supporter, state, status, resolved_by)) in (1..).zip(rows) {
        let resolved_at = if status == "open" { "NULL" } else { "2" };
        let seed = format!(
            "INSERT INTO track_requests (id, target_kind, target_mbid, title, status, created_at, \
               resolved_at, resolved_by) VALUES ('{id}', 'recording', '{}', 'Song', '{status}', 1, \
               {resolved_at}, {resolved_by}); \
             INSERT INTO track_request_supporters VALUES ('{id}', '{supporter}', 1)",
            rec(n)
        );
        observer.batch_execute(&seed).await.unwrap();
        let mut held = job(id, "recording", &rec(n), Origin::Human);
        // Nothing here is due to another test's tick.
        (held.state, held.due_at) = (state, NOW + 10 * 365 * 86_400);
        assert!(store.insert(&held).await.unwrap());
    }
    let mine = |jobs: Vec<FulfilmentJob>| {
        let ids = jobs.into_iter().map(|j| j.request_id);
        ids.filter(|id| id.starts_with("st-")).collect::<Vec<_>>()
    };
    let held = mine(store.held(10_000).await.unwrap());
    assert_eq!(
        held,
        ["st-failed", "st-held", "st-other", "st-own", "st-stale"]
    );
    let owner_only = PgFulfilmentStore::for_owner(connect().await, "st-owner".into());
    assert_eq!(mine(owner_only.held(10_000).await.unwrap()), ["st-own"]);

    // A finished walk puts its job behind the others without a new version;
    // a mark at a version another writer has moved past is dropped.
    let walk = |id: &str, version, at| FulfilmentJob {
        version,
        settle: Some(super::Settle { at, after: None }),
        ..job(id, "recording", REC, Origin::Human)
    };
    let marks = [walk("st-failed", 0, NOW + 1), walk("st-held", 7, NOW + 1)];
    store.walked(&marks).await.unwrap();
    assert_eq!(
        mine(store.held(10_000).await.unwrap()),
        ["st-held", "st-other", "st-own", "st-stale", "st-failed"]
    );
    let marked =
        "SELECT string_agg(request_id || ':' || version || ':' || (job->'settle')::text, ',') \
                  FROM fulfilment_jobs WHERE request_id LIKE 'st-%' AND job ? 'settle'";
    let marked = text(&observer, marked).await;
    assert_eq!(marked, format!("st-failed:0:{{\"at\": {}}}", NOW + 1));

    // The release lists every recording but `st-other`'s, and plays each.
    let tracks: Vec<_> = (1..=8)
        .map(|n| nntune_music_source::MbListedTrack {
            medium_no: 1,
            track_no: n,
            recording_mbid: rec(n),
            title: "Song".into(),
            printed: None,
            length_ms: None,
        })
        .collect();
    let positions = tracks
        .iter()
        .map(|t| ((1, t.track_no), t.recording_mbid.clone()));
    let mut deps = Settling {
        store,
        source: Default::default(),
        mirror: Default::default(),
        ingest: Default::default(),
        settings: Default::default(),
    };
    deps.ingest.catalogue = vec![super::memory::Playing {
        release: release.into(),
        positions: positions.collect(),
    }];
    deps.mirror.tracklist = Some(nntune_music_source::MbTracklist {
        release_mbid: release.into(),
        artist: "Artist".into(),
        tracks,
        elsewhere: Some(Vec::new()),
    });

    // Another writer changes `st-stale` while the settle waits for it.
    let writer = connect().await;
    let lock = "BEGIN; SELECT 1 FROM fulfilment_jobs WHERE request_id = 'st-stale' FOR UPDATE";
    writer.batch_execute(lock).await.unwrap();
    let change = async {
        await_blocked(&writer).await;
        let bump = "UPDATE fulfilment_jobs SET job = job || jsonb_build_object('version', \
                    (job->>'version')::bigint + 1) WHERE request_id = 'st-stale'; COMMIT";
        writer.batch_execute(bump).await.unwrap();
    };
    let (settled, ()) = tokio::join!(settle_held(&deps, NOW), change);
    assert_eq!(settled.unwrap(), (3, 1));

    let read = async || {
        let sql = "SELECT string_agg(r.id || ':' || r.status || ':' || j.state || ':' || \
                     (SELECT count(*) FROM track_request_notices n WHERE n.request_id = r.id), \
                     ',' ORDER BY r.id) \
                   FROM track_requests r JOIN fulfilment_jobs j ON j.request_id = r.id \
                   WHERE r.id LIKE 'st-%'";
        text(&observer, sql).await
    };
    let expect = |stale: &str| {
        format!(
            "st-declined:declined:failed:0,st-failed:fulfilled:playable:1,\
             st-held:fulfilled:playable:1,st-other:open:needs_review:0,\
             st-own:fulfilled:playable:1,st-queued:open:queued:0,st-reopened:open:needs_review:0,\
             {stale},st-unsupported:open:needs_review:0"
        )
    };
    assert_eq!(read().await, expect("st-stale:open:needs_review:0"));

    // Still held and still covered, the changed job settles on the next tick;
    // after that nothing repeats.
    assert_eq!(settle_held(&deps, NOW + 1).await.unwrap(), (1, 0));
    assert_eq!(settle_held(&deps, NOW + 2).await.unwrap(), (0, 0));
    assert_eq!(read().await, expect("st-stale:fulfilled:playable:1"));
    let told = "SELECT string_agg(request_id || ':' || user_id, ',' ORDER BY request_id) \
                FROM track_request_notices WHERE request_id LIKE 'st-%'";
    let told = text(&observer, told).await;
    assert_eq!(
        told,
        "st-failed:st-a,st-held:st-a,st-own:st-owner,st-stale:st-a"
    );
    let marked = "SELECT count(*)::text FROM fulfilment_jobs \
                  WHERE request_id LIKE 'st-%' AND job ? 'settle'";
    assert_eq!(
        text(&observer, marked).await,
        "0",
        "a settled job keeps no mark"
    );

    catalogue_answers_each_walk(&observer, &rec).await;
}

/// The catalogue's own answer to a tick: for each held target, the releases
/// where a released track of the owner's plays it, in id order after the
/// release its walk passed, and the tickets of one release.
async fn catalogue_answers_each_walk(observer: &Client, rec: &dyn Fn(u32) -> String) {
    use super::published::{playing, tickets};
    use super::{Target, TargetKind};

    let (environment, library) = (
        "5e770000-0000-4000-8000-0000000000e1",
        "5e770000-0000-4000-8000-0000000000e2",
    );
    let release = |n: u32| format!("5e770000-0000-4000-8000-0000000002{n:02}");
    // Release, position, recording, owner, library, accepted: A, B and C are
    // the owner's; D waits unreleased, E is in another library, F is
    // another account's. G to J are the owner's but no longer whole objects.
    let (x, y) = (rec(1), rec(2));
    let other = "5e770000-0000-4000-8000-0000000000e3";
    let rows = [
        (1, 1, &x, "st-owner", library, 1),
        (2, 1, &x, "st-owner", library, 2),
        (3, 1, &x, "st-owner", library, 3),
        (3, 2, &y, "st-owner", library, 4),
        (4, 1, &x, "st-owner", library, -5),
        (5, 1, &x, "st-owner", other, 6),
        (6, 1, &x, "st-a", library, 7),
        (7, 1, &x, "st-owner", library, 8),
        (8, 1, &x, "st-owner", library, 9),
        (9, 1, &x, "st-owner", library, 10),
        (10, 1, &x, "st-owner", library, 11),
    ];
    let mut seed = "SET session_replication_role = replica;
        CREATE TABLE IF NOT EXISTS public.catalogue_s3_sources (track_id UUID PRIMARY KEY,
          source_job_id TEXT, accepted_seq BIGINT NOT NULL, object_id UUID NOT NULL);"
        .to_owned();
    for (n, (at, track_no, recording, user, library, seq)) in (1..).zip(rows) {
        let (track, object) = (
            format!("5e770000-0000-4000-8000-0000000003{n:02}"),
            format!("5e770000-0000-4000-8000-0000000004{n:02}"),
        );
        seed += &format!(
            "INSERT INTO tracks (id, mbid, release_id, title, medium_no, track_no)
               VALUES ('{track}', '{recording}', '{}', 'Song', 1, {track_no});
             INSERT INTO ingest_jobs (id, user_id, idempotency_key, status)
               VALUES ('pc-{n}', '{user}', 'pc-{n}', 'done');
             INSERT INTO catalogue_s3_sources VALUES ('{track}', 'pc-{n}', {seq}, '{object}');
             INSERT INTO storage_validated_digest_winners (object_id, environment_id, library_id,
                 plaintext_bytes, plaintext_sha256, root_version_id, retain_until)
               VALUES ('{object}', '{environment}', '{library}', 1000,
                 decode(lpad(to_hex({n}), 64, '0'), 'hex'), '{object}', now() + interval '1 day');
             INSERT INTO storage_validated_digest_references (environment_id, library_id, reference_id, object_id)
               VALUES ('{environment}', '{library}', '{track}', '{object}');",
            release(at)
        );
    }
    // B was uploaded two days ago. Its window lets storage delete it only while nothing plays it.
    let object = |n: u32| format!("object_id = '5e770000-0000-4000-8000-0000000004{n:02}'");
    seed += &format!(
        "UPDATE storage_validated_digest_winners SET retain_until = now() - interval '1 day' WHERE {};
         UPDATE storage_validated_digest_winners SET quarantined = true WHERE {};
         UPDATE storage_validated_digest_winners SET deleting_at = now() WHERE {};
         UPDATE storage_validated_digest_winners SET delete_until = now() + interval '1 hour' WHERE {};
         DELETE FROM storage_validated_digest_references WHERE {};
         SET session_replication_role = origin;",
        object(2),
        object(8),
        object(9),
        object(10),
        object(11),
    );
    observer.batch_execute(&seed).await.unwrap();

    let target = |kind, mbid: &str| Target {
        kind,
        mbid: mbid.to_owned(),
    };
    let (a, c) = (release(1), release(3));
    let wanted = [
        (target(TargetKind::Recording, &x.to_uppercase()), None),
        (target(TargetKind::Recording, &x), Some(a.clone())),
        (target(TargetKind::Release, &c), None),
        (target(TargetKind::Recording, &y), Some(c.clone())),
        (target(TargetKind::Recording, "not-an-id"), None),
        (
            target(TargetKind::Recording, &x),
            Some("not-an-id".to_owned()),
        ),
    ];
    let mut reader = connect().await;
    let tx = reader.transaction().await.unwrap();
    let scope = ("st-owner", environment, library);
    let ids = |ns: &[u32]| ns.iter().map(|&n| release(n)).collect::<Vec<_>>();
    assert_eq!(
        playing(&tx, scope, &wanted, 8).await.unwrap(),
        [
            ids(&[1, 2, 3]),
            ids(&[2, 3]),
            ids(&[3]),
            ids(&[]),
            ids(&[]),
            ids(&[1, 2, 3])
        ]
    );
    assert_eq!(
        playing(&tx, scope, &wanted, 2).await.unwrap(),
        [
            ids(&[1, 2]),
            ids(&[2, 3]),
            ids(&[3]),
            ids(&[]),
            ids(&[]),
            ids(&[1, 2])
        ]
    );
    let mut on_c = tickets(&tx, scope, &c).await.unwrap();
    on_c.sort();
    assert_eq!(on_c, ["pc-3", "pc-4"]);
    let unreleased = tickets(&tx, scope, &release(4)).await.unwrap();
    assert!(
        unreleased.is_empty(),
        "an unreleased track has no ticket here"
    );
}

const CREEK: &str = "334941db-38b9-5e42-8363-010e7811a3f5";
const PAPER: &str = "460094ec-b903-5483-93cb-a427f2b07c8e";
const HOURS: &str = "d8a2b2d3-2e25-54b1-98aa-6d2f9dfbf2ef";

// The same song on Paper Boats (track two) and Small Hours (track one).
async fn creek_releases(db: &str, automatic: bool) {
    use crate::track_requests::{
        admin_requests_on, member_job_states_on, member_requests_on, member_stage,
        sweep_fulfilled_on,
    };
    let pg = connect_to(db).await;
    pg.batch_execute(&format!(
        "INSERT INTO users (id,email,created_at) VALUES
          ('boats','boats@example.test',1),('hours','hours@example.test',1);
         INSERT INTO track_requests (id,target_kind,target_mbid,title,created_at)
          VALUES ('creek','recording','{CREEK}','Creek',1);
         INSERT INTO track_request_supporters (request_id,user_id,requested_at,release_mbid)
          VALUES ('creek','boats',1,'{PAPER}'),('creek','hours',2,'{HOURS}');
         CREATE TABLE catalogue_s3_sources (track_id UUID PRIMARY KEY, accepted_seq BIGINT);
         WITH held AS (INSERT INTO tracks (id,mbid,release_id,title,medium_no,track_no,duration_ms)
           VALUES (gen_random_uuid(),'{CREEK}','{PAPER}','Creek',1,2,180000),
                  (gen_random_uuid(),'{CREEK}','{HOURS}','Creek',1,1,180000) RETURNING id)
         INSERT INTO catalogue_s3_sources SELECT id,-1 FROM held;"
    ))
    .await
    .unwrap();
    let snapshot = async || {
        text(
            &pg,
            "SELECT r.status || '/' || r.revision || '/' ||
              COALESCE(string_agg(n.user_id, ',' ORDER BY n.user_id), '-')
              FROM track_requests r LEFT JOIN track_request_notices n ON n.request_id=r.id
              WHERE r.id='creek' GROUP BY r.id",
        )
        .await
    };
    let stage = async |user: &str| {
        let rows = member_requests_on(&pg, user).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "creek");
        let jobs = member_job_states_on(&pg, user).await.unwrap();
        member_stage(&rows[0].status, jobs.get("creek").map(String::as_str))
    };
    // What the owner's queue says is still wanted, and whether it is already published.
    let wanted = async || {
        let queue = admin_requests_on(&pg).await.unwrap();
        let row = queue.into_iter().find(|row| row.request.id == "creek");
        (row.unwrap().wanted.into_iter())
            .map(|choice| (choice.release_mbid.unwrap(), choice.published))
            .collect::<Vec<_>>()
    };
    let choice = |release: &str, published| (release.to_string(), published);
    let store = PgFulfilmentStore::new(connect_to(db).await);
    let waiting = async || {
        let budget = super::fair_share::SourceBudget {
            max_concurrent: 8,
            max_jobs_per_hour: 50,
        };
        super::postgres::member_admissions(&pg, budget, NOW)
            .await
            .unwrap()
            .into_iter()
            .filter(|(key, _)| key.starts_with("creek"))
            .collect::<Vec<_>>()
    };
    let submissions = waiting().await;
    assert_eq!(submissions.len(), 2);
    for ((key, target), release) in submissions.iter().zip([PAPER, HOURS]) {
        assert_eq!(target.kind, super::TargetKind::Release);
        assert_eq!(target.mbid, release);
        if automatic {
            assert!(store
                .insert(&job(key, "release", release, Origin::Human))
                .await
                .unwrap());
        }
    }
    assert_eq!(snapshot().await, "open/0/-");
    let both = [choice(PAPER, false), choice(HOURS, false)];
    assert_eq!(wanted().await, both);
    for (release, at) in [(HOURS, 10), (PAPER, 20)] {
        let key = submissions
            .iter()
            .find(|(_, t)| t.mbid == release)
            .unwrap()
            .0
            .as_str();
        let album = [
            job("album", "release", release, Origin::Human).target,
            job("song", "recording", CREEK, Origin::Human).target,
        ];
        if automatic {
            let mut j = store.get(key).await.unwrap().unwrap();
            j.state = State::Failed {
                reason: "source_start_unconfirmed".into(),
            };
            assert!(store.save(&j, 0).await.unwrap());
        }
        let publish = "UPDATE catalogue_s3_sources src SET accepted_seq = 1 FROM tracks t
                       WHERE t.id = src.track_id AND t.release_id = $1::text::uuid";
        assert_eq!(pg.execute(publish, &[&release]).await.unwrap(), 1);
        let published = choice(release, true);
        assert!(
            wanted().await.contains(&published),
            "published, not yet told"
        );
        if automatic {
            // The upload published this edition but was cut off before it settled the job.
            let mut held = store.held(100).await.unwrap();
            held.retain(|j| j.request_id.starts_with("creek"));
            let mut j = held.pop().expect("the cron still finds the edition's job");
            assert_eq!((j.request_id.as_str(), held.len()), (key, 0));
            j.state = State::Playable;
            j.updated_at = at;
            let race = PgFulfilmentStore::new(connect_to(db).await);
            let (a, b) = tokio::join!(store.save(&j, 1), race.save(&j, 1));
            assert_ne!(a.unwrap(), b.unwrap());
            j.state = State::Failed {
                reason: "source_job_failed".into(),
            };
            assert!(!store.save(&j, 1).await.unwrap());
        } else {
            super::manual_album::settle(&store, &album, at)
                .await
                .unwrap();
            super::manual_album::settle(&store, &album, at + 1)
                .await
                .unwrap();
        }
        assert!(store.fulfil_playable(at + 2).await.unwrap().is_empty());
        if release == HOURS {
            pg.batch_execute(&format!(
                "INSERT INTO library
                (idempotency_key,job_id,user_id,release_mbid,recording_mbids)
                VALUES ('hours','hours',NULL,'{HOURS}',ARRAY['{CREEK}'])"
            ))
            .await
            .unwrap();
            sweep_fulfilled_on(&pg, 15, Some("boats")).await.unwrap();
            assert_eq!(snapshot().await, "open/0/hours");
            assert_eq!(wanted().await, both[..1]);
            assert_eq!(stage("boats").await, "queued");
            assert_eq!(stage("hours").await, "ready");
            if !automatic {
                let pending = waiting().await;
                assert_eq!(pending, submissions[..1]);
            }
        }
    }
    assert_eq!(snapshot().await, "fulfilled/1/boats,hours");
    assert!(wanted().await.is_empty());
    assert_eq!(stage("boats").await, "ready");
    assert!(waiting().await.is_empty());
    let heard = text(
        &pg,
        "SELECT string_agg(n.user_id || '/' || n.created_at || '/' || t.track_no,
        ',' ORDER BY n.created_at) FROM track_request_notices n
        JOIN track_request_supporters s USING(request_id,user_id)
        JOIN track_requests r ON r.id=s.request_id
        JOIN tracks t ON t.release_id=s.release_mbid::uuid AND t.mbid=r.target_mbid::uuid
        JOIN catalogue_s3_sources src ON src.track_id=t.id AND src.accepted_seq>0
        WHERE r.id='creek'",
    )
    .await;
    assert_eq!(heard, "hours/10/1,boats/20/2");
}
