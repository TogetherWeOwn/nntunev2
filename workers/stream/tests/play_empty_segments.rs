use std::net::{SocketAddr, TcpListener};

use nntune_stream::cache::ContentCache;
use nntune_stream::grant;
use nntune_stream::meter::{MemoryMeter, MeterKind};
use nntune_stream::play::{play, PlayError, PlayInput, StreamPool};
use nntune_stream::pool::Pool;

const SECRET: &[u8] = b"empty-segments-secret";
const NOW_UNIX: u64 = 1_700_000_000;
const EXP_UNIX: u64 = NOW_UNIX + 900;

fn closed_address() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind temporary port");
    let addr = listener.local_addr().expect("temporary address");
    drop(listener);
    addr
}

#[test]
fn empty_segments_fails_closed_without_touching_pool() {
    let mut pool: StreamPool = Pool::new(4);
    let mut cache = ContentCache::new();
    let mut meter = MemoryMeter::default();
    let token = grant::issue("user-1", "track-empty", EXP_UNIX, SECRET);
    let empty: &[String] = &[];
    let input = PlayInput {
        trace_id: None,
        token: &token,
        track_id: "track-empty",
        range: None,
        server_addr: closed_address(),
        segments: empty,
        segment_ranges: None,
        cipher_key: 0,
        now_unix: NOW_UNIX,
        up_next: None,
    };

    let err = match play(&mut pool, &mut cache, &mut meter, SECRET, &input) {
        Ok(_) => panic!("empty segments must fail instead of playing"),
        Err(err) => err,
    };
    match &err {
        PlayError::InvalidSegment(detail) => assert!(
            detail.contains("no segments"),
            "empty segments must name the no-segments diagnostic, got {detail:?}"
        ),
        other => {
            panic!("empty segments must fail with the no-segments InvalidSegment, got {other:?}")
        }
    }
    assert_eq!(err.http_status(), 400);
    let envelope = err.api_error();
    assert_eq!(envelope.status, 400);
    assert_eq!(envelope.code, "invalid_request");
    assert!(!envelope.retryable);
    assert!(err.retry_after_header().is_none());

    assert_eq!(pool.in_use(), 0, "no lease may be held");
    assert_eq!(pool.connects(), 0, "no connection may be opened");
    assert_eq!(pool.reuses(), 0, "no warm reuse may be counted");
    assert!(
        !pool.quarantined(),
        "a refused play is not a provider failure"
    );
    assert!(
        cache.get_track("track-empty").is_none(),
        "a refused play must not cache the track"
    );
    assert!(meter.has_kind(MeterKind::PlayStart));
    assert!(meter.has_kind(MeterKind::CacheMiss));
    assert!(
        !meter.has_kind(MeterKind::ProviderError),
        "a refused play is not a provider failure"
    );
    assert!(
        !meter.has_kind(MeterKind::QuarantineEntered),
        "a refused play never quarantines"
    );
}
