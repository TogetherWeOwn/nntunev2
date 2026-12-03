//! The Postgres store against the #2622 contract, on the CI step's own
//! template copy of the migrated `nntune_ci`.

use serde_json::json;
use tokio_postgres::{config::Host, Client, Config, NoTls};

use super::fixtures::{REC, REL};
use super::{FulfilmentJob, FulfilmentStore, Origin, PgFulfilmentStore, State};

const NOW: i64 = 1_796_212_800;

async fn connect() -> Client {
    let url = std::env::var("NNTUNE_TEST_DATABASE_URL").expect("the disposable Actions database");
    let mut config: Config = url.parse().unwrap();
    // The track-requests CI step's URL; this test has its own template copy.
    assert_eq!(config.get_dbname(), Some("nntune_track_requests_ci"));
    config.dbname("nntune_fulfilment_ci");
    assert!(config.get_hostaddrs().is_empty());
    assert!(matches!(config.get_hosts(), [Host::Tcp(host)]
        if matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1")));
    let (client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    client
}

/// A queued job created at `NOW`.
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

async fn text(client: &Client, sql: &str) -> String {
    client.query_one(sql, &[]).await.unwrap().get(0)
}

#[tokio::test]
async fn store_admits_joins_and_fulfils_open_requests() {
    let observer = connect().await;
    let seed = format!(
        "INSERT INTO users (id, email, created_at) VALUES \
           ('rf-a', 'rf-a@example.test', 1), ('rf-b', 'rf-b@example.test', 1), \
           ('rf-c', 'rf-c@example.test', 1);
         INSERT INTO track_requests (id, target_kind, target_mbid, title, status, created_at, \
           resolved_at) VALUES ('req-a', 'recording', '{REC}', 'Song', 'open', 1, NULL), \
           ('req-declined', 'recording', '{REC}', 'Song', 'declined', 1, 2), \
           ('req-x', 'release', '{REL}', 'Album', 'open', 1, NULL);
         INSERT INTO track_request_supporters (request_id, user_id, requested_at) VALUES \
           ('req-a', 'rf-a', 1), ('req-declined', 'rf-b', 1), ('req-x', 'rf-b', 1);"
    );
    observer.batch_execute(&seed).await.unwrap();
    let store = PgFulfilmentStore::new(connect().await);
    let auto_id = format!("auto-popular.recording.{REC}");
    let auto = job(&auto_id, "recording", REC, Origin::AutoPopular);

    // Auto-popular admission: once per target, counted in the cap window.
    assert!(store.insert(&auto).await.unwrap());
    assert!(!store.insert(&auto).await.unwrap());
    assert_eq!(store.auto_popular_since(NOW - 1).await.unwrap(), 1);
    assert_eq!(store.auto_popular_since(NOW).await.unwrap(), 0);
    // A target with a human job admits no feed job, whatever its id.
    assert!(admit(&store, "req-h", REL, Origin::Human).await);
    assert!(!admit(&store, "auto-popular.recording.x", REL, Origin::AutoPopular).await);

    // Human requests join the live job, without case, keeping its version.
    let upper = REC.to_ascii_uppercase();
    // `req-x` names another target's request: joined, but never closed.
    for id in ["req-a", "req-declined", "req-x"] {
        let human = job(id, "recording", &upper, Origin::Human);
        assert!(store.insert(&human).await.unwrap());
        assert!(!store.insert(&human).await.unwrap());
    }
    let mut live = store.get(&auto.request_id).await.unwrap().unwrap();
    let got = (live.origin, live.priority, live.version);
    assert_eq!(got, (Origin::Human, 100, 0));
    assert_eq!(store.auto_popular_since(NOW - 1).await.unwrap(), 1);

    // Playable fulfils only the open joined request and notifies its supporters.
    live.state = State::Playable;
    live.updated_at = NOW + 5;
    assert!(!store.save(&live, 1).await.unwrap());
    // A supporter who joins while holding the request row is notified too.
    let joiner = connect().await;
    let join = "BEGIN; SELECT 1 FROM track_requests WHERE id = 'req-a' FOR UPDATE; \
                INSERT INTO track_request_supporters VALUES ('req-a', 'rf-c', 2);";
    joiner.batch_execute(join).await.unwrap();
    let commit = async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        joiner.batch_execute("COMMIT").await.unwrap();
    };
    assert!(tokio::join!(store.save(&live, 0), commit).0.unwrap());
    let requests = "SELECT string_agg(id || ':' || status, ',' ORDER BY id) FROM track_requests";
    let got = text(&observer, requests).await;
    assert_eq!(got, "req-a:fulfilled,req-declined:declined,req-x:open");
    let notices = "SELECT string_agg(request_id || ':' || user_id || ':' || created_at, ',' \
                   ORDER BY user_id) FROM track_request_notices";
    let got = text(&observer, notices).await;
    assert_eq!(got, format!("req-a:rf-a:{0},req-a:rf-c:{0}", NOW + 5));

    // Once the job finished, a human request starts a fresh job.
    assert!(admit(&store, "req-c", REC, Origin::Human).await);
    assert_eq!(store.get("req-c").await.unwrap().unwrap().version, 0);
}
