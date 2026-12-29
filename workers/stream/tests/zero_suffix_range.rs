use std::net::SocketAddr;

use nntune_stream::cache::ContentCache;
use nntune_stream::grant;
use nntune_stream::meter::MemoryMeter;
use nntune_stream::play::{play, PlayError, PlayInput, PlayResponse, PlayStream, StreamPool};
use nntune_stream::pool::Pool;
use nntune_stream::range::{parse, ByteRange, RangeOutcome};

const SECRET: &[u8] = b"zero-suffix-range-secret";
const NOW_UNIX: u64 = 1_700_000_000;
const EXP_UNIX: u64 = NOW_UNIX + 900;
const BODY_LEN: usize = 100;

fn body() -> Vec<u8> {
    (0..BODY_LEN as u8).collect()
}

#[test]
fn zero_suffix_on_nonempty_body_is_unsatisfiable() {
    for (header, expected) in [
        ("bytes=-0", RangeOutcome::Unsatisfiable),
        ("bytes=-00", RangeOutcome::Unsatisfiable),
        (
            "bytes=-01",
            RangeOutcome::Partial(ByteRange { start: 99, end: 99 }),
        ),
    ] {
        assert_eq!(parse(Some(header), BODY_LEN as u64), expected, "{header}");
    }
    assert_eq!(parse(Some("bytes=-0"), 1), RangeOutcome::Unsatisfiable);
}

struct Rig {
    pool: StreamPool,
    cache: ContentCache,
    meter: MemoryMeter,
}

impl Rig {
    fn seeded(track: &str, plaintext: Vec<u8>) -> Self {
        let mut cache = ContentCache::new();
        cache.put_track_at(track, plaintext, NOW_UNIX);
        Self {
            pool: Pool::new(1),
            cache,
            meter: MemoryMeter::default(),
        }
    }

    fn play_range(&mut self, track: &str, range: Option<&str>) -> Result<PlayResponse, PlayError> {
        let token = grant::issue("u1", track, EXP_UNIX, SECRET);
        let addr: SocketAddr = "127.0.0.1:119".parse().expect("dummy addr");
        let input = PlayInput {
            trace_id: None,
            token: &token,
            track_id: track,
            range,
            server_addr: addr,
            segments: &[],
            segment_ranges: None,
            cipher_key: 0,
            now_unix: NOW_UNIX,
            up_next: None,
        };
        play(
            &mut self.pool,
            &mut self.cache,
            &mut self.meter,
            SECRET,
            &input,
        )
    }

    fn drain(&mut self, mut stream: PlayStream) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in stream.by_ref() {
            out.extend_from_slice(&chunk);
        }
        stream
            .finalize(&mut self.pool, &mut self.cache, &mut self.meter)
            .expect("finalize cached play");
        out
    }
}

#[test]
fn cached_play_zero_suffix_surfaces_existing_416() {
    let mut rig = Rig::seeded("track-zs", body());
    let err = match rig.play_range("track-zs", Some("bytes=-0")) {
        Ok(resp) => panic!(
            "bytes=-0 on a cached nonempty track must not produce a successful \
             stream response (got status {}, body_len {})",
            resp.status, resp.body_len
        ),
        Err(err) => err,
    };
    assert_eq!(err, PlayError::RangeUnsatisfiable);
    assert_eq!(err.http_status(), 416);
    let api = err.api_error();
    assert_eq!(api.code, "range_not_satisfiable");
    assert_eq!(api.status, 416);
    assert!(!api.retryable, "a 416 is not retryable");
}

#[test]
fn cached_play_open_range_and_malformed_fallback_unchanged() {
    let plain = body();
    let mut rig = Rig::seeded("track-zs", plain.clone());

    let resp = rig
        .play_range("track-zs", Some("bytes=10-"))
        .expect("open range serves");
    assert_eq!(resp.status, 206);
    assert_eq!(
        resp.content_range.as_deref(),
        Some(format!("bytes 10-99/{BODY_LEN}").as_str())
    );
    let served = rig.drain(resp.stream);
    assert_eq!(served, &plain[10..]);

    for header in ["bytes=abc-def", "bytes=0-10,20-30"] {
        let resp = rig
            .play_range("track-zs", Some(header))
            .unwrap_or_else(|e| panic!("{header} keeps full-body fallback, got {e:?}"));
        assert_eq!(resp.status, 200, "{header} serves the full body");
        assert_eq!(resp.content_range, None);
        assert_eq!(resp.body_len, BODY_LEN as u64);
        let served = rig.drain(resp.stream);
        assert_eq!(served, plain, "{header} serves every byte");
    }
}
