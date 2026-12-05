//! Every compact statement, sent as the Worker sends it, on the compact build of
//! `containers/mb-import/tests/test_pruned_mirror.sql`.

use super::*;
use crate::{popular_feed_history::COMPACT_ISRC_SQL, track_requests as tr};
use tokio_postgres::{config::Host, types::ToSql, types::Type, Config, NoTls};

const R1: &str = "00000000-0000-0000-0000-000000000001";
const R2: &str = "00000000-0000-0000-0000-000000000002";
const REC: &str = "10000000-0000-0000-0000-000000000001";
type Param<'a> = (&'a (dyn ToSql + Sync), Type);

fn ids(v: &Vec<String>) -> Param<'_> {
    (v, Type::TEXT_ARRAY)
}
fn text<'a>(v: &'a (dyn ToSql + Sync)) -> Param<'a> {
    (v, Type::TEXT)
}
fn int2<'a>(v: &'a (dyn ToSql + Sync)) -> Param<'a> {
    (v, Type::INT2)
}
fn int8(v: &i64) -> Param<'_> {
    (v, Type::INT8)
}

#[tokio::test]
async fn compact_statements_answer_from_the_packed_mirror() {
    let url = std::env::var("NNTUNE_TEST_DATABASE_URL").expect("the disposable compact mirror");
    let config: Config = url.parse().unwrap();
    assert_eq!(config.get_dbname(), Some("ts-nntunev2-ci-db"));
    assert!(matches!(config.get_hosts(), [Host::Tcp(host)] if host == "127.0.0.1"));
    assert!(config.get_hostaddrs().is_empty());
    let (db, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(async move { connection.await.unwrap() });

    let list = |v: &[&str]| v.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    let (both, recs) = (list(&[R1, R2]), list(&[REC]));
    let pair_recs = list(&[REC; 2]);
    let search = tr::like_pattern("Reissue");
    let (ten, wide) = (10_i64, 200_i64);
    let (start, none): (Option<String>, Option<i16>) = (None, None);
    let (after, medium, track) = (Some(R1.to_string()), Some(1_i16), Some(0_i16));
    let (page, keyset) = (tracks(false), tracks(true));
    #[rustfmt::skip]
    macro_rules! keyed {
        ($r:expr, $m:expr, $t:expr) => { vec![ids(&both), ids(&pair_recs), text($r), int2($m), int2($t), int8(&ten)] };
    }
    let cases: Vec<(&str, Vec<Param>, usize)> = vec![
        (LAYOUT, vec![], 1),
        (LIBRARY_RECORDINGS, vec![ids(&recs)], 1),
        (LIBRARY_TRACKS, vec![ids(&both), ids(&recs)], 3),
        (LIBRARY_RELEASES, vec![ids(&both)], 2),
        (ARTISTS, vec![ids(&both), int8(&ten)], 1),
        (RELEASES, vec![ids(&both), int8(&ten)], 2),
        (RECORDING_DURATION, vec![text(&REC)], 1),
        (RELEASE, vec![text(&R2)], 1),
        (RELEASE_TRACKS, vec![text(&R2), ids(&recs), int8(&ten)], 2),
        (
            page.as_str(),
            vec![ids(&both), ids(&pair_recs), int8(&ten)],
            3,
        ),
        (keyset.as_str(), keyed!(&start, &none, &none), 3),
        (keyset.as_str(), keyed!(&after, &medium, &track), 2),
        (
            tr::COMPACT_SEARCH_SQL,
            vec![text(&search), int8(&ten), int8(&wide)],
            1,
        ),
        (
            tr::COMPACT_RELEASE_TRACKS_SQL,
            vec![text(&R2), int8(&ten)],
            2,
        ),
        (tr::COMPACT_RECORDING_TARGET_SQL, vec![text(&REC)], 1),
        (COMPACT_ISRC_SQL, vec![text(&"USABC2400001")], 2),
    ];
    for (sql, params, expected) in cases {
        let rows = db.query_typed(sql, &params).await.unwrap();
        assert_eq!(rows.len(), expected, "{sql}");
        match sql {
            LAYOUT => assert!(!rows[0].get::<_, bool>(0), "no cutover marker yet"),
            RECORDING_DURATION => assert_eq!(rows[0].get::<_, Option<i32>>(0), Some(1000)),
            RELEASE => assert_eq!(rows[0].get::<_, String>("title"), "Reissue"),
            _ => {}
        }
    }
}
