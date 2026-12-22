//! Both mirror layouts, through the Worker's own reads, over one packed synthetic mirror
//! (`tests/fixtures/compact_worker_parity.sql`).

use super::compact::{self, Mirror};
use super::*;
use tokio_postgres::{config::Host, types::Type, Client, Config, NoTls, Row};

const ABSENT: &str = "0ff00000-0000-4000-8000-000000000000";

/// Each read with the most rows it may answer. The fixture reaches every limit.
fn reads() -> [([&'static str; 2], usize); 14] {
    [
        (compact::lookup(Kind::Artist), 1),
        (compact::lookup(Kind::Release), 1),
        (compact::lookup(Kind::Recording), 1),
        (compact::RELEASE_EXISTS, 1),
        (compact::RELEASE_RECORDINGS, RELEASE_RECORDINGS_LIMIT),
        (compact::RELEASE_GROUP_OF, 1),
        (compact::GROUP_EXISTS, 1),
        (compact::GROUP_LOOKUP, 1),
        (compact::GROUP_RELEASES, GROUP_RELEASES_LIMIT),
        (compact::ARTIST_EXISTS, 1),
        (compact::ARTIST_URLS, ARTIST_URLS_LIMIT),
        (compact::RECORDING_EXISTS, 1),
        (compact::RECORDING_VIDEOS, RECORDING_VIDEOS_LIMIT),
        (compact::RECORDING_ISRCS, RECORDING_ISRCS_LIMIT),
    ]
}

async fn connect(setup: &str) -> Client {
    let url = std::env::var("NNTUNE_TEST_COMPACT_WORKER_DATABASE_URL")
        .expect("prepare_migrated_stores.sh builds the packed mirror");
    let config: Config = url.parse().unwrap();
    assert_eq!(config.get_dbname(), Some("ts-nntunev2-worker-db"));
    assert!(config.get_hostaddrs().is_empty());
    assert!(matches!(config.get_hosts(), [Host::Tcp(host)] if host == "127.0.0.1"));
    let (client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    client.batch_execute(setup).await.unwrap();
    client
}

/// Column names and types, then values.
fn answer(rows: &[Row]) -> Vec<String> {
    let cell = |row: &Row, i: usize| match *row.columns()[i].type_() {
        Type::TEXT => format!("{:?}", row.get::<_, Option<String>>(i)),
        Type::INT2 => format!("{:?}", row.get::<_, Option<i16>>(i)),
        Type::INT4 => format!("{:?}", row.get::<_, Option<i32>>(i)),
        Type::FLOAT4 => format!("{:?}", row.get::<_, Option<f32>>(i)),
        ref other => panic!("no decoder reads {other}"),
    };
    rows.iter()
        .map(|row| {
            let named = row.columns().iter().enumerate();
            let cells = named.map(|(i, column)| {
                format!("{} {}={}", column.name(), column.type_(), cell(row, i))
            });
            cells.collect::<Vec<_>>().join(" ")
        })
        .collect()
}

/// Every read of every named entity and of a missing one, then every search page and tier.
async fn read_all(ids: &[String]) -> Vec<(String, Vec<String>)> {
    let mut mirror = Mirror::open(connect("SET ROLE worker_reader").await)
        .await
        .unwrap();
    let mut read = Vec::new();
    for (sql, most) in reads() {
        let mut longest = 0;
        for id in ids {
            let rows = mirror.query(sql, &[&id.as_str()]).await.unwrap();
            longest = longest.max(rows.len());
            read.push((format!("{id} {}", sql[0]), answer(&rows)));
        }
        assert_eq!(longest, most, "{}", sql[0]);
    }
    for kind in [Kind::Artist, Kind::Release, Kind::Recording] {
        // main's packer lets a score of exactly 0.7 into the 0.7 tier (#3284). No label has one here.
        for q in [
            "nightfall",
            "night",
            "edition 3",
            "part 105",
            "été",
            "absent",
        ] {
            for (limit, offset) in [(1, 0), (3, 1), (25, 0), (25, 1000)] {
                let sql = mirror.pick(compact::search(kind, limit, offset));
                for floor in SEARCH_SIMILARITY_TIERS {
                    let tx = mirror.build_transaction().start().await.unwrap();
                    tx.batch_execute(&search_floor_sql(floor)).await.unwrap();
                    let rows = tx.query(sql.as_str(), &[&q]).await.unwrap();
                    let page = format!("{kind:?} {q} {limit} {offset} {floor}");
                    read.push((page, answer(&rows)));
                }
            }
        }
    }
    read
}

#[tokio::test]
#[ignore = "run by prepare_migrated_stores.sh against its disposable clone"]
async fn layouts_answer_alike_and_dropping_the_marker_rolls_back() {
    let owner = connect("").await;
    let named = owner
        .query(
            "SELECT mbid::text FROM (SELECT mbid FROM mb_artist UNION ALL SELECT mbid FROM mb_release_group
             UNION ALL SELECT mbid FROM mb_release UNION ALL SELECT mbid FROM mb_recording) every
             WHERE right(mbid::text, 12)::int < 100 ORDER BY mbid",
            &[],
        )
        .await
        .unwrap();
    let mut ids: Vec<String> = named.iter().map(|row| row.get(0)).collect();
    assert_eq!(ids.len(), 17);
    ids.push(ABSENT.into());
    let rows = read_all(&ids).await;

    // A read still on the row layout now fails instead of agreeing by accident.
    owner
        .batch_execute(
            "CREATE TABLE mb_pruned.mb_cutover_active (singleton boolean PRIMARY KEY);
             GRANT USAGE ON SCHEMA mb_pruned TO worker_reader;
             GRANT SELECT ON ALL TABLES IN SCHEMA mb_pruned TO worker_reader;
             REVOKE SELECT ON ALL TABLES IN SCHEMA public FROM worker_reader",
        )
        .await
        .unwrap();
    for (packed, rows) in read_all(&ids).await.iter().zip(&rows) {
        assert_eq!(packed, rows);
    }

    owner
        .batch_execute(
            "GRANT SELECT ON ALL TABLES IN SCHEMA public TO worker_reader;
             REVOKE ALL ON SCHEMA mb_pruned FROM worker_reader;
             DROP TABLE mb_pruned.mb_cutover_active",
        )
        .await
        .unwrap();
    assert_eq!(read_all(&ids).await, rows);
}
