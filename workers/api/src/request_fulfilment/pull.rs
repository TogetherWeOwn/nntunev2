//! The ingest handoff's source side: pull one finished file from its signed
//! link, hash it while streaming, and hand the verified file to the ingest
//! sink. The link URL never leaves this module: it is not logged, stored or
//! returned, and errors carry fixed codes only.
//!
//! The sink needs the digest before it seals (the programmatic ingest
//! session declares plaintext length and SHA-256 at create), so the file is
//! pulled twice inside the link's lifetime: once here to verify, once
//! streamed into the sink, which must refuse bytes that differ.

use futures_util::{Stream, StreamExt};
use nntune_music_source::transport::{HttpRequest, Method};
use nntune_music_source::{MusicSourceConfig, SignedLink};
use sha2::{Digest, Sha256};

use super::{HandoffError, IngestHandoff, IngestStatus, PulledFile};

/// Largest file accepted, in bytes (lossless album tracks stay far below).
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn refuse(code: &'static str) -> HandoffError {
    HandoffError {
        retryable: false,
        code,
    }
}

fn retry(code: &'static str) -> HandoffError {
    HandoffError {
        retryable: true,
        code,
    }
}

/// The GET for `link`: HTTPS on the configured source origin only, while
/// the link is usable, carrying the key the download is bound to.
pub fn download_request(
    config: &MusicSourceConfig,
    link: &SignedLink,
    now_unix: u64,
) -> Result<HttpRequest, HandoffError> {
    if !link.is_usable(now_unix) {
        return Err(retry("link_expired"));
    }
    let base = config.base_url();
    let origin = base[8..].find('/').map_or(base, |i| &base[..8 + i]);
    let url = &link.url;
    let plain = url.len() <= 4096 && url.bytes().all(|b| b.is_ascii_graphic());
    if !(base.starts_with("https://") && url.starts_with(&format!("{origin}/")))
        || !plain
        || url.contains(['#', '\\'])
    {
        return Err(refuse("link_off_origin"));
    }
    Ok(HttpRequest {
        method: Method::Get,
        url: url.clone(),
        headers: vec![("authorization".into(), config.api_key().bearer_header())],
        body: None,
    })
}

/// A file whose length and digest were measured from the source bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedFile {
    pub bytes: u64,
    /// Lowercase hex.
    pub sha256: String,
}

/// Hash `body` while streaming. The length must equal the declared
/// `bytes` (stopping as soon as it overruns) and a declared `sha256` must
/// equal the digest.
pub async fn verify_stream<S, E>(
    body: S,
    declared_bytes: u64,
    declared_sha256: Option<&str>,
) -> Result<VerifiedFile, HandoffError>
where
    S: Stream<Item = Result<Vec<u8>, E>>,
{
    if declared_bytes == 0 || declared_bytes > MAX_FILE_BYTES {
        return Err(refuse("file_size_refused"));
    }
    let mut body = std::pin::pin!(body);
    let (mut hasher, mut seen) = (Sha256::new(), 0u64);
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| retry("download_interrupted"))?;
        seen = seen.saturating_add(chunk.len() as u64);
        if seen > declared_bytes {
            return Err(refuse("file_size_mismatch"));
        }
        hasher.update(&chunk);
    }
    if seen != declared_bytes {
        return Err(refuse("file_size_mismatch"));
    }
    let sha256 = hex(&hasher.finalize());
    if declared_sha256.is_some_and(|d| !d.eq_ignore_ascii_case(&sha256)) {
        return Err(refuse("file_digest_mismatch"));
    }
    Ok(VerifiedFile {
        bytes: seen,
        sha256,
    })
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
/// idempotent per ticket. `body` must hash to `verified`, or the sink
/// aborts without publishing.
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait IngestSink {
    async fn ingest<B: Stream<Item = Result<Vec<u8>, ()>>>(
        &self,
        ticket: &str,
        file: &PulledFile,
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
        // Each pass re-checks the link against the clock.
        let open = || {
            let request = download_request(&self.config, &file.link, (self.now_unix)());
            async move { self.download.open(request?).await }
        };
        let verified = verify_stream(open().await?, declared, file.file.sha256.as_deref()).await?;
        self.sink
            .ingest(&ticket, file, &verified, open().await?)
            .await?;
        Ok(ticket)
    }

    async fn poll(&self, ticket: &str) -> Result<IngestStatus, HandoffError> {
        self.sink
            .status(ticket)
            .await?
            .ok_or(refuse("unknown_ticket"))
    }
}
