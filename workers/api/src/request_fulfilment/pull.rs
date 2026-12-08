//! The ingest handoff's source side: build the checked GET for one finished
//! file's signed link, hash it while streaming, and hold a second stream to
//! the verified bytes. The link URL never leaves this module: it is not
//! logged, stored or returned, and errors carry fixed codes only.
//!
//! The sink needs the digest before it seals (the programmatic ingest
//! session declares plaintext length and SHA-256 at create), so the file is
//! pulled twice inside the link's lifetime: once here to verify, once
//! streamed into the sink, which must refuse bytes that differ.

use futures_util::{Stream, StreamExt};
use nntune_music_source::transport::{HttpRequest, Method};
use nntune_music_source::{MusicSourceConfig, SignedLink};
use sha2::{Digest, Sha256};

use super::HandoffError;

/// Largest file accepted, in bytes (lossless album tracks stay far below).
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Another upload holds these bytes' digest lease (up to an hour, even after
/// it failed), so an upload now could never publish. The pull waits it out.
pub const DIGEST_RESERVED: &str = "fulfilment_digest_reserved";

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn refuse(code: &'static str) -> HandoffError {
    HandoffError {
        retryable: false,
        code,
    }
}

pub(super) fn retry(code: &'static str) -> HandoffError {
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
    let url = &link.url;
    let plain = url.len() <= 4096 && url.bytes().all(|b| b.is_ascii_graphic());
    // Parsed origins, so an explicit default port still matches.
    let same_origin = match (url::Url::parse(config.base_url()), url::Url::parse(url)) {
        (Ok(base), Ok(u)) => {
            u.scheme() == "https"
                && u.origin() == base.origin()
                && u.username().is_empty()
                && u.password().is_none()
        }
        _ => false,
    };
    if !same_origin || !plain || url.contains(['#', '\\']) {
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

/// Counts and hashes bytes, refusing any past `want`.
pub(super) struct Meter {
    want: u64,
    seen: u64,
    hasher: Sha256,
}

impl Meter {
    pub(super) fn new(want: u64) -> Self {
        let hasher = Sha256::new();
        Self {
            want,
            seen: 0,
            hasher,
        }
    }
    /// False, without hashing it, for a chunk that would overrun `want`.
    pub(super) fn take(&mut self, chunk: &[u8]) -> bool {
        let seen = self.seen.saturating_add(chunk.len() as u64);
        if seen > self.want {
            return false;
        }
        self.seen = seen;
        self.hasher.update(chunk);
        true
    }
    /// The hex digest, when exactly `want` bytes arrived.
    pub(super) fn finish(self) -> Option<String> {
        (self.seen == self.want).then(|| hex(&self.hasher.finalize()))
    }
}

pub(super) fn check_size(declared: u64) -> Result<(), HandoffError> {
    let ok = (1..=MAX_FILE_BYTES).contains(&declared);
    ok.then_some(()).ok_or(refuse("file_size_refused"))
}

/// Hash `body` while streaming: exactly `declared_bytes` (stopping at the
/// first overrun), and a declared `sha256` must equal the digest. A short
/// body is retried (Workers report a dropped connection as a clean end).
pub async fn verify_stream<S, E>(
    body: S,
    declared_bytes: u64,
    declared_sha256: Option<&str>,
) -> Result<VerifiedFile, HandoffError>
where
    S: Stream<Item = Result<Vec<u8>, E>>,
{
    check_size(declared_bytes)?;
    let (mut body, mut meter) = (std::pin::pin!(body), Meter::new(declared_bytes));
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| retry("download_interrupted"))?;
        if !meter.take(&chunk) {
            return Err(refuse("file_size_mismatch"));
        }
    }
    let sha256 = meter.finish().ok_or(retry("download_short"))?;
    if declared_sha256.is_some_and(|d| !d.eq_ignore_ascii_case(&sha256)) {
        return Err(refuse("file_digest_mismatch"));
    }
    let bytes = declared_bytes;
    Ok(VerifiedFile { bytes, sha256 })
}

/// Pass two, held to the verified bytes: an overrun, a short body or another
/// digest ends the stream with an error before the sink can see its end.
pub fn held_to<B>(body: B, verified: &VerifiedFile) -> impl Stream<Item = Result<Vec<u8>, ()>>
where
    B: Stream<Item = Result<Vec<u8>, ()>>,
{
    let digest = verified.sha256.clone();
    let start = (Box::pin(body), Some(Meter::new(verified.bytes)));
    futures_util::stream::unfold(start, move |(mut body, meter)| {
        let digest = digest.clone();
        async move {
            let mut meter = meter?;
            match body.next().await {
                Some(Ok(chunk)) if meter.take(&chunk) => Some((Ok(chunk), (body, Some(meter)))),
                None => (meter.finish() != Some(digest)).then(|| (Err(()), (body, None))),
                _ => Some((Err(()), (body, None))),
            }
        }
    })
}
