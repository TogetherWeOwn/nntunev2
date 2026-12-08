//! [`IngestHandoff`] over the verified source pull: the file is pulled twice,
//! once to measure it and once, held to those bytes (on a fresh grant when
//! the first has expired), into the ingest sink. The sink needs the digest
//! before it seals (the programmatic ingest session declares plaintext
//! length and SHA-256 at create). The sink never sees the signed link.

use futures_util::Stream;
use nntune_music_source::transport::HttpRequest;
use nntune_music_source::{MusicSourceConfig, SignedLink};
use sha2::{Digest, Sha256};

use super::pull::{check_size, hex, refuse};
use super::{download_request, held_to, verify_stream, VerifiedFile};
use super::{FileProgress, HandoffError, IngestHandoff, IngestStatus, PulledFile};

/// Time a reused grant must have left to cover the second download.
const LINK_REUSE_SECS: u64 = 120;

/// What the sink learns about a file: never the signed link.
#[derive(Clone, Copy, Debug)]
pub struct SinkFile<'a> {
    pub request_id: &'a str,
    pub file: &'a FileProgress,
    pub release_mbid: Option<&'a str>,
}

/// Opens the source bytes behind one checked request.
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait Download {
    type Body: Stream<Item = Result<Vec<u8>, ()>>;
    /// Only a `200` opens; a redirect is refused, never followed.
    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError>;
}

/// A fresh grant for `file` (the source's `signed_link` for its job and
/// file). Read the trusted clock when the grant arrives.
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait Regrant {
    async fn regrant(
        &self,
        file: &PulledFile,
        now_unix: &dyn Fn() -> u64,
    ) -> Result<SignedLink, HandoffError>;
}

/// NNTune's own ingest of one verified file (programmatic ingest session,
/// MusicBrainz tags from the confirmed IDs, catalogue publication),
/// idempotent per ticket. `body` is held to `verified` and ends with an
/// error on any difference; the sink then aborts without publishing.
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait IngestSink {
    async fn ingest<B: Stream<Item = Result<Vec<u8>, ()>>>(
        &self,
        ticket: &str,
        file: SinkFile<'_>,
        verified: &VerifiedFile,
        body: B,
    ) -> Result<(), HandoffError>;
    /// `None` for a ticket the sink never accepted.
    async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError>;
    /// The ticket already serving `file`'s track, if it plays. A track keeps
    /// one source, and another master of it (a different length) could never
    /// publish over it.
    async fn serving(&self, file: SinkFile<'_>) -> Result<Option<String>, HandoffError>;
    /// Publishes `file` under `ticket` against the object that already holds
    /// these exact bytes, and returns the ticket now serving it; `None` when
    /// there is no such object. Sibling
    /// editions share source files, and the library keeps one object per
    /// digest, so a second upload of them could never publish.
    async fn adopt_twin(
        &self,
        ticket: &str,
        file: SinkFile<'_>,
        verified: &VerifiedFile,
    ) -> Result<Option<String>, HandoffError>;
}

/// Stable per (request, file), so a resubmitted file finds its ingest.
pub fn ticket_for(file: &PulledFile) -> String {
    let mut h = Sha256::new();
    h.update(file.request_id.as_bytes());
    h.update([0]);
    h.update(file.file.file_id.as_bytes());
    format!("rf-{}", &hex(&h.finalize())[..32])
}

/// [`IngestHandoff`] over a source download and an ingest sink.
pub struct SourceHandoff<D, G, S, C> {
    pub config: MusicSourceConfig,
    pub download: D,
    pub regrant: G,
    pub sink: S,
    /// Trusted wall-clock seconds.
    pub now_unix: C,
}

impl<D, G, S, C> IngestHandoff for SourceHandoff<D, G, S, C>
where
    D: Download,
    G: Regrant,
    S: IngestSink,
    C: Fn() -> u64,
{
    async fn submit(&self, file: &PulledFile) -> Result<String, HandoffError> {
        let ticket = ticket_for(file);
        if self.sink.status(&ticket).await?.is_some() {
            return Ok(ticket);
        }
        let meta = SinkFile {
            request_id: &file.request_id,
            file: &file.file,
            release_mbid: file.release_mbid.as_deref(),
        };
        if let Some(serving) = self.sink.serving(meta).await? {
            return Ok(serving);
        }
        let declared = file.file.bytes.ok_or(refuse("file_size_unknown"))?;
        check_size(declared)?;
        // Each pass checks its link against the clock.
        let open = |link: &SignedLink| {
            let request = download_request(&self.config, link, (self.now_unix)());
            async move { self.download.open(request?).await }
        };
        let first = open(&file.link).await?;
        let verified = verify_stream(first, declared, file.file.sha256.as_deref()).await?;
        if let Some(serving) = self.sink.adopt_twin(&ticket, meta, &verified).await? {
            return Ok(serving);
        }
        let second = if file.link.is_usable((self.now_unix)() + LINK_REUSE_SECS) {
            file.link.clone()
        } else {
            self.regrant.regrant(file, &self.now_unix).await?
        };
        let body = held_to(open(&second).await?, &verified);
        self.sink.ingest(&ticket, meta, &verified, body).await?;
        Ok(ticket)
    }

    async fn poll(&self, ticket: &str) -> Result<IngestStatus, HandoffError> {
        self.sink
            .status(ticket)
            .await?
            .ok_or(refuse("unknown_ticket"))
    }
}
