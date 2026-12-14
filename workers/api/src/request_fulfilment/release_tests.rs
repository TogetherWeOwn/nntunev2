//! Controlled releases for N6 to N8, N13, N15 and N16: a request publishes
//! a whole confirmed release, only after every file passes, and once.

use std::cell::RefCell;

use futures_util::stream::{self, LocalBoxStream, Stream, StreamExt};
use nntune_music_source::transport::HttpRequest;
use nntune_music_source::{
    FetchKind, FileId, JobFile, JobState, MatchBasis, MatchOutcome, SignedLink,
};

use super::fixtures::{block_on, deps, enqueue, isrc, recording, Deps, REC, REL};
use super::pull::verify_flac_stream;
use super::pull_tests::{code, config, link, NOW};
use super::*;

const TONE_A: &[u8] =
    include_bytes!("../../../../fixtures/synthetic-flac/private-staging/tone-a.flac");
const TONE_B: &[u8] =
    include_bytes!("../../../../fixtures/synthetic-flac/private-staging/tone-b.flac");

fn verified(bytes: &[u8]) -> Result<VerifiedFile, HandoffError> {
    let body = stream::iter(bytes.chunks(4096).map(|c| Ok::<_, ()>(c.to_vec())));
    block_on(verify_flac_stream(body, bytes.len() as u64, None))
}

#[test]
fn only_byte_identical_flac_shares_a_key_and_equal_length_never_does() {
    let a = verified(TONE_A).unwrap();
    assert_eq!(verified(TONE_A).unwrap(), a);
    // Tone B lasts exactly as long as tone A (617,400 samples at 44.1 kHz).
    let b = verified(TONE_B).unwrap();
    assert_ne!(b.sha256, a.sha256);
    // Same audio under another tag, as a clean and an explicit edition can be:
    // not proven identical, so it keeps its own object.
    let mut retagged = TONE_A.to_vec();
    assert_eq!(&retagged[50..56], b"ffmpeg");
    retagged[50] = b'F';
    assert_ne!(verified(&retagged).unwrap().sha256, a.sha256);
    let mut damaged = TONE_A.to_vec();
    let middle = damaged.len() / 2;
    damaged[middle] ^= 0xff;
    assert_eq!(code(verified(&damaged)), ("fulfilment_invalid_flac", false));
}

fn confirmed_on_release() -> Deps {
    deps(MatchOutcome::Match {
        release_mbid: REL.into(),
        recording_mbid: REC.into(),
        medium_no: 1,
        track_no: 1,
    })
}

fn file(id: &str, disc: u32, track: u32) -> JobFile {
    JobFile {
        file_id: FileId::parse(id).unwrap(),
        isrc: Some(isrc(track)),
        upc: None,
        disc_number: Some(disc),
        track_number: Some(track),
        duration_ms: Some(200_000),
        bytes: Some(1024),
        sha256: None,
    }
}

fn delivered(d: &Deps, files: Vec<JobFile>) {
    let mut jobs = d.source.jobs.borrow_mut();
    jobs.get_mut("sj-r1").unwrap().state = JobState::Completed { files };
}

fn state(d: &Deps) -> State {
    d.store.job("r1").unwrap().state
}

#[test]
fn a_song_request_brings_in_its_confirmed_ep_and_publishes_after_every_file_passes() {
    let d = confirmed_on_release();
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    let started: Vec<_> = d.source.started.borrow().iter().map(|r| r.kind).collect();
    assert_eq!(started, [FetchKind::Album]);
    let ep = (1..=4).map(|n| file(&format!("f{n}"), 1, n)).collect();
    delivered(&d, ep);
    let mut at = POLL_SECS;
    while d.ingest.checked.borrow().len() < 4 {
        block_on(run_tick(&d, at)).unwrap();
        assert!(
            d.ingest.submitted.borrow().is_empty(),
            "published before every file passed"
        );
        at += 1;
    }
    while state(&d) != State::Playable {
        block_on(run_tick(&d, at)).unwrap();
        at += 1;
        assert!(at < 20 * POLL_SECS, "{:?}", state(&d));
    }
    assert_eq!(d.ingest.submitted.borrow().len(), 4);
    assert_eq!(d.store.fulfilled(), ["r1"]);
}

