use std::cell::{Cell, RefCell};

use futures_util::stream::{LocalBoxStream, Stream, StreamExt};
use nntune_music_source::transport::HttpRequest;

use super::fixtures::block_on;
use super::pull_tests::{body, code, config, link, ABC, NOW};
use super::{
    ticket_for, Download, FileProgress, FileStatus, HandoffError, IngestHandoff, IngestSink,
    IngestStatus, PulledFile, Regrant, SinkFile, SourceHandoff, VerifiedFile, MAX_FILE_BYTES,
};
use nntune_music_source::SignedLink;

thread_local! {
    static CLOCK: Cell<u64> = const { Cell::new(NOW) };
}
fn clock() -> u64 {
    CLOCK.with(Cell::get)
}

/// Serves `bodies` last first, then `abc`; each transfer takes 65 s, longer
/// than the 60 s test grant.
#[derive(Default)]
struct FakeDownload {
    opened: RefCell<Vec<HttpRequest>>,
    bodies: RefCell<Vec<&'static [&'static str]>>,
}

impl Download for FakeDownload {
    type Body = LocalBoxStream<'static, Result<Vec<u8>, ()>>;
    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError> {
        self.opened.borrow_mut().push(request);
        CLOCK.with(|c| c.set(c.get() + 65));
        let next = self.bodies.borrow_mut().pop();
        Ok(body(next.unwrap_or(&["ab", "c"])).boxed_local())
    }
}

/// Grants `/f/2` for 60 s from `now`, or `stale` already expired.
#[derive(Default)]
struct FakeRegrant {
    asked: RefCell<Vec<String>>,
    stale: Cell<bool>,
}

impl Regrant for FakeRegrant {
    async fn regrant(
        &self,
        file: &PulledFile,
        now_unix: &dyn Fn() -> u64,
    ) -> Result<SignedLink, HandoffError> {
        let now = now_unix();
        self.asked.borrow_mut().push(file.request_id.clone());
        let mut fresh = link("https://src.example/f/2");
        fresh.expires_at_unix = if self.stale.get() { now } else { now + 60 };
        Ok(fresh)
    }
}

/// Aborts on a body error, as the contract requires.
#[derive(Default)]
struct FakeSink {
    accepted: RefCell<Vec<(String, VerifiedFile, Vec<u8>)>>,
    playing: RefCell<Option<String>>,
}

impl IngestSink for FakeSink {
    async fn ingest<B: Stream<Item = Result<Vec<u8>, ()>>>(
        &self,
        ticket: &str,
        _file: SinkFile<'_>,
        verified: &VerifiedFile,
        body: B,
    ) -> Result<(), HandoffError> {
        let chunks: Vec<_> = body.collect().await;
        let seen: Vec<u8> = chunks.iter().flatten().flatten().copied().collect();
        assert!(seen.len() <= 3, "an overrun never reaches the sink");
        if chunks.iter().any(Result::is_err) {
            return Err(HandoffError {
                retryable: true,
                code: "body_differs",
            });
        }
        let entry = (ticket.to_owned(), verified.clone(), seen);
        self.accepted.borrow_mut().push(entry);
        Ok(())
    }
    async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError> {
        let known = self.accepted.borrow().iter().any(|(t, ..)| t == ticket);
        Ok(known.then_some(IngestStatus::Pending))
    }
    async fn serving(&self, _file: SinkFile<'_>) -> Result<Option<String>, HandoffError> {
        Ok(self.playing.borrow().clone())
    }
    async fn adopt_twin(
        &self,
        ticket: &str,
        _file: SinkFile<'_>,
        verified: &VerifiedFile,
    ) -> Result<Option<String>, HandoffError> {
        let twin = self
            .accepted
            .borrow()
            .iter()
            .find(|(_, v, _)| v == verified)
            .cloned();
        let adopted = twin.map(|(_, v, bytes)| (ticket.to_owned(), v, bytes));
        Ok(adopted.map(|entry| {
            self.accepted.borrow_mut().push(entry);
            ticket.to_owned()
        }))
    }
}

type Handoff = SourceHandoff<FakeDownload, FakeRegrant, FakeSink, fn() -> u64>;

fn handoff() -> Handoff {
    let (download, regrant, sink) = Default::default();
    SourceHandoff {
        config: config("https://src.example/api"),
        download,
        regrant,
        sink,
        now_unix: clock,
    }
}

