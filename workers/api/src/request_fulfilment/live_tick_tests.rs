use std::cell::RefCell;

use futures_util::stream::{self, LocalBoxStream};
use futures_util::{Stream, StreamExt};
use nntune_music_source::transport::HttpRequest;
use nntune_music_source::{HttpMusicSource, MatchOutcome, MusicSourceConfig};

use nntune_test_music_source::{StubConfig, DEFAULT_UPC};

use super::fixtures::{block_on, decoded_flac, recording, REC, REL};
use super::live_stub_tests::{pulled, Wire, BASE, KEY, T0};
use super::memory::{MemoryMirror, MemoryStore};
use super::*;
use crate::popular_feed_run::RunLock;

use super::scheduled::TICK_LEASE_SECS;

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

#[derive(Default)]
struct KeepSink {
    kept: RefCell<Vec<(String, Vec<u8>)>>,
    wait_for_second: std::cell::Cell<bool>,
    /// The originals of the stub catalogue's tracks, recorded as references.
    references: RefCell<Vec<placement::Reference>>,
}

/// Lists these catalogue tracks on `REL` and records their originals as the
/// references there, decoded from the stub's own catalogue rather than from
/// anything delivered.
fn references(mirror: &mut MemoryMirror, sink: &KeepSink, ids: &[&str]) {
    let catalogue = StubConfig::with_default_catalogue(KEY).catalogue;
    let listed: Vec<_> = (catalogue.iter())
        .filter(|t| ids.contains(&t.source_id.as_str()))
        .collect();
    *sink.references.borrow_mut() = (listed.iter())
        .map(|t| placement::Reference {
            at: (t.disc_number, t.track_number),
            recording: format!("{REL}/{}", t.source_id),
            audio: decoded_flac(&t.flac),
        })
        .collect();
    let tracks = (listed.iter())
        .map(|t| nntune_music_source::MbListedTrack {
            medium_no: t.disc_number,
            track_no: t.track_number,
            recording_mbid: format!("{REL}/{}", t.source_id),
            title: t.title.clone(),
            printed: None,
            length_ms: Some(t.duration_ms),
        })
        .collect();
    mirror.tracklist = Some(nntune_music_source::MbTracklist {
        release_mbid: REL.into(),
        artist: "Stub Artist".into(),
        tracks,
        elsewhere: Some(Vec::new()),
    });
}

impl IngestSink for KeepSink {
    async fn ingest<B, O>(
        &self,
        ticket: &str,
        _file: SinkFile<'_>,
        _: &super::stored_import::Imported,
        open: O,
    ) -> Result<Option<super::Staged>, HandoffError>
    where
        B: Stream<Item = Result<Vec<u8>, ()>>,
        O: AsyncFn() -> Result<B, HandoffError>,
    {
        let body = open().await?;
        let chunks: Vec<_> = body.collect().await;
        let bytes = chunks.into_iter().collect::<Result<Vec<_>, _>>();
        let bytes = bytes.map_err(|()| HandoffError {
            retryable: true,
            code: "sink_aborted",
        })?;
        self.kept.borrow_mut().push((ticket.into(), bytes.concat()));
        Ok(None)
    }
    async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError> {
        let kept = self.kept.borrow().iter().position(|(t, _)| t == ticket);
        Ok(kept.map(|index| {
            if index == 1 && self.wait_for_second.get() {
                IngestStatus::Pending
            } else {
                IngestStatus::Playable
            }
        }))
    }
    async fn serving(&self, _: SinkFile<'_>) -> Result<Option<String>, HandoffError> {
        Ok(None)
    }
    async fn release(&self, _: &str, _: &[super::Entry]) -> Result<(), HandoffError> {
        Ok(())
    }
    async fn approved(&self, _: &str) -> Result<Vec<placement::Reference>, HandoffError> {
        Ok(self.references.borrow().clone())
    }
    async fn audio(&self, ticket: &str) -> Result<Option<import::Decoded>, HandoffError> {
        let kept = self.kept.borrow();
        let stored = kept.iter().find(|(t, _)| t == ticket);
        Ok(stored.map(|(_, bytes)| decoded_flac(bytes)))
    }
}

struct Lease<'a> {
    held: RefCell<Option<(String, i64)>>,
    log: RefCell<Vec<String>>,
    store: &'a MemoryStore,
}

impl<'a> Lease<'a> {
    fn new(store: &'a MemoryStore) -> Self {
        Self {
            held: RefCell::default(),
            log: RefCell::default(),
            store,
        }
    }

