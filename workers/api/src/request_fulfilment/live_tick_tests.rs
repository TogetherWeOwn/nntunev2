//! The scheduled tick end to end against the in-process source stub (wire
//! contract v2): match, job and file-listing routes, both pulls and the
//! regrant, under the feed's run lease.

use std::cell::RefCell;

use futures_util::stream::{self, LocalBoxStream};
use futures_util::{Stream, StreamExt};
use nntune_music_source::transport::HttpRequest;
use nntune_music_source::{HttpMusicSource, MatchBasis, MatchOutcome, MusicSourceConfig};

use super::fixtures::{block_on, recording, REC};
use super::live_stub_tests::{pulled, Wire, BASE, KEY, T0};
use super::memory::{MemoryMirror, MemoryStore};
use super::*;
use crate::popular_feed_run::{RunLock, RUN_LEASE_SECS};

/// [`WorkerDownload`]'s contract over the stub: only a `200` opens.
struct StubDownload(Wire);

impl Download for StubDownload {
    type Body = LocalBoxStream<'static, Result<Vec<u8>, ()>>;
    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError> {
        let response = self.0.call(request);
        if response.status != 200 {
            return Err(status_error(response.status));
        }
        let chunks: Vec<_> = response.body.chunks(64).map(|c| Ok(c.to_vec())).collect();
        Ok(stream::iter(chunks).boxed_local())
    }
}

/// Keeps the bytes it was handed; a ticket is playable once ingested.
#[derive(Default)]
struct KeepSink {
    kept: RefCell<Vec<(String, Vec<u8>)>>,
}

impl IngestSink for KeepSink {
    async fn ingest<B: Stream<Item = Result<Vec<u8>, ()>>>(
        &self,
        ticket: &str,
        _file: SinkFile<'_>,
        _verified: &VerifiedFile,
        body: B,
    ) -> Result<(), HandoffError> {
        let chunks: Vec<_> = body.collect().await;
        let bytes = chunks.into_iter().collect::<Result<Vec<_>, _>>();
        let bytes = bytes.map_err(|()| HandoffError {
            retryable: true,
            code: "sink_aborted",
        })?;
        self.kept.borrow_mut().push((ticket.into(), bytes.concat()));
        Ok(())
    }
    async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError> {
        let kept = self.kept.borrow().iter().any(|(t, _)| t == ticket);
        Ok(kept.then_some(IngestStatus::Playable))
    }
}

/// One lease; logs each call.
#[derive(Default)]
struct Lease {
    held: RefCell<Option<(String, i64)>>,
    log: RefCell<Vec<String>>,
}

impl RunLock for Lease {
    async fn acquire(&self, holder: &str, now: i64, until: i64) -> Result<bool, StoreError> {
        self.log
            .borrow_mut()
            .push(format!("acquire {holder} {now}..{until}"));
        let mut held = self.held.borrow_mut();
        if held.as_ref().is_some_and(|(_, end)| *end > now) {
            return Ok(false);
        }
        *held = Some((holder.into(), until));
        Ok(true)
    }
    async fn release(&self, holder: &str) -> Result<(), StoreError> {
        self.log.borrow_mut().push(format!("release {holder}"));
        let mut held = self.held.borrow_mut();
        if held.as_ref().is_some_and(|(h, _)| h == holder) {
            *held = None;
        }
        Ok(())
    }
}

type Source = HttpMusicSource<Wire>;
type Clock = Box<dyn Fn() -> u64>;
type Handoff = SourceHandoff<StubDownload, SourceRegrant<Source>, KeepSink, Clock>;

struct StubDeps {
    wire: Wire,
    settings: FulfilmentSettings,
    source: Source,
    store: MemoryStore,
    mirror: MemoryMirror,
    ingest: Handoff,
}

impl FulfilmentDeps for StubDeps {
    type Source = Source;
    type Store = MemoryStore;
    type Mirror = MemoryMirror;
    type Ingest = Handoff;
    fn settings(&self) -> &FulfilmentSettings {
        &self.settings
    }
    fn source(&self) -> &Source {
        &self.source
    }
    fn store(&self) -> &MemoryStore {
        &self.store
    }
    fn mirror(&self) -> &MemoryMirror {
        &self.mirror
    }
    fn ingest(&self) -> &Handoff {
        &self.ingest
    }
    fn now_unix(&self) -> Option<u64> {
        Some(self.wire.now.get())
    }
}

