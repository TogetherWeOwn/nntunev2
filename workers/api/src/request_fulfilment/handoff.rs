use futures_util::Stream;
use nntune_music_source::transport::HttpRequest;
use nntune_music_source::{MusicSourceConfig, SignedLink};
use sha2::{Digest, Sha256};

use super::pull::{check_size, hex, refuse, verify_flac_stream};
use super::{download_request, held_to, verify_stream, VerifiedFile};
use super::{FileProgress, HandoffError, IngestHandoff, IngestStatus, PulledFile};

const LINK_REUSE_SECS: u64 = 120;

#[derive(Clone, Copy, Debug)]
pub struct SinkFile<'a> {
    pub request_id: &'a str,
    pub file: &'a FileProgress,
    pub release_mbid: Option<&'a str>,
}

#[allow(async_fn_in_trait)]
pub trait Download {
    type Body: Stream<Item = Result<Vec<u8>, ()>>;
    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError>;
}

#[allow(async_fn_in_trait)]
pub trait Regrant {
    async fn regrant(
        &self,
        file: &PulledFile,
        now_unix: &dyn Fn() -> u64,
    ) -> Result<SignedLink, HandoffError>;
}

#[allow(async_fn_in_trait)]
pub trait IngestSink {
    async fn ingest<B: Stream<Item = Result<Vec<u8>, ()>>>(
        &self,
        ticket: &str,
        file: SinkFile<'_>,
        verified: &VerifiedFile,
        body: B,
    ) -> Result<(), HandoffError>;
    async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError>;
    async fn serving(&self, file: SinkFile<'_>) -> Result<Option<String>, HandoffError>;
    async fn adopt_twin(
        &self,
        ticket: &str,
        file: SinkFile<'_>,
        verified: &VerifiedFile,
    ) -> Result<Option<String>, HandoffError>;
    async fn release(&self, tickets: &[String]) -> Result<(), HandoffError>;
}

pub fn ticket_for(file: &PulledFile) -> String {
    let mut h = Sha256::new();
    h.update(file.request_id.as_bytes());
    h.update([0]);
    h.update(file.file.file_id.as_bytes());
    format!("rf-{}", &hex(&h.finalize())[..32])
}

fn sink_file(file: &PulledFile) -> SinkFile<'_> {
    SinkFile {
        request_id: &file.request_id,
        file: &file.file,
        release_mbid: file.release_mbid.as_deref(),
    }
}

pub struct SourceHandoff<D, G, S, C> {
    pub config: MusicSourceConfig,
    pub download: D,
    pub regrant: G,
    pub sink: S,
    pub now_unix: C,
}

impl<D, G, S, C> IngestHandoff for SourceHandoff<D, G, S, C>
where
    D: Download,
    G: Regrant,
    S: IngestSink,
    C: Fn() -> u64,
{
    async fn check(&self, file: &PulledFile) -> Result<Option<VerifiedFile>, HandoffError> {
        let meta = sink_file(file);
        if self.sink.status(&ticket_for(file)).await?.is_some()
            || self.sink.serving(meta).await?.is_some()
        {
            return Ok(None);
        }
        let declared = file.file.bytes.ok_or(refuse("file_size_unknown"))?;
        check_size(declared)?;
        let request = download_request(&self.config, &file.link, (self.now_unix)())?;
        let body = self.download.open(request).await?;
        let verified = verify_flac_stream(body, declared, file.file.sha256.as_deref()).await?;
        Ok(Some(verified))
    }

    async fn submit(&self, file: &PulledFile) -> Result<String, HandoffError> {
        let ticket = ticket_for(file);
        if self.sink.status(&ticket).await?.is_some() {
            return Ok(ticket);
        }
        let meta = sink_file(file);
        if let Some(serving) = self.sink.serving(meta).await? {
            return Ok(serving);
        }
        let declared = file.file.bytes.ok_or(refuse("file_size_unknown"))?;
        check_size(declared)?;
        let open = |link: &SignedLink| {
            let request = download_request(&self.config, link, (self.now_unix)());
            async move { self.download.open(request?).await }
        };
        let verified = match (file.file.checked, file.file.sha256.as_deref()) {
            (true, Some(sha256)) => VerifiedFile {
                bytes: declared,
                sha256: sha256.to_owned(),
            },
            (_, declared_sha256) => {
                let first = open(&file.link).await?;
                verify_stream(first, declared, declared_sha256).await?
            }
        };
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

    async fn release(&self, tickets: &[String]) -> Result<(), HandoffError> {
        self.sink.release(tickets).await
    }

    async fn poll(&self, ticket: &str) -> Result<IngestStatus, HandoffError> {
        self.sink
            .status(ticket)
            .await?
            .ok_or(refuse("unknown_ticket"))
    }
}
