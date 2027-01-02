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
async fn private_publications_and_ineligible_winners_never_displace_shared_starters() {
    let db = database().await;
    // Each excluded group alone could fill the limit, ahead of the eligible IDs.
    db.batch_execute(
        "
        CREATE TEMP TABLE tracks AS SELECT n AS id, n AS mbid FROM generate_series(1,2401) n;
        CREATE TEMP TABLE catalogue_s3_sources AS
            SELECT id AS track_id, id AS object_id,
                CASE WHEN id BETWEEN 1801 AND 2100 THEN 0 ELSE 2402-id END AS accepted_seq
            FROM tracks;
        CREATE TEMP TABLE storage_validated_digest_winners AS
            SELECT id AS object_id,
                md5(CASE WHEN id <= 300 THEN 'other' ELSE 'env' END)::uuid AS environment_id,
                md5(CASE WHEN id BETWEEN 301 AND 600 THEN 'other'
                         WHEN id BETWEEN 601 AND 900 THEN 'private' ELSE 'library' END)::uuid AS library_id,
                id BETWEEN 901 AND 1200 AS quarantined,
                CASE WHEN id BETWEEN 1201 AND 1500 THEN now() END AS deleting_at,
                CASE WHEN id BETWEEN 1501 AND 1800 THEN 'infinity'::timestamptz
                     ELSE '-infinity'::timestamptz END AS delete_until
            FROM tracks;
        CREATE TEMP TABLE storage_validated_digest_references AS
            SELECT environment_id, library_id, object_id, object_id AS reference_id
            FROM storage_validated_digest_winners;
        CREATE TEMP VIEW storage_library_namespaces(id, environment_id, owner_id) AS
            VALUES (md5('library')::uuid,md5('env')::uuid,NULL::text),
                   (md5('library')::uuid,md5('other')::uuid,NULL),
                   (md5('other')::uuid,md5('env')::uuid,NULL),
                   (md5('private')::uuid,md5('env')::uuid,'member');
        ",
    )
    .await
    .unwrap();
    let query = STARTERS_SQL.replace("public.", "pg_temp.");
    let scope = db
        .query_one("SELECT md5('env'), md5('library'), md5('private')", &[])
        .await
        .unwrap();
    let environment: String = scope.get(0);
    let library: String = scope.get(1);
    let private: String = scope.get(2);
    let rows = db.query(&query, &[&environment, &library]).await.unwrap();
    let actual: Vec<_> = rows.iter().map(|r| r.get::<_, String>("mbid")).collect();
    assert_eq!(
        actual,
        (2101..=2400).map(|n| n.to_string()).collect::<Vec<_>>()
    );
    assert!(db
        .query(&query, &[&environment, &private])
        .await
        .unwrap()
        .is_empty());
    db.batch_execute("DELETE FROM catalogue_s3_sources WHERE track_id > 2100")
        .await
        .unwrap();
    assert!(db
        .query(&query, &[&environment, &library])
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn compilation_tracks_keep_the_release_and_credit_the_performer() {
    let db = database().await;
    db.batch_execute(
        "
        CREATE TEMP VIEW mb_artist(mbid, name, country) AS VALUES
            ('89ad4ac3-39f7-470e-963a-56509c546377'::uuid, 'Various Artists', NULL::text),
            (md5('artist')::uuid, 'Performer', 'GB');
        CREATE TEMP VIEW mb_recording(mbid, title, duration_ms) AS
            SELECT md5('song')::uuid, 'Song'::text, 180000;
        CREATE TEMP VIEW mb_release(mbid, title, year, release_type, artist_mbid, release_group_mbid) AS
            SELECT md5(n::text)::uuid, 'Release ' || n, 2000+n, 'Album'::text,
                CASE WHEN n = 1 THEN '89ad4ac3-39f7-470e-963a-56509c546377'::uuid
                     ELSE md5('artist')::uuid END, md5('group ' || n)::uuid
            FROM generate_series(1,3) n;
        CREATE TEMP VIEW mb_track(release_mbid, recording_mbid, medium_no, track_no) AS
            SELECT mbid, md5('song')::uuid, 1::smallint, 2::smallint FROM mb_release;
        ",
    ).await.unwrap();
    let ids = db
        .query_one(
            "SELECT md5('song'), md5('1'), md5('artist')::uuid::text, md5('missing release')",
            &[],
        )
        .await
        .unwrap();
    let recordings = vec![ids.get::<_, String>(0)];
    let releases = vec![ids.get::<_, String>(1)];
    for row in [
        db.query_one(SONGS_SQL, &[&recordings]).await.unwrap(),
        db.query_one(
            EDITIONS_SQL,
            &[&recordings, &releases, &vec![1_i16], &vec![2_i16]],
        )
        .await
        .unwrap(),
    ] {
        assert_eq!(row.get::<_, String>("release"), "Release 1");
        assert_eq!(row.get::<_, String>("artist_mbid"), ids.get::<_, String>(2));
        assert_eq!(row.get::<_, String>("artist"), "Performer");
        assert_eq!(row.get::<_, String>("country"), "GB");
    }

    let missing_releases = vec![ids.get::<_, String>(3)];
    let row = db
        .query_one(
            EDITIONS_SQL,
            &[&recordings, &missing_releases, &vec![1_i16], &vec![2_i16]],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>("title"), "Song");
    for column in [
        "release_mbid",
        "release",
        "artist_mbid",
        "artist",
        "country",
    ] {
        assert_eq!(row.get::<_, Option<String>>(column), None, "{column}");
    }
}
