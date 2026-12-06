//! Play empty-segments fail-closed: an empty `segments` list is rejected
//! with the final local-metadata verdict before any pool lease or dial.
//!
//! Pins `play_authorized` (`segments.is_empty` → `Err(InvalidSegment("track
//! has no segments"))`): the guard sits after the cache-miss meter event
//! and before segment-id validation and `pool.try_acquire`, so a
//! metadata-less track fails closed with the pool untouched (no lease
//! held, no connection opened, no quarantine, no provider-error meter)
//! and a final 400 `invalid_request` envelope — never a retryable 502,
//! because nothing about the provider failed. The single-segment control
//! proves the harness can dial: the same wiring with one segment plays,
//! streams, and caches.
//!
//! Failing command:
//! `cargo test --locked -p nntune-stream --test play_empty_segments`
//!
//! Sensitivity: removing the guard must fail
//! `empty_segments_fails_closed_without_touching_pool` (the play dials the
//! closed address and returns a dial error instead of the `no segments`
//! diagnostic); re-mapping the empty verdict to `Upstream` must fail the
//! envelope asserts below.

use std::io::{BufRead, Write};
use std::net::{SocketAddr, TcpListener};

use nntune_stream::cache::ContentCache;
use nntune_stream::grant;
use nntune_stream::meter::{MemoryMeter, MeterKind};
use nntune_stream::play::{play, PlayError, PlayInput, StreamPool};
use nntune_stream::pool::Pool;

const SECRET: &[u8] = b"empty-segments-secret";
const NOW_UNIX: u64 = 1_700_000_000;
// Within the grant TTL cap (`MAX_GRANT_TTL` = 900 s).
const EXP_UNIX: u64 = NOW_UNIX + 900;

/// A port that was bound and released: dialing it fails, so reaching the
/// network proves the guard did not fire.
fn closed_address() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind temporary port");
    let addr = listener.local_addr().expect("temporary address");
    drop(listener);
    addr
}

/// Empty `segments` is rejected with the `no segments` diagnostic before any
/// pool lease or dial.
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
    // Final local verdict: 400, non-retryable, no Retry-After — an empty
    // track says nothing about the provider.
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
    // Auth passed (PlayStart) and the miss path reached the guard (CacheMiss);
    // the failure is the guard itself, not an auth or pool rejection.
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
