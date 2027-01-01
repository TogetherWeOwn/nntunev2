use std::net::SocketAddr;

use nntune_stream::cache::ContentCache;
use nntune_stream::grant;
use nntune_stream::meter::{MemoryMeter, MeterEvent, MeterKind};
use nntune_stream::play::{play, PlayError, PlayInput, StreamPool};
use nntune_stream::pool::Pool;

const SECRET: &[u8] = b"grant-rejection-acceptance-secret";
const NOW: u64 = 1_700_000_000;
const GOOD_EXP: u64 = NOW + 600;

const STEADY_KINDS: [MeterKind; 6] = [
    MeterKind::PlayStart,
    MeterKind::CacheHit,
    MeterKind::CacheMiss,
    MeterKind::BytesServed,
    MeterKind::PrefetchEnqueued,
    MeterKind::ProviderError,
];

const REJECTION_KINDS: [MeterKind; 3] = [
    MeterKind::GrantRejectedExpired,
    MeterKind::GrantRejectedExcessiveExpiry,
    MeterKind::GrantRejectedWrongTrack,
];

fn play_input<'a>(token: &'a str, track_id: &'a str) -> PlayInput<'a> {
    PlayInput {
        trace_id: None,
        token,
        track_id,
        range: None,
        server_addr: "127.0.0.1:119"
            .parse::<SocketAddr>()
            .expect("valid loopback addr"),
        segments: &[],
        segment_ranges: None,
        cipher_key: 0,
        now_unix: NOW,
        up_next: None,
    }
}

fn events_of(meter: &MemoryMeter, kind: MeterKind) -> Vec<&MeterEvent> {
    meter.events.iter().filter(|e| e.kind == kind).collect()
}

fn assert_rejection_shape(event: &MeterEvent, expected_track: &str, token: &str, case: &str) {
    assert_eq!(
        event.track_id, expected_track,
        "{case}: rejection event must carry the requested track"
    );
    assert_eq!(
        event.user_id, "user-1",
        "{case}: rejection event must carry the granted user"
    );
    assert_eq!(event.bytes, 0, "{case}: rejection events serve no bytes");
    let debug = format!("{event:?} {:?}", event.kind);
    assert!(
        !debug.contains(token),
        "{case}: rejection event must not contain token material"
    );
    let secret = String::from_utf8_lossy(SECRET);
    assert!(
        !debug.contains(secret.as_ref()),
        "{case}: rejection event must not contain secret material"
    );
}

fn assert_rejection_has_no_side_effects(
    meter: &MemoryMeter,
    pool: &StreamPool,
    cache: &ContentCache,
    own_kind: MeterKind,
    case: &str,
) {
    for kind in STEADY_KINDS {
        assert!(
            events_of(meter, kind).is_empty(),
            "{case}: rejected play must not emit {kind:?}"
        );
    }
    for kind in REJECTION_KINDS {
        if kind != own_kind {
            assert!(
                events_of(meter, kind).is_empty(),
                "{case}: must not emit sibling rejection {kind:?}"
            );
        }
    }
    assert_eq!(
        pool.connects(),
        0,
        "{case}: rejected plays must not dial out"
    );
    assert_eq!(pool.in_use(), 0, "{case}: rejected plays hold no lease");
    assert!(
        !pool.quarantined(),
        "{case}: a grant rejection is not a provider outage"
    );
    assert!(
        cache.get_track("track-9").is_none() && cache.get_track("track-other").is_none(),
        "{case}: rejected plays cache nothing"
    );
}

#[test]
fn wrong_track_grant_rejection_emits_the_rejection_event() {
    let token = grant::issue("user-1", "track-9", GOOD_EXP, SECRET);
    let mut pool: StreamPool = Pool::new(4);
    let mut cache = ContentCache::new();
    let mut meter = MemoryMeter::default();
    let input = play_input(&token, "track-other");
    assert!(
        matches!(
            play(&mut pool, &mut cache, &mut meter, SECRET, &input),
            Err(PlayError::WrongTrack)
        ),
        "grant for another track must be WrongTrack"
    );
    let rejected = events_of(&meter, MeterKind::GrantRejectedWrongTrack);
    assert_eq!(
        rejected.len(),
        1,
        "exactly one wrong-track rejection event, got {:?}",
        meter.events
    );
    assert_rejection_shape(rejected[0], "track-other", &token, "wrong-track");
    assert_rejection_has_no_side_effects(
        &meter,
        &pool,
        &cache,
        MeterKind::GrantRejectedWrongTrack,
        "wrong-track",
    );
}

#[test]
fn accepted_grants_emit_nothing_new() {
    let mut pool: StreamPool = Pool::new(4);
    let mut cache = ContentCache::new();
    let mut meter = MemoryMeter::default();
    let plain = b"steady-state-audio".to_vec();
    cache.put_track_at("track-9", plain.clone(), NOW);

    let token = grant::issue("user-1", "track-9", GOOD_EXP, SECRET);
    let input = play_input(&token, "track-9");
    let resp = play(&mut pool, &mut cache, &mut meter, SECRET, &input).expect("valid grant plays");
    assert!(resp.cache_hit);
    let mut body = Vec::new();
    let mut stream = resp.stream;
    while let Some(chunk) = stream.by_ref().next() {
        body.extend_from_slice(&chunk);
    }
    assert_eq!(body, plain);
    stream
        .finalize(&mut pool, &mut cache, &mut meter)
        .expect("finalize");

    for kind in REJECTION_KINDS {
        assert!(
            events_of(&meter, kind).is_empty(),
            "steady-state accept must not emit {kind:?}"
        );
    }
    assert!(
        !events_of(&meter, MeterKind::PlayStart).is_empty(),
        "accept still meters PlayStart"
    );
    assert!(
        !events_of(&meter, MeterKind::CacheHit).is_empty(),
        "accept still meters CacheHit"
    );
    assert!(
        !events_of(&meter, MeterKind::BytesServed).is_empty(),
        "accept still meters BytesServed"
    );
}