    fn note(&self, call: String) {
        let reads = self.store.calls.borrow().join(" ");
        let job = self.store.job("r1").unwrap();
        let state = job.state.as_str();
        let version = job.version;
        self.log
            .borrow_mut()
            .push(format!("{call} after [{reads}], {state} v{version}"));
    }
}

impl RunLock for Lease<'_> {
    async fn acquire(&self, holder: &str, now: i64, until: i64) -> Result<bool, StoreError> {
        self.note(format!("acquire {holder} {now}..{until}"));
        let mut held = self.held.borrow_mut();
        if held.as_ref().is_some_and(|(_, end)| *end > now) {
            return Ok(false);
        }
        *held = Some((holder.into(), until));
        Ok(true)
    }
    async fn release(&self, holder: &str) -> Result<(), StoreError> {
        let mut held = self.held.borrow_mut();
        assert_eq!(held.as_ref().map(|(h, _)| h.as_str()), Some(holder));
        self.note(format!("release {holder}"));
        *held = None;
        Ok(())
    }
}

type Source = HttpMusicSource<Wire>;
type Clock = Box<dyn Fn() -> u64>;
type Handoff = SourceHandoff<StubDownload, SourceRegrant<Source>, KeepSink, Clock>;

struct StubDeps {
    wire: Wire,
    clock_available: bool,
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
        self.clock_available.then(|| self.wire.now.get())
    }
    async fn delay(&self, _: u64) {}
}

fn stub_deps() -> StubDeps {
    let wire = Wire::new(900);
    let mut mirror = MemoryMirror::default();
    let outcome = MatchOutcome::Match {
        release_mbid: REL.into(),
        recording_mbid: REC.into(),
        medium_no: 1,
        track_no: 1,
    };
    // `trk-3` has no barcode, so its album's name and code confirm the release.
    mirror.albums.insert("trk-3".into(), outcome);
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
        regrant: SourceRegrant(wire.source(KEY)),
        config,
        download: StubDownload(wire.clone()),
        sink: KeepSink::default(),
        now_unix: Box::new(move || now.get()) as Clock,
    };
    let settings = FulfilmentSettings {
        enabled: true,
        start_imports: true,
        ..FulfilmentSettings::default()
    };
    let (source, store) = (wire.source(KEY), MemoryStore::default());
    let mut d = StubDeps {
        wire,
        clock_available: true,
        settings,
        source,
        store,
        mirror,
        ingest,
    };
    references(&mut d.mirror, &d.ingest.sink, &["trk-3"]);
    let queued = enqueue_request(&d, "r1", recording(), Requester::SuperAdmin, T0 as i64);
    assert_eq!(block_on(queued), Ok(EnqueueOutcome::Queued));
    d.store.calls.borrow_mut().clear();
    d
}

fn tick(d: &StubDeps, lease: &Lease<'_>, holder: &str) -> ScheduledTick {
    block_on(run_tick_scheduled(d, lease, holder)).unwrap()
}