/// The stub's `trk-3` (ISRC only) confirmed as the requested recording.
fn stub_deps() -> StubDeps {
    let wire = Wire::new();
    let mut mirror = MemoryMirror::default();
    let outcome = MatchOutcome::RecordingMatch {
        recording_mbid: REC.into(),
        basis: MatchBasis::Isrc,
    };
    mirror.outcomes.insert("trk-3".into(), outcome);
    let hints = TargetHints {
        isrcs: vec!["ZZNNT2600003".into()],
        barcodes: vec![],
        artist: Some("Stub Artist".into()),
        title: "Lone Single".into(),
    };
    mirror.hints.insert(REC.into(), hints);
    let now = wire.now.clone();
    let config = MusicSourceConfig::from_settings(BASE, KEY).unwrap();
    let ingest = SourceHandoff {
        regrant: SourceRegrant::new(wire.source(KEY), &config),
        config,
        download: StubDownload(wire.clone()),
        sink: KeepSink::default(),
        now_unix: Box::new(move || now.get()) as Clock,
    };
    let settings = FulfilmentSettings {
        enabled: true,
        ..FulfilmentSettings::default()
    };
    let (source, store) = (wire.source(KEY), MemoryStore::default());
    let d = StubDeps {
        wire,
        settings,
        source,
        store,
        mirror,
        ingest,
    };
    let queued = enqueue_request(&d, "r1", recording(), Requester::SuperAdmin, T0 as i64);
    assert_eq!(block_on(queued), Ok(EnqueueOutcome::Queued));
    d
}

fn tick(d: &StubDeps, lease: &Lease, holder: &str) -> ScheduledTick {
    block_on(run_tick_scheduled(d, lease, holder)).unwrap()
}

#[test]
fn a_stub_request_runs_to_playable_over_two_ticks_under_the_lease() {
    let (d, lease) = (stub_deps(), Lease::default());
    assert!(matches!(tick(&d, &lease, "t-1"), ScheduledTick::Ran(_)));
    let job = d.store.job("r1").unwrap();
    assert!(job.state.source_job_id().is_some(), "{job:?}");
    d.wire.now.set(T0 + POLL_SECS as u64);
    assert!(matches!(tick(&d, &lease, "t-2"), ScheduledTick::Ran(_)));
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    let (start, until) = (T0 as i64, T0 as i64 + RUN_LEASE_SECS);
    let second = (start + POLL_SECS, until + POLL_SECS);
    let want = [
        format!("acquire t-1 {start}..{until}"),
        "release t-1".into(),
        format!("acquire t-2 {}..{}", second.0, second.1),
        "release t-2".into(),
    ];
    assert_eq!(*lease.log.borrow(), want);
    assert!(lease.held.borrow().is_none());
    let kept = d.ingest.sink.kept.borrow();
    assert_eq!(kept.len(), 1);
    assert!(
        kept[0].1.starts_with(b"fLaC"),
        "the stub's synthesized FLAC"
    );
    let seen = d.wire.stub.seen();
    assert!(seen.iter().all(|s| s.authorized && !s.url.contains(KEY)));
    // Pass one's link, then a fresh grant for pass two: two listings, two pulls.
    let listings = seen.iter().filter(|s| s.url.ends_with("/files")).count();
    let pulls = seen.iter().filter(|s| s.url.contains(".flac")).count();
    assert_eq!((listings, pulls), (2, 2), "{seen:?}");
}

#[test]
fn a_held_lease_or_switched_off_fulfilment_reads_nothing() {
    let (mut d, lease) = (stub_deps(), Lease::default());
    *lease.held.borrow_mut() = Some(("feed-run".into(), T0 as i64 + 1));
    assert_eq!(tick(&d, &lease, "t-1"), ScheduledTick::Busy);
    assert_eq!(d.store.job("r1").unwrap().state, State::Queued);
    assert!(d.wire.stub.seen().is_empty());
    d.settings.enabled = false;
    lease.log.borrow_mut().clear();
    assert_eq!(tick(&d, &lease, "t-2"), ScheduledTick::Off);
    assert!(lease.log.borrow().is_empty(), "no lease taken while off");
    assert!(d.wire.stub.seen().is_empty());
}

#[test]
fn a_stub_link_downloads_its_file_and_a_lapsed_one_is_retried() {
    let wire = Wire::new();
    let file = pulled(&wire);
    let config = MusicSourceConfig::from_settings(BASE, KEY).unwrap();
    let request = download_request(&config, &file.link, T0 + 60).unwrap();
    let download = StubDownload(wire.clone());
    let body = block_on(download.open(request.clone())).ok().unwrap();
    let want = file.file.bytes.unwrap();
    let verified = block_on(verify_stream(body, want, None)).unwrap();
    assert_eq!(verified.bytes, want);
    // The source clock has passed the grant although ours had not.
    wire.now.set(file.link.expires_at_unix);
    let err = block_on(download.open(request)).err().unwrap();
    assert_eq!((err.retryable, err.code), (true, "download_forbidden"));
    let seen = wire.stub.seen();
    assert!(seen.iter().all(|s| s.authorized && !s.url.contains(KEY)));
}
