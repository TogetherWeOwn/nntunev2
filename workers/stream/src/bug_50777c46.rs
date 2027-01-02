use crate::cache::ContentCache;
use crate::delivered::VecDeliveredSink;
use crate::grant;
use crate::meter::MemoryMeter;
use crate::play::StreamPool;
use crate::play_route::{
    serve_play, MemoryManifestStore, PlayRouteOutcome, PlayRouteRequest, PlayRouteServe,
    TrackManifest,
};
use nntune_test_nntp::{ServerConfig, TestNntpServer};

fn header<'a>(response: &'a PlayRouteServe, name: &str) -> &'a str {
    response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("missing {name}"))
        .1
        .as_str()
}

async fn replay_after_overlapping_misses(older_finishes_last: bool) -> (String, String, bool) {
    let mut config = ServerConfig::for_test();
    config.require_auth = false;
    let article = config.articles[0].clone();
    let server = TestNntpServer::spawn(config).await;

    tokio::task::spawn_blocking(move || {
        let mut manifests = MemoryManifestStore::default();
        manifests.insert(
            "track",
            TrackManifest {
                segments: vec![article.message_id.trim_matches(['<', '>']).to_owned()],
                segment_ranges: None,
                cipher_key: 0,
            },
        );
        let request = PlayRouteRequest {
            track_id: "track".into(),
            token: Some(grant::issue_v2_at(
                "user", "track", "play", 1, 1_000, 900, b"s",
            )),
            range: None,
            trace_id: None,
        };
        let mut pool = StreamPool::new(2);
        let mut cache = ContentCache::new();
        let mut meter = MemoryMeter::default();
        let mut sink = VecDeliveredSink::default();
        let get =
            |now, pool: &mut StreamPool, cache: &mut ContentCache, meter: &mut MemoryMeter| {
                let mut response = match serve_play(
                    pool,
                    cache,
                    meter,
                    b"s",
                    &manifests,
                    server.addr(),
                    now,
                    &request,
                ) {
                    PlayRouteOutcome::Serve(response) => response,
                    PlayRouteOutcome::Refuse(error) => panic!("play refused: {error:?}"),
                };
                assert_eq!(response.status, 200);
                assert_eq!(
                    response.play.by_ref().flatten().collect::<Vec<_>>(),
                    article.payload
                );
                response
            };

        let older = get(1_000, &mut pool, &mut cache, &mut meter);
        let newer = get(1_001, &mut pool, &mut cache, &mut meter);
        for response in [&older, &newer] {
            assert_eq!(header(response, "Cache-Status"), "MISS");
        }
        let order = if older_finishes_last {
            [newer, older]
        } else {
            [older, newer]
        };
        for response in order {
            response
                .play
                .finish(&mut pool, &mut cache, &mut meter, &mut sink)
                .unwrap();
        }

        let replay = get(1_301, &mut pool, &mut cache, &mut meter);
        let result = (
            header(&replay, "Cache-Status").to_owned(),
            header(&replay, "Age").to_owned(),
            replay.needs_revalidate,
        );
        replay
            .play
            .finish(&mut pool, &mut cache, &mut meter, &mut sink)
            .unwrap();
        result
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn control_in_order_plays_are_fresh_300_seconds_after_the_second_fetch() {
    assert_eq!(
        replay_after_overlapping_misses(false).await,
        ("HIT".into(), "300".into(), false)
    );
}

/// bug 50777c46: A late first play should leave the second fetch fresh for 300 seconds.
#[tokio::test]
async fn bug_50777c46_a_late_first_play_should_leave_the_second_fetch_fresh_for_300_seconds() {
    assert_eq!(
        replay_after_overlapping_misses(true).await,
        ("HIT".into(), "300".into(), false),
        "bug 50777c46"
    );
}