fn pulled(request: &str, file: &str, bytes: Option<u64>, sha256: Option<&str>) -> PulledFile {
    let (file_id, sha256) = (file.into(), sha256.map(Into::into));
    let (isrc, disc_number, track_number, recording_mbid, ticket) = Default::default();
    let status = FileStatus::Pending;
    let mut first = link("https://src.example/f/1");
    first.expires_at_unix = clock() + 60;
    PulledFile {
        request_id: request.into(),
        source_job_id: "sj-1".into(),
        link: first,
        file: FileProgress {
            file_id,
            isrc,
            disc_number,
            track_number,
            bytes,
            sha256,
            recording_mbid,
            ticket,
            status,
        },
        release_mbid: None,
    }
}

#[test]
fn submit_verifies_then_streams_into_the_sink_once_per_request_file() {
    let h = handoff();
    let opened = || h.download.opened.borrow().len();
    let file = pulled("r-1", "f-1", Some(3), Some(&ABC.to_ascii_uppercase()));
    let ticket = block_on(h.submit(&file)).unwrap();
    assert_eq!((ticket.as_str(), opened()), (ticket_for(&file).as_str(), 2));
    let urls: Vec<_> = h
        .download
        .opened
        .borrow()
        .iter()
        .map(|r| r.url.clone())
        .collect();
    assert_eq!(urls, ["https://src.example/f/1", "https://src.example/f/2"]);
    assert_eq!(
        *h.regrant.asked.borrow(),
        ["r-1"],
        "pass two outlives the first grant"
    );
    let verified = VerifiedFile {
        bytes: 3,
        sha256: ABC.into(),
    };
    assert_eq!(
        *h.sink.accepted.borrow(),
        [(ticket.clone(), verified, b"abc".to_vec())]
    );
    assert_eq!(block_on(h.submit(&file)), Ok(ticket.clone()));
    assert_eq!(opened(), 2, "a known ticket pulls nothing");
    assert_eq!(block_on(h.poll(&ticket)), Ok(IngestStatus::Pending));
    assert_eq!(code(block_on(h.poll("rf-x"))), ("unknown_ticket", false));
    let sibling = pulled("r-2", "f-1", Some(3), Some(ABC));
    let adopted = block_on(h.submit(&sibling)).unwrap();
    assert_eq!(
        (
            adopted == ticket_for(&sibling),
            opened(),
            h.sink.accepted.borrow().len()
        ),
        (true, 3, 2),
        "the same bytes publish under the sibling's own ticket after one verify pass"
    );
    h.sink.playing.replace(Some("rf-serving".into()));
    let other_master = pulled("r-3", "f-9", Some(3), None);
    assert_eq!(
        block_on(h.submit(&other_master)).as_deref(),
        Ok("rf-serving")
    );
    assert_eq!(
        opened(),
        3,
        "a track that already plays is never downloaded"
    );

    let tickets = [("r-1", "f-2"), ("r-2", "f-1"), ("r-1f", "-1")].map(|(r, f)| {
        let t = ticket_for(&pulled(r, f, None, None));
        assert!(t.starts_with("rf-") && t.len() == 35);
        t
    });
    assert!(!tickets.contains(&ticket) && tickets[0] != tickets[1] && tickets[1] != tickets[2]);
}

#[test]
fn submit_refuses_bad_sizes_and_digests_and_holds_pass_two_to_pass_one() {
    let h = handoff();
    let opened = || h.download.opened.borrow().len();
    for (bytes, want) in [(None, "file_size_unknown"), (Some(0), "file_size_refused")] {
        let r = block_on(h.submit(&pulled("r-9", "f-9", bytes, None)));
        assert_eq!((code(r), opened()), ((want, false), 0));
    }
    let r = block_on(h.submit(&pulled("r-9", "f-9", Some(MAX_FILE_BYTES + 1), None)));
    assert_eq!(
        (code(r), opened()),
        (("file_size_refused", false), 0),
        "before any GET"
    );
    let wrong = "00".repeat(32);
    let r = block_on(h.submit(&pulled("r-9", "f-9", Some(3), Some(&wrong))));
    assert_eq!((code(r), opened()), (("file_digest_mismatch", false), 1));
    for second in [&["abcd", "efgh"][..], &["ab"], &["abd"], &["a", "bc", "d"]] {
        *h.download.bodies.borrow_mut() = vec![second, &["abc"]];
        let r = block_on(h.submit(&pulled("r-9", "f-9", Some(3), None)));
        assert_eq!(code(r), ("body_differs", true), "{second:?}");
    }
    h.regrant.stale.set(true);
    let r = block_on(h.submit(&pulled("r-9", "f-9", Some(3), None)));
    assert_eq!(
        code(r),
        ("link_expired", true),
        "a stale regrant opens nothing"
    );
    assert!(h.sink.accepted.borrow().is_empty());
}
