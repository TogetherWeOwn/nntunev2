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
async fn a_weekly_restart_leaves_one_live_job_for_its_target() {
    const MBID: &str = "c0c00000-0000-4000-8000-000000000022";
    let (pg, store) = (connect().await, PgFulfilmentStore::new(connect().await));
    let old = job("weekly-parked", "recording", MBID, Origin::AutoPopular);
    assert!(store.insert(&old).await.unwrap());
    let old = super::transitions::not_on_source(old, NOW);
    assert!(store.save(&old, old.version).await.unwrap());
    let weekly = old.due_at;
    let due = async || {
        store
            .due(weekly, 1000)
            .await
            .unwrap()
            .into_iter()
            .find(|job| job.request_id == old.request_id)
    };
    let parked = due().await.unwrap();

    // Admission may commit after the tick reads its due batch.
    let upper = MBID.to_ascii_uppercase();
    let mut other = job("weekly-new", "recording", &upper, Origin::Human);
    let admission = PgFulfilmentStore::new(connect().await);
    assert!(admission.insert(&other).await.unwrap());
    let mut next = parked.clone();
    next.created_at = weekly;
    let next = super::transitions::transition(next, State::Queued, weekly, weekly);
    let saved = store.save(&next, parked.version).await.unwrap();
    let live = "SELECT request_id FROM fulfilment_jobs WHERE target_kind = 'recording'
                AND lower(target_mbid) = $1 AND state NOT IN ('playable', 'failed')
                ORDER BY request_id";
    let rows = pg.query(live, &[&MBID]).await.unwrap();
    let ids: Vec<&str> = rows.iter().map(|row| row.get(0)).collect();
    assert_eq!(ids, [other.request_id.as_str()]);
    assert!(!saved);
    assert_eq!(
        store.get(&old.request_id).await.unwrap(),
        Some(parked.clone())
    );
    assert!(due().await.is_none());

    other.state = State::Failed {
        reason: "cancelled".into(),
    };
    assert!(admission.save(&other, other.version).await.unwrap());
    assert_eq!(due().await, Some(parked.clone()));
    assert!(store.save(&next, parked.version).await.unwrap());
    assert_eq!(
        text(
            &pg,
            "SELECT state FROM fulfilment_jobs WHERE request_id = 'weekly-parked'"
        )
        .await,
        "queued"
    );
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
    let live = format!(
        "SELECT string_agg(request_id || ':' || state, ',' ORDER BY request_id) \
         FROM fulfilment_jobs WHERE target_mbid = '{MBID}' AND state <> 'failed'"
    );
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
    assert_eq!(text(&pg, &live).await, running);

    stop(&follow_up, "not_on_source", NOW + 2 * WEEK).await;
    assert!(retry(NOW + WEEK).await, "nothing else works on the song");
    assert_eq!(text(&pg, &live).await, "rt-request:queued");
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
    assert_eq!(text(&pg, &live).await, running);
    stop(&follow_up, "source_rejected", NOW).await;

    // An edition job (<request>.<release>) in needs_review does not block its own retry,
    // and still refuses while another live job works on the same release.
    const ED_MBID: &str = "c0c00000-0000-4000-8000-000000000014";
    const REL: &str = "c0c00000-0000-4000-8000-000000000013";
    pg.batch_execute(&format!(
        "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) \
           VALUES ('rt-edition', 'recording', '{ED_MBID}', 'Edition Song', 1); \
         INSERT INTO track_request_supporters (request_id, user_id, requested_at, release_mbid) \
           VALUES ('rt-edition', 'rt-owner', 1, '{REL}');"
    ))
    .await
    .unwrap();
    let ed_job_id = format!("rt-edition.{REL}");
    assert!(store
        .insert(&job(&ed_job_id, "release", REL, Origin::Human))
        .await
        .unwrap());
    let mut ed = store.get(&ed_job_id).await.unwrap().unwrap();
    ed.state = State::NeedsReview {
        reasons: vec!["ambiguous_match".into()],
        candidates: Vec::new(),
    };
    assert!(store.save(&ed, ed.version).await.unwrap());
    let ed_retry = async |now: i64| {
        let version = store.get(&ed_job_id).await.unwrap().unwrap().version;
        let client = &mut *client.lock().await;
        super::retry_owner_request(client, "rt-owner", "rt-edition", version, now as u64)
            .await
            .unwrap()
    };
    assert!(
        ed_retry(NOW + 3 * WEEK).await,
        "edition job in needs_review must not block its own retry"
    );
    assert_eq!(
        store.get(&ed_job_id).await.unwrap().unwrap().state,
        State::Queued
    );
    stop(&ed_job_id, "source_job_failed", NOW + 3 * WEEK).await;
    assert!(store
        .insert(&job("rt-edition-rival", "release", REL, Origin::Human))
        .await
        .unwrap());
    assert!(
        !ed_retry(NOW + 3 * WEEK).await,
        "another live job on the same release must block the retry"
    );
    stop("rt-edition-rival", "source_rejected", NOW + 3 * WEEK).await;
    assert!(ed_retry(NOW + 3 * WEEK).await);
    stop(&ed_job_id, "source_rejected", NOW + 3 * WEEK).await;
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
            4,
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
    pg.batch_execute(&format!(
        "INSERT INTO users (id, email, created_at, role) \
         VALUES ('{owner}', '{owner}@example.test', 1, 'admin')"
    ))
    .await
    .unwrap();
    let all = PgFulfilmentStore::new(connect_to(database).await);
    let scoped = PgFulfilmentStore::for_owner(connect_to(database).await, owner.to_owned());
    // Each scenario runs for plain songs, then for songs asked for on a chosen edition.
    for (name, kind, block) in [("song", "recording", "a1a"), ("edition", "release", "a2a")] {
        let mbid = |n: i64| format!("{block}00000-0000-4000-8000-{n:012}");
        let ask = |n: i64| {
            let (song, edition) = match kind {
                "release" => (
                    format!("a3a00000-0000-4000-8000-{n:012}"),
                    format!("'{}'", mbid(n)),
                ),
                _ => (mbid(n), "NULL".to_owned()),
            };
            let sql = format!(
                "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) \
                   VALUES ('rf-{name}-{n:02}', 'recording', '{song}', 'Song', {n}); \
                 INSERT INTO track_request_supporters (request_id, user_id, requested_at, release_mbid) \
                   VALUES ('rf-{name}-{n:02}', '{owner}', {n}, {edition});"
            );
            async move { pg.batch_execute(&sql).await.unwrap() }
        };
        let work = |n: i64| match kind {
            "release" => format!("rf-{name}-{n:02}.{}", mbid(n)),
            _ => format!("rf-{name}-{n:02}"),
        };
        let ids =
            |range: std::ops::RangeInclusive<i64>| -> Vec<String> { range.map(work).collect() };
        let tick = || async {
            let batch = super::postgres::owner_admissions(pg, owner).await.unwrap();
            assert!(batch.len() <= 16);
            let mut admitted = Vec::new();
            for (id, target) in batch {
                let job = job(&id, kind, &target.mbid, Origin::Human);
                assert_eq!(job.target, target);
                if scoped.insert(&job).await.unwrap() {
                    admitted.push(id);
                }
            }
            admitted
        };

        let mut parked = Vec::new();
        for n in 1..=16 {
            let origin = [Origin::AutoPopular, Origin::Human][usize::from(n == 16)];
            let mut job = job(&format!("rf-parked-{name}-{n}"), kind, &mbid(n), origin);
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
        ask(19).await;
        let reopen = "UPDATE track_requests SET resolved_by = $1 WHERE id = $2";
        pg.execute(reopen, &[&owner, &format!("rf-{name}-19")])
            .await
            .unwrap();
        assert!(
            tick().await.is_empty(),
            "a reopened delivery waits for an admin"
        );
        let live = "SELECT count(*), count(DISTINCT target_mbid) FROM fulfilment_jobs \
                    WHERE target_mbid LIKE $1 AND state = 'queued'";
        let row = pg.query_one(live, &[&format!("{block}%")]).await.unwrap();
        assert_eq!((row.get(0), row.get(1)), (19_i64, 19_i64));
    }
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
    creek_releases(database, true).await;
    creek_releases("nntune_manual_album_ci", false).await;
    song_listed_twice("nntune_manual_album_ci").await;
    assert_eq!(admitted(8, 1, NOW + 3600).await, ["b1"]);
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

#[tokio::test]
async fn the_saved_pull_retries_a_listing_and_drops_staged_siblings_only_on_refusal() {
    use super::fixtures::{confirmed_match, deps, REC};
    use super::worker_tests::{complete, file};
    use super::{run_tick, POLL_SECS};
    use nntune_music_source::MusicSourceError::{BadResponse, Unauthorized, UnreadableListing};

    // Run before the other jobs in this database become due.
    let now = NOW - 86_400;
    for (id, error) in [
        ("unsafe", BadResponse("unsafe url")),
        ("denied", Unauthorized),
        ("listing", UnreadableListing),
    ] {
        let mut tick = PgTick {
            fakes: deps(confirmed_match()),
            store: PgFulfilmentStore::new(connect_to("nntune_admission_ci").await),
        };
        // Other admission tests leave three reservations in this database.
        tick.fakes.settings.max_simultaneous = 4;
        let mut queued = job(id, "recording", REC, Origin::Human);
        (queued.created_at, queued.updated_at, queued.due_at) = (now, now, now);
        assert!(tick.store.insert(&queued).await.unwrap());
        run_tick(&tick, now).await.unwrap();
        complete(&tick.fakes, id, vec![file("f1", 1), file("f2", 2)]);
        run_tick(&tick, now + POLL_SECS).await.unwrap();
        tick.fakes.ingest.stage_submissions = true;
        tick.fakes
            .source
            .link_errors
            .borrow_mut()
            .insert("f2".into(), error.clone());
        run_tick(&tick, now + POLL_SECS).await.unwrap();
        let saved = tick.store.get(id).await.unwrap().unwrap();
        let ingest = &tick.fakes.ingest;
        assert!(ingest.released.borrow().is_empty());
        if error == UnreadableListing {
            assert!(matches!(saved.state, State::Pulling { .. }));
            assert_eq!(saved.attempts, 1);
            assert!(ingest.unstaged.borrow().is_empty());
            run_tick(&tick, saved.due_at).await.unwrap();
            let recovered = tick.store.get(id).await.unwrap().unwrap();
            assert_eq!(recovered.state, State::Playable);
            assert_eq!(ingest.submitted.borrow().len(), 2);
            assert_eq!(tick.fakes.source.started.borrow().len(), 1);
        } else {
            assert!(matches!(saved.state, State::Failed { .. }));
            assert_eq!(&*ingest.unstaged.borrow(), &[format!("{id}:f1")]);
        }
    }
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
const EDITION: &str = "b4b";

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
        for kind in [TRANSIENT, WEEKLY] {
            for n in 0..each {
                let reason = match kind {
                    WEEKLY => super::RECHECKED[n % super::RECHECKED.len()],
                    _ => "source_unavailable",
                };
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

    /// A song whose chosen edition is being fetched, and a delivery reopened by hand.
    async fn nothing_left_to_admit(&self, user: &str) {
        let week = self.week();
        let edition = sim_mbid(EDITION, week, 0);
        let sql = format!(
            "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at, \
               resolved_by) VALUES ('edition-{week}', 'recording', '{}', 'Song', 1, NULL), \
               ('reopened-{week}', 'recording', '{}', 'Song', 1, 'fs-owner'); \
             INSERT INTO track_request_supporters (request_id, user_id, requested_at, release_mbid) \
               VALUES ('edition-{week}', '{user}', 1, '{edition}'), \
                 ('reopened-{week}', '{user}', 1, NULL);",
            sim_mbid(MEMBER, week, 3),
            sim_mbid(MEMBER, week, 4),
        );
        self.pg.batch_execute(&sql).await.unwrap();
        let id = format!("edition-{week}.{edition}");
        let mut running = job(&id, "release", &edition, Origin::Human);
        running.state = fetching(Some(&id));
        running.due_at = self.start + 7 * 86_400;
        assert!(self.tick.store.insert(&running).await.unwrap());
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

    // Requests owner-only mode never admits: a member's, a shared one, and one song and one
    // edition behind a parked job.
    let refused = |cron: &Cron<'_>| {
        let week = cron.week();
        let (song, edition) = (sim_mbid(MEMBER, week, 1), sim_mbid(EDITION, week, 1));
        let reviews = [("recording", &song), ("release", &edition)].map(|(kind, mbid)| {
            let id = format!("auto-popular.{kind}.{mbid}");
            let mut review = job(&id, kind, mbid, Origin::AutoPopular);
            review.state = State::NeedsReview {
                reasons: Vec::new(),
                candidates: Vec::new(),
            };
            review
        });
        let sql = format!(
            "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) VALUES \
               ('shared-{week}', 'recording', '{}', 'Song', 1), \
               ('parked-{week}', 'recording', '{song}', 'Song', 1), \
               ('chosen-{week}', 'recording', '{}', 'Song', 1); \
             INSERT INTO track_request_supporters (request_id, user_id, requested_at, release_mbid) \
               VALUES ('shared-{week}', 'fs-owner', 1, NULL), ('shared-{week}', 'fs-a', 1, NULL), \
                 ('parked-{week}', 'fs-owner', 1, NULL), ('chosen-{week}', 'fs-owner', 1, '{edition}');",
            sim_mbid(MEMBER, week, 2),
            sim_mbid(MEMBER, week, 5),
        );
        (reviews, sql)
    };
    for (week, late, expected) in [
        (20, &[0][..], vec![1; 6]),
        (21, &[2, 0][..], vec![1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0]),
    ] {
        let cron = Cron::new(pg, owner_only().await, 1, week, late, 2).await;
        let (reviews, sql) = refused(&cron);
        for review in &reviews {
            assert!(cron.tick.store.insert(review).await.unwrap());
        }
        pg.batch_execute(&sql).await.unwrap();
        cron.ask("member", 1, "fs-a").await;
        cron.nothing_left_to_admit("fs-owner").await;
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
    cron.nothing_left_to_admit("fs-a").await;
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

    // A weekly reason is asked again each week, for as long as it lasts.
    const WEEK: i64 = 7 * 86_400;
    let kinds = [Recording, Release].into_iter();
    for (n, (kind, reason)) in kinds
        .flat_map(|kind| super::RECHECKED.map(|reason| (kind, reason)))
        .enumerate()
    {
        let mbid = format!("c0c00000-0000-4000-8000-1{n:011}");
        let id = super::follow_up(kind, &mbid, NOW).request_id;
        assert!(store.queue_follow_up(kind, &mbid, NOW).await.unwrap());
        for week in 1..=9 {
            let mut job = store.get(&id).await.unwrap().unwrap();
            assert_eq!((&job.state, job.requeues), (&State::Queued, 0), "{reason}");
            job.state = State::Failed {
                reason: reason.into(),
            };
            job.due_at = NOW + week * WEEK;
            assert!(store.save(&job, job.version).await.unwrap());
            let early = store.queue_follow_up(kind, &mbid, job.due_at - 1).await;
            assert_eq!(early, Ok(false), "{reason}");
            let due = store.queue_follow_up(kind, &mbid, job.due_at).await;
            assert_eq!(due, Ok(true), "{reason}");
        }
    }
    // Other tests count what the hour before their own clock created.
    let done = "DELETE FROM fulfilment_jobs WHERE target_mbid LIKE 'c0c00000-0000-4000-8000-1%'";
    assert_eq!(
        connect().await.execute(done, &[]).await.unwrap(),
        2 * super::RECHECKED.len() as u64
    );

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
    assert_eq!(member_sweep_on(&mut pg, "ro-a", 61).await.unwrap(), 0);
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
    let follow_up = super::follow_up(Recording, &mbid(9), NOW).request_id;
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
    // One asked for on the edition the catalogue plays: its job carries both ids.
    let seed = format!(
        "SET session_replication_role = replica; \
         CREATE TABLE IF NOT EXISTS public.catalogue_s3_sources (track_id UUID PRIMARY KEY, \
           source_job_id TEXT, accepted_seq BIGINT NOT NULL, object_id UUID NOT NULL); \
         INSERT INTO tracks (id, mbid, release_id, title, medium_no, track_no, duration_ms) \
           VALUES ('{release}', '{song}', '{release}', 'Song', 1, 10, 1000); \
         INSERT INTO catalogue_s3_sources VALUES ('{release}', 'st-edition', 1, '{release}'); \
         SET session_replication_role = origin; \
         INSERT INTO track_requests (id, target_kind, target_mbid, title, status, created_at) \
           VALUES ('st-edition', 'recording', '{song}', 'Song', 'open', 1); \
         INSERT INTO track_request_supporters (request_id, user_id, requested_at, release_mbid) \
           VALUES ('st-edition', 'st-a', 1, '{release}')",
        song = rec(10)
    );
    observer.batch_execute(&seed).await.unwrap();
    let edition = format!("st-edition.{release}");
    let mut held = job(&edition, "release", release, Origin::Human);
    (held.state, held.due_at) = (review(), NOW + 10 * 365 * 86_400);
    assert!(store.insert(&held).await.unwrap());
    let mine = |jobs: Vec<FulfilmentJob>| {
        let ids = jobs.into_iter().map(|j| j.request_id);
        ids.filter(|id| id.starts_with("st-")).collect::<Vec<_>>()
    };
    let held = mine(store.held(10_000).await.unwrap());
    assert_eq!(
        held,
        [
            &edition,
            "st-failed",
            "st-held",
            "st-other",
            "st-own",
            "st-stale"
        ]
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
        [
            &edition,
            "st-held",
            "st-other",
            "st-own",
            "st-stale",
            "st-failed"
        ]
    );
    let marked =
        "SELECT string_agg(request_id || ':' || version || ':' || (job->'settle')::text, ',') \
                  FROM fulfilment_jobs WHERE request_id LIKE 'st-%' AND job ? 'settle'";
    let marked = text(&observer, marked).await;
    assert_eq!(marked, format!("st-failed:0:{{\"at\": {}}}", NOW + 1));

    // The release lists every recording but `st-other`'s, and plays each.
    let tracks: Vec<_> = (1..=8)
        .chain([10])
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
    assert_eq!(settled.unwrap(), (4, 1));

    let read = async || {
        let sql = "SELECT string_agg(r.id || ':' || r.status || ':' || j.state || ':' || \
                     (SELECT count(*) FROM track_request_notices n WHERE n.request_id = r.id), \
                     ',' ORDER BY r.id) \
                   FROM track_requests r \
                   JOIN fulfilment_jobs j ON split_part(j.request_id, '.', 1) = r.id \
                   WHERE r.id LIKE 'st-%'";
        text(&observer, sql).await
    };
    let expect = |stale: &str| {
        format!(
            "st-declined:declined:failed:0,st-edition:fulfilled:playable:1,\
             st-failed:fulfilled:playable:1,\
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
        "st-edition:st-a,st-failed:st-a,st-held:st-a,st-own:st-owner,st-stale:st-a"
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
    use super::fixtures::{confirmed_match, deps, REC as SONG};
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
    let source = std::rc::Rc::new(deps(confirmed_match()));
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

#[tokio::test]
async fn weekly_recheck_bounds_the_due_batch_and_keeps_a_busy_target_due() {
    let own = connect().await;
    own.batch_execute(
        "CREATE TEMP TABLE fulfilment_jobs (LIKE public.fulfilment_jobs INCLUDING ALL)",
    )
    .await
    .unwrap();
    let ids = ["first", "second", "third", "fourth", "later"]
        .map(|mbid| format!("follow-up.recording.{mbid}"));
    for (i, id) in ids.iter().enumerate() {
        let due = if i == 4 {
            NOW + 7200
        } else {
            NOW - 10 + i as i64
        };
        let mut job = job(
            id,
            "recording",
            id.rsplit('.').next().unwrap(),
            Origin::AutoPopular,
        );
        job.state = State::Failed {
            reason: "not_on_source".into(),
        };
        job.created_at = NOW - 86400;
        job.due_at = due;
        job.requeues = 3;
        let doc = serde_json::to_string(&job).unwrap();
        own.execute(
            "INSERT INTO fulfilment_jobs (request_id, job, holds_slot) VALUES ($1, $2::text::jsonb, false)",
            &[id, &doc],
        )
        .await
        .unwrap();
    }
    let store = PgFulfilmentStore::new(own);
    let mut other = connect().await;
    let lock = other.transaction().await.unwrap();
    lock.query_one(
        "SELECT pg_advisory_xact_lock(hashtext('fulfilment_target:recording:first'))",
        &[],
    )
    .await
    .unwrap();
    let budget = super::fair_share::SourceBudget {
        max_jobs_per_hour: 4,
        max_concurrent: 1,
    };

    assert_eq!(store.recheck_follow_ups(budget, NOW).await, Ok(1));
    assert_eq!(store.get(&ids[0]).await.unwrap().unwrap().version, 0);
    let second = store.get(&ids[1]).await.unwrap().unwrap();
    assert_eq!(
        (second.state, second.version, second.requeues),
        (State::Queued, 1, 3)
    );
    assert_eq!(store.get(&ids[2]).await.unwrap().unwrap().version, 0);
    lock.commit().await.unwrap();

    assert_eq!(store.recheck_follow_ups(budget, NOW).await, Ok(1));
    assert_eq!(store.recheck_follow_ups(budget, NOW).await, Ok(0));
    assert_eq!(store.recheck_follow_ups(budget, NOW + 3600).await, Ok(2));
    for id in &ids[..4] {
        let job = store.get(id).await.unwrap().unwrap();
        assert_eq!(
            (job.state, job.version, job.requeues),
            (State::Queued, 1, 3)
        );
    }
    assert_eq!(store.get(&ids[4]).await.unwrap().unwrap().version, 0);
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
            position: Some((1, 1)),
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
            position: Some((1, 1)),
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

#[tokio::test]
async fn a_wait_for_the_import_rights_spends_no_pull_deadline() {
    let store = PgFulfilmentStore::new(connect().await);
    let mut pulling = job(
        "pause-pulling",
        "recording",
        "a0a00000-0000-4000-8000-000000000ee1",
        Origin::Human,
    );
    let mut state = serde_json::to_value(fetching(Some("source-job"))).unwrap();
    state["state"] = "pulling".into();
    state["files"] = json!([]);
    pulling.state = serde_json::from_value(state).unwrap();
    let mut started = pulling.clone();
    started.request_id = "pause-fetching".into();
    started.target.mbid = "a0a00000-0000-4000-8000-000000000ee2".into();
    started.state = fetching(Some("other-job"));
    for job in [&pulling, &started] {
        assert!(store.insert(job).await.unwrap());
    }

    assert_eq!(store.pause_pulls().await, Ok(1));
    assert_eq!(store.pause_pulls().await, Ok(0), "marked once");
    let marked = store.get("pause-pulling").await.unwrap().unwrap();
    // The worker restarts the deadline of a job that carries this mark.
    pulling.last_error = Some(super::transitions::IMPORTS_PAUSED.into());
    pulling.version = 1;
    assert_eq!(marked, pulling);
    assert_eq!(store.get("pause-fetching").await.unwrap(), Some(started));
    let done = "DELETE FROM fulfilment_jobs WHERE request_id LIKE 'pause-%'";
    connect().await.execute(done, &[]).await.unwrap();
}

#[tokio::test]
async fn expired_publication_can_retry_staging_and_promotion_but_a_wrong_position_cannot() {
    use super::import_failure::{failure, Failure};
    let mut pg = connect().await;
    let tx = pg
        .build_transaction()
        .isolation_level(tokio_postgres::IsolationLevel::ReadCommitted)
        .start()
        .await
        .unwrap();
    tx.batch_execute(include_str!("../../tests/fixtures/flac_import_fixture.sql"))
        .await
        .unwrap();
    tx.batch_execute(
        "SELECT pg_temp.seed_scopes();
        SELECT pg_temp.record(1, 'flac-owner', pg_temp.u(11), pg_temp.u(201), 1, 1);
        SELECT pg_temp.track(pg_temp.u(201), 1, 1);
        SELECT pg_temp.track(pg_temp.u(201), 1, 2);",
    )
    .await
    .unwrap();
    for (track, until, expected) in [
        ("NULL", "clock_timestamp()", Failure::Unconfirmed),
        (
            "pg_temp.track(pg_temp.u(201), 1, 1)",
            "clock_timestamp()",
            Failure::Unconfirmed,
        ),
        (
            "pg_temp.track(pg_temp.u(201), 1, 2)",
            "'infinity'",
            Failure::Refused,
        ),
    ] {
        tx.batch_execute("SAVEPOINT attempt").await.unwrap();
        let query = format!(
            "SELECT public.flac_import_publish('flac-owner', pg_temp.u(101), {track}, {until})"
        );
        let error = tx.batch_execute(&query).await.unwrap_err();
        assert_eq!(
            error.code(),
            Some(&tokio_postgres::error::SqlState::CHECK_VIOLATION)
        );
        assert_eq!(failure(error), expected);
        tx.batch_execute("ROLLBACK TO attempt").await.unwrap();
    }
    tx.rollback().await.unwrap();
}

// Paper Boats lists Lake at 1-1 and 2-1. A choice without a position is the song anywhere on the
// release, so either copy delivers it, while a choice of 2-1 waits for that one.
async fn song_listed_twice(db: &str) {
    use crate::member_playlists::Place;
    use crate::track_requests::admin_requests_on;
    const LAKE: &str = "334941db-38b9-5e42-8363-010e7811a3f6";
    let pg = connect_to(db).await;
    pg.batch_execute(&format!(
        "INSERT INTO users (id,email,created_at) VALUES
          ('anywhere','anywhere@example.test',1),('second','second@example.test',1);
         INSERT INTO track_requests (id,target_kind,target_mbid,title,created_at)
          VALUES ('lake','recording','{LAKE}','Lake',1);
         INSERT INTO track_request_supporters
          (request_id,user_id,requested_at,release_mbid,medium_no,track_no)
          VALUES ('lake','anywhere',1,'{PAPER}',NULL,NULL),('lake','second',2,'{PAPER}',2,1);
         WITH held AS (INSERT INTO tracks (id,mbid,release_id,title,medium_no,track_no,duration_ms)
           VALUES (gen_random_uuid(),'{LAKE}','{PAPER}','Lake',1,1,180000),
                  (gen_random_uuid(),'{LAKE}','{PAPER}','Lake',2,1,180000) RETURNING id)
         INSERT INTO catalogue_s3_sources SELECT id,-1 FROM held;"
    ))
    .await
    .unwrap();
    let wanted = async || {
        let queue = admin_requests_on(&pg).await.unwrap();
        let row = queue.into_iter().find(|row| row.request.id == "lake");
        (row.unwrap().wanted.into_iter())
            .map(|choice| (choice.place, choice.published))
            .collect::<Vec<_>>()
    };
    let told = async || {
        let sql = "SELECT COALESCE(string_agg(user_id, ',' ORDER BY user_id), '-') \
                   FROM track_request_notices WHERE request_id = 'lake'";
        text(&pg, sql).await
    };
    let second = Some(Place {
        medium_no: 2,
        track_no: 1,
    });
    assert_eq!(wanted().await, [(None, false), (second, false)]);
    let store = PgFulfilmentStore::new(connect_to(db).await);
    let album = [
        job("album", "release", PAPER, Origin::Human).target,
        job("song", "recording", LAKE, Origin::Human).target,
    ];
    let mut steps = Vec::new();
    for disc in [1i32, 2] {
        let publish = "UPDATE catalogue_s3_sources src SET accepted_seq = 1 FROM tracks t \
                       WHERE t.id = src.track_id AND t.mbid = $1::text::uuid AND t.medium_no = $2";
        assert_eq!(pg.execute(publish, &[&LAKE, &disc]).await.unwrap(), 1);
        let listed = wanted().await;
        let at = 30 + i64::from(disc);
        super::manual_album::settle(&store, &album, at)
            .await
            .unwrap();
        steps.push((listed, wanted().await, told().await));
    }
    assert_eq!(
        steps,
        [
            (
                vec![(None, true), (second, false)],
                vec![(second, false)],
                "anywhere".to_string()
            ),
            (vec![(second, true)], vec![], "anywhere,second".to_string()),
        ]
    );
}
