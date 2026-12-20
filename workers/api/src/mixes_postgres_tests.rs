use super::*;
use tokio_postgres::{config::Host, Client, Config, NoTls};

async fn database() -> Client {
    let config: Config = std::env::var("NNTUNE_TEST_DATABASE_URL")
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(config.get_dbname(), Some("nntune_song_likes_ci"));
    assert!(config.get_hostaddrs().is_empty());
    assert!(matches!(config.get_hosts(), [Host::Tcp(host)]
        if matches!(host.as_str(), "127.0.0.1" | "::1" | "localhost")));
    let (client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    client
}

#[tokio::test]
async fn private_publications_neither_appear_nor_displace_the_newest_shared_songs() {
    let db = database().await;
    // Keep the production query's joins and limit, with connection-local relations only.
    db.batch_execute(
        "
        CREATE TEMP VIEW tracks AS SELECT n AS id, n AS mbid FROM generate_series(1,602) n;
        CREATE TEMP TABLE catalogue_s3_sources AS
            SELECT id AS track_id, id AS object_id, id AS accepted_seq FROM tracks WHERE id<=301;
        CREATE TEMP VIEW storage_validated_digest_winners AS
            SELECT id AS object_id, 1 AS environment_id, (id>301)::int AS library_id FROM tracks;
        CREATE TEMP VIEW storage_validated_digest_references AS
            SELECT *, object_id AS reference_id FROM storage_validated_digest_winners;
        CREATE TEMP VIEW storage_library_namespaces(id, environment_id, owner_id) AS
            VALUES (0,1,NULL::text),(1,1,'member'),(1,2,NULL);
    ",
    )
    .await
    .unwrap();
    let query = NEWEST_SQL.replace("public.", "pg_temp.");
    let newest = || async {
        db.query(&query, &[])
            .await
            .unwrap()
            .iter()
            .map(|r| r.get::<_, String>("mbid"))
            .collect::<Vec<_>>()
    };
    let expected: Vec<_> = (2..=301).rev().map(|n| n.to_string()).collect();
    assert_eq!(newest().await, expected);
    db.batch_execute("INSERT INTO catalogue_s3_sources SELECT id,id,id FROM tracks WHERE id>301")
        .await
        .unwrap();
    assert_eq!(newest().await, expected);
    db.batch_execute("DELETE FROM catalogue_s3_sources WHERE track_id<=301")
        .await
        .unwrap();
    assert!(newest().await.is_empty());
}