#[test]
fn a_confirmed_single_is_a_complete_release() {
    let d = confirmed_on_release();
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    delivered(&d, vec![file("f1", 1, 1)]);
    for at in 1..4 {
        block_on(run_tick(&d, POLL_SECS * at)).unwrap();
    }
    assert_eq!(state(&d), State::Playable);
    assert_eq!(d.store.notices(), ["r1"]);
}

#[test]
fn one_file_failing_its_check_publishes_nothing_from_the_release() {
    let mut d = confirmed_on_release();
    d.ingest.invalid = vec!["f3".into()];
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    delivered(&d, (1..=4).map(|n| file(&format!("f{n}"), 1, n)).collect());
    for at in 1..6 {
        block_on(run_tick(&d, POLL_SECS * at)).unwrap();
    }
    let reason = "fulfilment_invalid_flac".to_string();
    assert_eq!(state(&d), State::Failed { reason });
    assert!(d.ingest.submitted.borrow().is_empty());
    assert!(d.store.fulfilled().is_empty() && d.store.notices().is_empty());
}

#[test]
fn a_publication_stopped_midway_leaves_every_new_track_held_and_a_replay_releases_them_once() {
    let d = confirmed_on_release();
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    // Publication stops after two of four tracks: the third cannot be stored yet.
    d.ingest.reserved.borrow_mut().push("f3".into());
    delivered(&d, (1..=4).map(|n| file(&format!("f{n}"), 1, n)).collect());
    let mut at = POLL_SECS;
    while d.ingest.submitted.borrow().len() < 2 {
        block_on(run_tick(&d, at)).unwrap();
        at += 1;
        assert!(at < 4 * POLL_SECS);
    }
    block_on(run_tick(&d, at)).unwrap();
    let stored: Vec<_> = d
        .ingest
        .submitted
        .borrow()
        .iter()
        .map(|f| f.file.file_id.clone())
        .collect();
    assert_eq!(stored, ["f1", "f2", "f4"]);
    assert!(
        d.ingest.released.borrow().is_empty(),
        "a partial release played"
    );
    assert!(d.store.fulfilled().is_empty());

    d.ingest.reserved.borrow_mut().clear();
    while state(&d) != State::Playable {
        at += POLL_SECS;
        block_on(run_tick(&d, at)).unwrap();
        assert!(at < 4 * 3600, "{:?}", state(&d));
    }
    block_on(run_tick(&d, at + POLL_SECS)).unwrap();
    let all: Vec<_> = (1..=4).map(|n| format!("r1:f{n}")).collect();
    assert_eq!(*d.ingest.released.borrow(), all);
    assert_eq!(
        d.ingest.submitted.borrow().len(),
        4,
        "each track published once"
    );
    assert_eq!(d.store.fulfilled(), ["r1"]);
}

#[test]
fn a_missing_position_publishes_nothing_and_the_request_waits_for_the_release() {
    let mut d = confirmed_on_release();
    // The mirror finds no release whose every disc and track was delivered.
    d.mirror.reject_albums = true;
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    delivered(
        &d,
        vec![file("f1", 1, 1), file("f2", 1, 2), file("f4", 1, 4)],
    );
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let job = d.store.job("r1").unwrap();
    let reason = "not_on_source".to_string();
    assert_eq!(job.state, State::Failed { reason });
    assert!(d.ingest.checked.borrow().is_empty() && d.ingest.submitted.borrow().is_empty());
    assert!(d.store.fulfilled().is_empty() && d.store.notices().is_empty());
    // The request stays open and is matched again for later fulfilment.
    block_on(run_tick(&d, job.due_at)).unwrap();
    assert_eq!(d.source.started.borrow().len(), 2);
}

#[test]
fn a_recording_match_alone_waits_for_a_confirmed_release() {
    let d = deps(MatchOutcome::RecordingMatch {
        recording_mbid: REC.into(),
        basis: MatchBasis::Isrc,
    });
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    let reason = "not_on_source".to_string();
    assert_eq!(state(&d), State::Failed { reason });
    assert!(d.source.started.borrow().is_empty());
}

#[derive(Default)]
struct Source {
    opened: RefCell<u32>,
}

