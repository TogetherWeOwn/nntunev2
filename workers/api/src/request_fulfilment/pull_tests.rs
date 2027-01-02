use futures_util::stream::{self, Stream, StreamExt};
use nntune_music_source::transport::Method;
use nntune_music_source::{MusicSourceConfig, SignedLink};

use super::fixtures::block_on;
use super::{download_request, held_to, verify_stream, HandoffError, VerifiedFile, MAX_FILE_BYTES};

pub(super) const NOW: u64 = 1_000_000;
pub(super) const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

pub(super) fn config(base: &str) -> MusicSourceConfig {
    MusicSourceConfig::from_settings(base, "k-1").unwrap()
}

pub(super) fn link(url: &str) -> SignedLink {
    let expires_at_unix = NOW + 60;
    SignedLink {
        url: url.into(),
        expires_at_unix,
    }
}

pub(super) fn code<T>(r: Result<T, HandoffError>) -> (&'static str, bool) {
    let e = r.err().expect("a refusal");
    (e.code, e.retryable)
}

#[test]
fn download_request_stays_on_the_source_origin_while_the_link_lives() {
    let api = config("https://src.example/api");
    let ok = download_request(&api, &link("https://src.example/f/1?sig=z"), NOW).unwrap();
    assert_eq!(
        (ok.method, ok.url.as_str()),
        (Method::Get, "https://src.example/f/1?sig=z")
    );
    assert_eq!(
        ok.headers,
        [("authorization".to_owned(), "Bearer k-1".to_owned())]
    );
    assert!(ok.body.is_none());
    let port = config("https://src.example:443");
    assert!(download_request(&port, &link("https://src.example/f"), NOW).is_ok());
    let expired = download_request(&api, &link("https://src.example/f"), NOW + 60);
    assert_eq!(code(expired), ("link_expired", true));
    let overlong = download_request(&api, &link("https://src.example/f"), NOW - 901);
    assert_eq!(code(overlong), ("link_unusable", false));
    for url in [
        "https://src.example.evil/f",
        "https://src.example@evil/f",
        "https://user:pw@src.example/f",
        "https://:pw@src.example/f",
        "https://src.example:8443/f",
        "http://src.example/f",
        "https://evil/https://src.example/f",
        "https://src.example/f#x",
        "https://src.example/f\\..",
        "https://src.example/f\u{e9}",
    ] {
        let off = download_request(&api, &link(url), NOW);
        assert_eq!(code(off), ("link_off_origin", false), "{url}");
    }
}

pub(super) fn body(chunks: &[&str]) -> impl Stream<Item = Result<Vec<u8>, ()>> {
    let owned: Vec<_> = chunks.iter().map(|c| Ok(c.as_bytes().to_vec())).collect();
    stream::iter(owned)
}

#[test]
fn verify_stream_measures_length_and_digest_and_stops_at_an_overrun() {
    let ok = block_on(verify_stream(body(&["a", "bc"]), 3, None)).unwrap();
    assert_eq!((ok.bytes, ok.sha256.as_str()), (3, ABC));
    let r = block_on(verify_stream(body(&["ab", "cd"]), 3, None));
    assert_eq!(code(r), ("file_size_mismatch", false));
    let r = block_on(verify_stream(body(&["ab"]), 3, None));
    assert_eq!(code(r), ("download_short", true));
    let overrun = body(&["abcd"]).chain(stream::iter([Err(())]));
    let r = block_on(verify_stream(overrun, 3, None));
    assert_eq!(
        code(r),
        ("file_size_mismatch", false),
        "stops at the overrun"
    );
    for n in [0, MAX_FILE_BYTES + 1] {
        let r = block_on(verify_stream(body(&["abc"]), n, None));
        assert_eq!(code(r), ("file_size_refused", false));
    }
    let cut = stream::iter([Ok(b"a".to_vec()), Err(())]);
    let r = block_on(verify_stream(cut, 3, None));
    assert_eq!(code(r), ("download_interrupted", true));
}

#[test]
fn pass_two_is_held_to_the_verified_bytes() {
    let verified = VerifiedFile {
        bytes: 3,
        sha256: ABC.into(),
    };
    let held = |chunks: &[&str]| block_on(held_to(body(chunks), &verified).collect::<Vec<_>>());
    assert_eq!(held(&["ab", "c"]), [Ok(b"ab".to_vec()), Ok(b"c".to_vec())]);
    for (chunks, oks) in [
        (&["abcd"][..], 0),
        (&["ab"], 1),
        (&["abd"], 1),
        (&["a", "bc", "d"], 2),
    ] {
        let got = held(chunks);
        assert_eq!(got.last(), Some(&Err(())), "{chunks:?}");
        assert_eq!(got.iter().filter(|c| c.is_ok()).count(), oks, "{chunks:?}");
    }
    let cut = stream::iter([Ok(b"a".to_vec()), Err(())]);
    assert_eq!(
        block_on(held_to(cut, &verified).collect::<Vec<_>>()).last(),
        Some(&Err(()))
    );
}

#[test]
fn a_chunk_that_would_overrun_is_refused_before_it_is_hashed() {
    let mut meter = super::pull::Meter::new(3);
    assert!(meter.take(b"ab"));
    assert!(!meter.take(b"cd"), "an overrun is refused");
    assert!(meter.take(b"c"), "and left uncounted");
    assert_eq!(meter.finish().as_deref(), Some(ABC), "and unhashed");
}