#[test]
fn a_stub_request_runs_to_playable_over_two_ticks_under_the_lease() {
    let d = stub_deps();
    let lease = Lease::new(&d.store);
    let queued_version = d.store.job("r1").unwrap().version;
    assert!(matches!(tick(&d, &lease, "t-1"), ScheduledTick::Ran(_)));
    let job = d.store.job("r1").unwrap();
    assert!(job.state.source_job_id().is_some(), "{job:?}");
    let fetched_version = job.version;
    d.wire.now.set(T0 + POLL_SECS as u64);
    assert!(matches!(tick(&d, &lease, "t-2"), ScheduledTick::Ran(_)));
    let job = d.store.job("r1").unwrap();
    assert_eq!(job.state, State::Playable);
    let playable_version = job.version;
    let (start, until) = (T0 as i64, T0 as i64 + TICK_LEASE_SECS);
    let second = (start + POLL_SECS, until + POLL_SECS);
    let want = [
        format!("acquire t-1 {start}..{until} after [], queued v{queued_version}"),
        format!("release t-1 after [due], fetching v{fetched_version}"),
        format!(
            "acquire t-2 {}..{} after [due], fetching v{fetched_version}",
            second.0, second.1
        ),
        format!("release t-2 after [due due due due], playable v{playable_version}"),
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
    let listings = seen.iter().filter(|s| s.url.ends_with("/files")).count();
    let pulls = seen.iter().filter(|s| s.url.contains(".flac")).count();
    // Heard once, then decoded, digested and uploaded as its stored FLAC.
    assert_eq!((listings, pulls), (1, 4), "{seen:?}");
}

#[test]
fn the_sonari_fake_ingests_every_file_of_a_requested_album() {
    let mut d = stub_deps();
    d.store = MemoryStore::default();
    let target = Target {
        kind: TargetKind::Release,
        mbid: REL.into(),
    };
    let mut hints = d.mirror.hints[REC].clone();
    hints.isrcs = vec!["ZZNNT2600001".into()];
    d.mirror.hints.insert(REL.into(), hints);
    d.mirror.outcomes.insert(
        format!("trk-1@{DEFAULT_UPC}/1"),
        MatchOutcome::Match {
            release_mbid: REL.into(),
            recording_mbid: REC.into(),
            medium_no: 1,
            track_no: 1,
        },
    );
    references(&mut d.mirror, &d.ingest.sink, &["trk-1", "trk-2"]);
    let job = enqueue_request(&d, "r1", target, Requester::SuperAdmin, T0 as i64);
    assert_eq!(block_on(job), Ok(EnqueueOutcome::Queued));
    let lease = Lease::new(&d.store);
    tick(&d, &lease, "start");
    assert!(matches!(
        d.store.job("r1").unwrap().state,
        State::Fetching {
            scope: FetchScope::Album,
            ..
        }
    ));
    d.wire.now.set(T0 + POLL_SECS as u64);
    d.ingest.sink.wait_for_second.set(true);
    tick(&d, &lease, "partial");
    let ingesting = d.store.job("r1").unwrap().state;
    assert_eq!(ingesting.as_str(), "ingesting");
    assert!(ingesting.source_job_id().is_some(), "{ingesting:?}");
    d.ingest.sink.wait_for_second.set(false);
    d.wire.now.set(T0 + 2 * POLL_SECS as u64);
    tick(&d, &lease, "finish");
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    let kept = d.ingest.sink.kept.borrow();
    assert_eq!(kept.len(), 2);
    assert!(kept.iter().all(|(_, bytes)| bytes.starts_with(b"fLaC")));
}

#[test]
fn a_held_lease_or_switched_off_fulfilment_reads_nothing() {
    let mut d = stub_deps();
    let lease = Lease::new(&d.store);
    *lease.held.borrow_mut() = Some(("feed-run".into(), T0 as i64 + 1));
    assert_eq!(tick(&d, &lease, "t-1"), ScheduledTick::Busy);
    assert_eq!(d.store.job("r1").unwrap().state, State::Queued);
    assert!(d.wire.stub.seen().is_empty());
    assert!(d.store.calls.borrow().is_empty());
    d.settings.enabled = false;
    lease.log.borrow_mut().clear();
    assert_eq!(tick(&d, &lease, "t-2"), ScheduledTick::Off);
    assert!(lease.log.borrow().is_empty(), "no lease taken while off");
    assert!(d.wire.stub.seen().is_empty());
    d.settings.enabled = true;
    d.clock_available = false;
    assert_eq!(tick(&d, &lease, "t-3"), ScheduledTick::NoClock);
    assert!(
        lease.log.borrow().is_empty(),
        "no lease taken without a clock"
    );
    assert!(d.store.calls.borrow().is_empty());
    assert!(d.wire.stub.seen().is_empty());
}

#[test]
fn a_store_read_failure_during_a_tick_still_releases_the_lease() {
    let d = stub_deps();
    let lease = Lease::new(&d.store);
    d.store.fail_due.set(true);
    assert_eq!(
        block_on(run_tick_scheduled(&d, &lease, "t-1")),
        Err(StoreError)
    );
    let (start, end) = (T0 as i64, T0 as i64 + TICK_LEASE_SECS);
    let version = d.store.job("r1").unwrap().version;
    let want = [
        format!("acquire t-1 {start}..{end} after [], queued v{version}"),
        format!("release t-1 after [due], queued v{version}"),
    ];
    assert_eq!(*lease.log.borrow(), want);
    assert!(lease.held.borrow().is_none());
}

#[test]
fn a_stub_link_downloads_its_file_and_a_lapsed_one_is_retried() {
    let wire = Wire::new(900);
    let file = pulled(&wire);
    let config = MusicSourceConfig::from_settings(BASE, KEY).unwrap();
    let request = download_request(&config, &file.link, T0 + 60).unwrap();
    let download = StubDownload(wire.clone());
    let body = block_on(download.open(request.clone())).ok().unwrap();
    let want = file.file.bytes.unwrap();
    let verified = block_on(verify_stream(body, want, None)).unwrap();
    assert_eq!(verified.bytes, want);
    wire.now.set(file.link.expires_at_unix);
    let err = block_on(download.open(request)).err().unwrap();
    assert_eq!((err.retryable, err.code), (true, "download_forbidden"));
    let seen = wire.stub.seen();
    assert!(seen.iter().all(|s| s.authorized && !s.url.contains(KEY)));
}
