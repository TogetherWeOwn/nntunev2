//! [`IngestHandoff`] over the verified source pull: the file is pulled twice
//! inside the link's lifetime, once to measure it and once, held to those
//! bytes, into the ingest sink. The sink needs the digest before it seals
//! (the programmatic ingest session declares plaintext length and SHA-256
//! at create). The sink never sees the signed link.

use futures_util::Stream;
use nntune_music_source::transport::HttpRequest;
use nntune_music_source::MusicSourceConfig;
use sha2::{Digest, Sha256};

use super::pull::{check_size, hex, refuse};
use super::{download_request, held_to, verify_stream, VerifiedFile};
use super::{FileProgress, HandoffError, IngestHandoff, IngestStatus, PulledFile};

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
pub struct SourceHandoff<D, S, C> {
    pub config: MusicSourceConfig,
    pub download: D,
    pub sink: S,
    /// Trusted wall-clock seconds.
    pub now_unix: C,
}

impl<D: Download, S: IngestSink, C: Fn() -> u64> IngestHandoff for SourceHandoff<D, S, C> {
    async fn submit(&self, file: &PulledFile) -> Result<String, HandoffError> {
        let ticket = ticket_for(file);
        if self.sink.status(&ticket).await?.is_some() {
            return Ok(ticket);
        }
        let declared = file.file.bytes.ok_or(refuse("file_size_unknown"))?;
        check_size(declared)?;
        // Each pass re-checks the link against the clock.
        let open = || {
            let request = download_request(&self.config, &file.link, (self.now_unix)());
            async move { self.download.open(request?).await }
        };
        let verified = verify_stream(open().await?, declared, file.file.sha256.as_deref()).await?;
        let meta = SinkFile {
            request_id: &file.request_id,
            file: &file.file,
            release_mbid: file.release_mbid.as_deref(),
        };
        let body = held_to(open().await?, &verified);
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
