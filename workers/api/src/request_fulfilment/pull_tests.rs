use std::cell::RefCell;

use futures_util::stream::{self, StreamExt};
use nntune_music_source::transport::{HttpRequest, Method};
use nntune_music_source::{MusicSourceConfig, SignedLink};

use super::fixtures::block_on;
use super::{
    download_request, ticket_for, verify_stream, Download, FileProgress, FileStatus, HandoffError,
    IngestHandoff, IngestSink, IngestStatus, PulledFile, SourceHandoff, VerifiedFile,
};

const NOW: u64 = 1_000_000;
/// SHA-256 of `abc`.
const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn config() -> MusicSourceConfig {
    MusicSourceConfig::from_settings("https://src.example/api", "k-1").unwrap()
}

fn link(url: &str) -> SignedLink {
    SignedLink {
        url: url.into(),
        expires_at_unix: NOW + 60,
    }
}

/// The request type has no `Debug` (it carries the key), so no `unwrap_err`.
fn code<T>(r: Result<T, HandoffError>) -> (&'static str, bool) {
    match r {
        Ok(_) => panic!("expected a refusal"),
        Err(e) => (e.code, e.retryable),
    }
}

#[test]
fn download_request_stays_on_the_source_origin_while_the_link_lives() {
    let ok = download_request(&config(), &link("https://src.example/f/1?sig=z"), NOW).unwrap();
    assert_eq!(
        (ok.method, ok.url.as_str()),
        (Method::Get, "https://src.example/f/1?sig=z")
    );
    assert_eq!(
        ok.headers,
        vec![("authorization".into(), "Bearer k-1".into())]
    );
    assert!(ok.body.is_none());
    let expired = download_request(&config(), &link("https://src.example/f"), NOW + 60);
    assert_eq!(code(expired), ("link_expired", true));
    for url in [
        "https://src.example.evil/f",
        "https://src.example@evil/f",
        "http://src.example/f",
        "https://evil/https://src.example/f",
        "https://src.example/f#x",
        "https://src.example/f\\..",
        "https://src.example/f\u{e9}",
        "https://src.example",
    ] {
        let off = download_request(&config(), &link(url), NOW);
        assert_eq!(code(off), ("link_off_origin", false), "{url}");
    }
}

fn body(chunks: &[&str]) -> impl futures_util::Stream<Item = Result<Vec<u8>, ()>> {
    let owned: Vec<_> = chunks.iter().map(|c| Ok(c.as_bytes().to_vec())).collect();
    stream::iter(owned)
}

#[test]
fn verify_stream_hashes_and_checks_length_and_any_declared_digest() {
    let ok = block_on(verify_stream(body(&["a", "bc"]), 3, None)).unwrap();
    assert_eq!((ok.bytes, ok.sha256.as_str()), (3, ABC));
    let upper = ABC.to_ascii_uppercase();
    assert!(block_on(verify_stream(body(&["abc"]), 3, Some(&upper))).is_ok());
    let wrong = block_on(verify_stream(body(&["abd"]), 3, Some(ABC)));
    assert_eq!(code(wrong), ("file_digest_mismatch", false));
    for chunks in [&["ab", "cd"][..], &["ab"][..]] {
        let r = block_on(verify_stream(body(chunks), 3, None));
        assert_eq!(code(r), ("file_size_mismatch", false));
    }
    let overrun = stream::iter([Ok(b"abcd".to_vec())]).chain(stream::iter([Err(())]));
    let r = block_on(verify_stream(overrun, 3, None));
    assert_eq!(
        code(r),
        ("file_size_mismatch", false),
        "stops at the overrun"
    );
    let cut = stream::iter([Ok(b"a".to_vec()), Err(())]);
    assert_eq!(
        code(block_on(verify_stream(cut, 3, None))),
        ("download_interrupted", true)
    );
    for n in [0, super::MAX_FILE_BYTES + 1] {
        let r = block_on(verify_stream(body(&[]), n, None));
        assert_eq!(code(r), ("file_size_refused", false));
    }
}

#[derive(Default)]
struct FakeDownload {
    opened: RefCell<Vec<HttpRequest>>,
}

impl Download for FakeDownload {
    type Body = futures_util::stream::LocalBoxStream<'static, Result<Vec<u8>, ()>>;
    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError> {
        self.opened.borrow_mut().push(request);
        Ok(body(&["ab", "c"]).boxed_local())
    }
}

#[derive(Default)]
struct FakeSink {
    accepted: RefCell<Vec<(String, VerifiedFile, Vec<u8>)>>,
}

impl IngestSink for FakeSink {
    async fn ingest<B: futures_util::Stream<Item = Result<Vec<u8>, ()>>>(
        &self,
        ticket: &str,
        _file: &PulledFile,
        verified: &VerifiedFile,
        body: B,
    ) -> Result<(), HandoffError> {
        let chunks: Vec<_> = body.collect().await;
        let bytes = chunks.into_iter().flat_map(Result::unwrap).collect();
        let entry = (ticket.to_owned(), verified.clone(), bytes);
        self.accepted.borrow_mut().push(entry);
        Ok(())
    }
    async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError> {
        let known = self.accepted.borrow().iter().any(|(t, ..)| t == ticket);
        Ok(known.then_some(IngestStatus::Pending))
    }
}

fn pulled(request: &str, file: &str, bytes: Option<u64>) -> PulledFile {
    PulledFile {
        request_id: request.into(),
        link: link("https://src.example/f/1"),
        file: FileProgress {
            file_id: file.into(),
            isrc: None,
            disc_number: Some(1),
            track_number: Some(1),
            bytes,
            sha256: None,
            recording_mbid: None,
            ticket: None,
            status: FileStatus::Pending,
        },
        release_mbid: None,
    }
}

#[test]
fn submit_verifies_then_streams_into_the_sink_once_per_request_file() {
    let handoff = SourceHandoff {
        config: config(),
        download: FakeDownload::default(),
        sink: FakeSink::default(),
        now_unix: || NOW,
    };
    let file = pulled("r-1", "f-1", Some(3));
    let ticket = block_on(handoff.submit(&file)).unwrap();
    assert_eq!(ticket, ticket_for(&file));
    assert_eq!(
        handoff.download.opened.borrow().len(),
        2,
        "verify pass, then ingest pass"
    );
    let verified = VerifiedFile {
        bytes: 3,
        sha256: ABC.into(),
    };
    assert_eq!(
        *handoff.sink.accepted.borrow(),
        [(ticket.clone(), verified, b"abc".to_vec())]
    );
    assert_eq!(block_on(handoff.submit(&file)), Ok(ticket.clone()));
    assert_eq!(
        handoff.download.opened.borrow().len(),
        2,
        "a known ticket pulls nothing"
    );
    assert_eq!(block_on(handoff.poll(&ticket)), Ok(IngestStatus::Pending));
    assert_eq!(
        code(block_on(handoff.poll("rf-x"))),
        ("unknown_ticket", false)
    );

    let unsized_file = pulled("r-1", "f-2", None);
    assert_eq!(
        code(block_on(handoff.submit(&unsized_file))),
        ("file_size_unknown", false)
    );
    let tickets = [("r-1", "f-2"), ("r-2", "f-1"), ("r-1f", "-1")].map(|(r, f)| {
        let t = ticket_for(&pulled(r, f, None));
        assert!(t.starts_with("rf-") && t.len() == 35);
        t
    });
    assert!(!tickets.contains(&ticket) && tickets[0] != tickets[1] && tickets[1] != tickets[2]);
}
