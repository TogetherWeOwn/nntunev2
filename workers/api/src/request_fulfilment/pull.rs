use futures_util::{Stream, StreamExt};
use nntune_core::flac_check::FlacCheck;
use nntune_music_source::transport::{HttpRequest, Method};
use nntune_music_source::{MusicSourceConfig, SignedLink};
use sha2::{Digest, Sha256};

use super::HandoffError;

pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedFile {
    pub bytes: u64,
    pub sha256: String,
}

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
    pub(super) fn take(&mut self, chunk: &[u8]) -> bool {
        let seen = self.seen.saturating_add(chunk.len() as u64);
        if seen > self.want {
            return false;
        }
        self.seen = seen;
        self.hasher.update(chunk);
        true
    }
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

/// [`verify_stream`] that also decodes the whole body as FLAC and checks its
/// audio checksum, so a release is checked file by file before any of it is
/// published.
pub async fn verify_flac_stream<S, E>(
    body: S,
    declared_bytes: u64,
    declared_sha256: Option<&str>,
) -> Result<VerifiedFile, HandoffError>
where
    S: Stream<Item = Result<Vec<u8>, E>>,
{
    let (mut flac, mut decoded) = (FlacCheck::default(), true);
    let body = body.inspect(|chunk| {
        if let Ok(chunk) = chunk {
            decoded &= flac.push(chunk);
        }
    });
    let verified = verify_stream(body, declared_bytes, declared_sha256).await?;
    match decoded && flac.finish() {
        true => Ok(verified),
        false => Err(refuse("fulfilment_invalid_flac")),
    }
}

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
