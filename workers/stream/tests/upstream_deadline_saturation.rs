use std::net::{SocketAddr, TcpListener};
use std::time::{Duration, Instant};

use nntune_stream::cache::ContentCache;
use nntune_stream::grant;
use nntune_stream::meter::MemoryMeter;
use nntune_stream::nntp::{NntpClient, NntpError, UpstreamTimeouts};
use nntune_stream::play::{play_with_timeouts, PlayError, PlayInput};
use nntune_stream::pool::Pool;

const SECRET: &[u8] = b"deadline-saturation-pin";
const NOW_UNIX: u64 = 1_700_000_000;
const EXP_UNIX: u64 = NOW_UNIX + 900;

fn closed_address() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind temporary port");
    let addr = listener.local_addr().expect("temporary address");
    drop(listener);
    addr
}

fn assert_refused_dial(err: &NntpError) {
    match err {
        NntpError::Io(detail) => {
            assert!(
                !detail.contains("deadline"),
                "saturated deadline must yield the dial refusal, not a deadline failure, got {detail:?}"
            );
            assert!(
                detail.to_lowercase().contains("refused"),
                "dial must reach the closed port (connection refused), got {detail:?}"
            );
        }
        other => panic!("closed-port dial must be an I/O refusal, got {other:?}"),
    }
}

#[test]
fn max_durations_yield_dial_error_without_panic() {
    let addr = closed_address();
    let timeouts = UpstreamTimeouts::new(Duration::MAX, Duration::MAX);
    let started = Instant::now();
    let err = match NntpClient::connect_with_timeouts(&addr, timeouts) {
        Ok(_) => panic!("dialing a closed port must fail, not connect"),
        Err(err) => err,
    };
    let elapsed = started.elapsed();
    assert_refused_dial(&err);
    assert!(
        elapsed < Duration::from_secs(10),
        "a refused dial must fail fast instead of waiting out a saturated deadline, took {elapsed:?}"
    );
}

#[test]
fn play_path_max_durations_yield_upstream_error_without_panic() {
    let addr = closed_address();
    let timeouts = UpstreamTimeouts::new(Duration::MAX, Duration::MAX);
    let secret = SECRET;
    let token = grant::issue("user-1", "track-saturated", EXP_UNIX, secret);
    let mut pool = Pool::new(1);
    let mut cache = ContentCache::new();
    let mut meter = MemoryMeter::default();
    let segments = ["saturated-seg0@synthetic.test".to_string()];
    let input = PlayInput {
        trace_id: None,
        token: &token,
        track_id: "track-saturated",
        range: None,
        server_addr: addr,
        segments: &segments,
        segment_ranges: None,
        cipher_key: 0,
        now_unix: NOW_UNIX,
        up_next: None,
    };
    let started = Instant::now();
    let err = match play_with_timeouts(&mut pool, &mut cache, &mut meter, secret, &input, timeouts)
    {
        Ok(_) => panic!("play against a closed port must fail, not serve"),
        Err(err) => err,
    };
    let elapsed = started.elapsed();
    match &err {
        PlayError::Upstream(detail) => {
            assert!(
                !detail.contains("deadline"),
                "saturated play-path deadline must yield the dial refusal, not a deadline failure, got {detail:?}"
            );
            assert!(
                detail.to_lowercase().contains("refused"),
                "play-path dial must reach the closed port (connection refused), got {detail:?}"
            );
        }
        other => panic!(
            "saturated play-path budget must surface the dial failure as upstream, got {other:?}"
        ),
    };
    assert!(
        elapsed < Duration::from_secs(10),
        "a refused play-path dial must fail fast instead of waiting out a saturated deadline, took {elapsed:?}"
    );
    assert_eq!(pool.in_use(), 0, "failed play frees its slot");
}
