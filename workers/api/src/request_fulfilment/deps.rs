//! The dependency set the entry points and the worker run against.

use nntune_music_source::MusicSource;

#[cfg(any(test, feature = "request-fulfilment-test-support"))]
use super::memory::{FakeIngest, MemoryMirror, MemorySource, MemoryStore};
use super::{FulfilmentSettings, FulfilmentStore, IngestHandoff, Mirror};

/// What matching reads: the settings, the source and the mirror.
pub trait MatchDeps {
    type Source: MusicSource;
    type Mirror: Mirror;
    fn settings(&self) -> &FulfilmentSettings;
    fn source(&self) -> &Self::Source;
    fn mirror(&self) -> &Self::Mirror;
    /// Source searches in flight at once; their results are still judged in query order.
    fn searches_ahead(&self) -> usize {
        1
    }
}

impl<D: FulfilmentDeps> MatchDeps for D {
    type Source = D::Source;
    type Mirror = D::Mirror;
    fn settings(&self) -> &FulfilmentSettings {
        FulfilmentDeps::settings(self)
    }
    fn source(&self) -> &Self::Source {
        FulfilmentDeps::source(self)
    }
    fn mirror(&self) -> &Self::Mirror {
        FulfilmentDeps::mirror(self)
    }
}

#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait FulfilmentDeps {
    type Source: MusicSource;
    type Store: FulfilmentStore;
    type Mirror: Mirror;
    type Ingest: IngestHandoff;
    fn settings(&self) -> &FulfilmentSettings;
    fn source(&self) -> &Self::Source;
    fn store(&self) -> &Self::Store;
    fn mirror(&self) -> &Self::Mirror;
    fn ingest(&self) -> &Self::Ingest;
    /// The completion callback URL sent with each fetch, if mounted.
    fn callback_url(&self) -> Option<String> {
        None
    }
    /// Trusted wall-clock seconds for a tick's elapsed time and each signed
    /// link as it arrives; `None` uses the tick's start.
    fn now_unix(&self) -> Option<u64> {
        None
    }
    /// Resolves after `secs`; cuts off a file pull.
    async fn delay(&self, secs: u64);
}

/// Every fake wired together, with settings the test controls.
#[cfg(any(test, feature = "request-fulfilment-test-support"))]
#[derive(Default)]
pub struct MemoryDeps {
    pub settings: FulfilmentSettings,
    pub source: MemorySource,
    pub store: MemoryStore,
    pub mirror: MemoryMirror,
    pub ingest: FakeIngest,
    /// Trusted clock reads, last first; the final one repeats.
    pub clock: std::cell::RefCell<Vec<u64>>,
    /// Seconds each cut-off pull had been given.
    pub cut_off: std::cell::RefCell<Vec<u64>>,
}

#[cfg(any(test, feature = "request-fulfilment-test-support"))]
impl FulfilmentDeps for MemoryDeps {
    type Source = MemorySource;
    type Store = MemoryStore;
    type Mirror = MemoryMirror;
    type Ingest = FakeIngest;
    fn settings(&self) -> &FulfilmentSettings {
        &self.settings
    }
    fn source(&self) -> &MemorySource {
        &self.source
    }
    fn store(&self) -> &MemoryStore {
        &self.store
    }
    fn mirror(&self) -> &MemoryMirror {
        &self.mirror
    }
    fn ingest(&self) -> &FakeIngest {
        &self.ingest
    }
    fn now_unix(&self) -> Option<u64> {
        let mut clock = self.clock.borrow_mut();
        let last = clock.last().copied();
        (clock.len() > 1).then(|| clock.pop()).flatten().or(last)
    }
    // Already over, so only a pull that pends times out.
    async fn delay(&self, secs: u64) {
        self.cut_off.borrow_mut().push(secs);
    }
}