impl Download for Source {
    type Body = LocalBoxStream<'static, Result<Vec<u8>, ()>>;
    async fn open(&self, _: HttpRequest) -> Result<Self::Body, HandoffError> {
        *self.opened.borrow_mut() += 1;
        let chunks = TONE_A
            .chunks(4096)
            .map(|c| Ok(c.to_vec()))
            .collect::<Vec<_>>();
        Ok(stream::iter(chunks).boxed_local())
    }
}

impl Regrant for Source {
    async fn regrant(
        &self,
        _: &PulledFile,
        now: &dyn Fn() -> u64,
    ) -> Result<SignedLink, HandoffError> {
        let mut fresh = link("https://src.example/f/2");
        fresh.expires_at_unix = now() + 600;
        Ok(fresh)
    }
}

type Published = (String, Option<u32>, Option<u32>);

#[derive(Default)]
struct Library {
    published: RefCell<Vec<Published>>,
    released: RefCell<Vec<String>>,
}

impl IngestSink for Library {
    async fn ingest<B: Stream<Item = Result<Vec<u8>, ()>>>(
        &self,
        ticket: &str,
        file: SinkFile<'_>,
        _: &VerifiedFile,
        body: B,
    ) -> Result<(), HandoffError> {
        let read: Vec<_> = body.collect().await;
        assert!(read.iter().all(Result::is_ok));
        let at = (
            ticket.to_owned(),
            file.file.disc_number,
            file.file.track_number,
        );
        self.published.borrow_mut().push(at);
        Ok(())
    }

    async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError> {
        let published = self.published.borrow().iter().any(|(t, ..)| t == ticket);
        Ok(published.then_some(IngestStatus::Playable))
    }

    async fn serving(&self, file: SinkFile<'_>) -> Result<Option<String>, HandoffError> {
        let at = (file.file.disc_number, file.file.track_number);
        let published = self.published.borrow();
        let serving = published.iter().find(|(_, d, t)| (*d, *t) == at);
        Ok(serving.map(|(ticket, ..)| ticket.clone()))
    }

    async fn adopt_twin(
        &self,
        _: &str,
        _: SinkFile<'_>,
        _: &VerifiedFile,
    ) -> Result<Option<String>, HandoffError> {
        Ok(None)
    }

    async fn release(&self, tickets: &[String]) -> Result<(), HandoffError> {
        self.released.borrow_mut().extend_from_slice(tickets);
        Ok(())
    }
}

fn pulled(request: &str) -> PulledFile {
    PulledFile {
        request_id: request.into(),
        source_job_id: "sj-1".into(),
        link: link("https://src.example/f/1"),
        file: FileProgress {
            file_id: "f1".into(),
            isrc: None,
            disc_number: Some(1),
            track_number: Some(1),
            bytes: Some(TONE_A.len() as u64),
            sha256: None,
            recording_mbid: Some(REC.into()),
            ticket: None,
            status: FileStatus::Pending,
            checked: false,
        },
        release_mbid: Some(REL.into()),
    }
}

#[test]
fn a_replay_publishes_once_and_leaves_the_serving_track_alone() {
    let handoff = SourceHandoff {
        config: config("https://src.example"),
        download: Source::default(),
        regrant: Source::default(),
        sink: Library::default(),
        now_unix: || NOW,
    };
    let mut first = pulled("r1");
    let checked = block_on(handoff.check(&first)).unwrap().unwrap();
    (first.file.checked, first.file.sha256) = (true, Some(checked.sha256));
    let ticket = block_on(handoff.submit(&first)).unwrap();
    assert_eq!(*handoff.download.opened.borrow(), 2);

    for replay in [pulled("r1"), pulled("r2")] {
        assert_eq!(block_on(handoff.check(&replay)), Ok(None));
        assert_eq!(block_on(handoff.submit(&replay)), Ok(ticket.clone()));
    }
    assert_eq!(*handoff.download.opened.borrow(), 2);
    assert_eq!(handoff.sink.published.borrow().len(), 1);
    block_on(handoff.release(std::slice::from_ref(&ticket))).unwrap();
    assert_eq!(*handoff.sink.released.borrow(), [ticket]);
}
