use std::collections::BTreeMap;

use futures_util::{Stream, StreamExt};
use nntune_music_source::transport::HttpRequest;
use nntune_music_source::{MusicSourceConfig, SignedLink};
use sha2::{Digest, Sha256};

use nntune_core::flac_import::FlacImporter;

use super::import::Decoded;
use super::placement::Reference;
use super::pull::{check_size, hex, refuse, verify_flac_stream};
use super::stored_import::{self, decoded, delivered, Imported};
use super::{download_request, held_to, verify_stream, VerifiedFile};
use super::{
    Checked, Entry, FileProgress, HandoffError, IngestHandoff, IngestStatus, PulledFile, Released,
    Staged, Target,
};

const LINK_REUSE_SECS: u64 = 120;

#[derive(Clone, Copy, Debug)]
pub struct SinkFile<'a> {
    pub request_id: &'a str,
    pub file: &'a FileProgress,
    pub release_mbid: Option<&'a str>,
}

#[allow(
    async_fn_in_trait,
    reason = "single-threaded Workers runtime needs no Send bound"
)]
pub trait Download {
    type Body: Stream<Item = Result<Vec<u8>, ()>>;
    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError>;
}

#[allow(
    async_fn_in_trait,
    reason = "single-threaded Workers runtime needs no Send bound"
)]
pub trait Regrant {
    async fn regrant(
        &self,
        file: &PulledFile,
        now_unix: &dyn Fn() -> u64,
    ) -> Result<SignedLink, HandoffError>;
}

#[allow(
    async_fn_in_trait,
    reason = "single-threaded Workers runtime needs no Send bound"
)]
pub trait IngestSink {
    /// Stores a decoded file, staged when it is a new import, until its
    /// release. `open` downloads it again, held to the heard bytes, when its
    /// stored FLAC has to be uploaded.
    async fn ingest<B, O>(
        &self,
        ticket: &str,
        file: SinkFile<'_>,
        imported: &Imported,
        open: O,
    ) -> Result<Option<Staged>, HandoffError>
    where
        B: Stream<Item = Result<Vec<u8>, ()>>,
        O: AsyncFn() -> Result<B, HandoffError>;
    async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError>;
    async fn serving(&self, file: SinkFile<'_>) -> Result<Option<String>, HandoffError>;
    async fn release(&self, release: &str, entries: &[Entry]) -> Result<(), HandoffError>;
    /// The reference audio recorded at each position of a release.
    async fn approved(&self, _release_mbid: &str) -> Result<Vec<Reference>, HandoffError> {
        Ok(Vec::new())
    }
    async fn audio(&self, _ticket: &str) -> Result<Option<Decoded>, HandoffError> {
        Ok(None)
    }
    async fn staged(&self, _import: &str) -> Result<Option<Decoded>, HandoffError> {
        Ok(None)
    }
    async fn released(&self, _release: &str, _entries: &[Entry]) -> Result<Released, HandoffError> {
        Ok(Released::Unproven)
    }
    async fn playing(
        &self,
        _wanted: &[(Target, Option<String>)],
        _limit: usize,
    ) -> Result<Vec<Vec<String>>, HandoffError> {
        Ok(Vec::new())
    }
    async fn positions(
        &self,
        _release: &str,
    ) -> Result<Option<BTreeMap<(u32, u32), String>>, HandoffError> {
        Ok(None)
    }
    async fn unstage(&self, _tickets: &[String]) -> Result<(), HandoffError> {
        Ok(())
    }
    async fn link_covers(&self, _entries: &[Entry]) {}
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
        Ok(match self.check_heard(file).await? {
            Checked::Heard(verified, ..) => Some(verified),
            Checked::Serving(_) => None,
        })
    }

    async fn check_heard(&self, file: &PulledFile) -> Result<Checked, HandoffError> {
        let ticket = ticket_for(file);
        if self.sink.status(&ticket).await?.is_some() {
            return Ok(Checked::Serving(ticket));
        }
        if let Some(serving) = self.sink.serving(sink_file(file)).await? {
            return Ok(Checked::Serving(serving));
        }
        let declared = file.file.bytes.ok_or(refuse("file_size_unknown"))?;
        check_size(declared)?;
        let request = download_request(&self.config, &file.link, (self.now_unix)())?;
        let mut importer = Some(FlacImporter::new());
        let body = self.download.open(request).await?.inspect(|chunk| {
            if let Ok(chunk) = chunk {
                if importer.as_mut().is_some_and(|i| i.push(chunk).is_err()) {
                    importer = None;
                }
            }
        });
        let verified = verify_flac_stream(body, declared, file.file.sha256.as_deref()).await?;
        // A file the core import cannot read whole, comments included, shows
        // nothing: no audio and no claims.
        let import = importer.and_then(|i| i.finish().ok());
        let delivered = import.as_ref().map(delivered).unwrap_or_default();
        Ok(Checked::Heard(verified, delivered))
    }

    async fn approved(&self, release_mbid: &str) -> Result<Vec<Reference>, HandoffError> {
        self.sink.approved(release_mbid).await
    }

    async fn audio(&self, ticket: &str) -> Result<Option<Decoded>, HandoffError> {
        self.sink.audio(ticket).await
    }

    async fn staged(&self, import: &str) -> Result<Option<Decoded>, HandoffError> {
        self.sink.staged(import).await
    }

    async fn submit(&self, file: &PulledFile) -> Result<(String, Option<Staged>), HandoffError> {
        let ticket = ticket_for(file);
        if self.sink.status(&ticket).await?.is_some() {
            return Ok((ticket, None));
        }
        // Tags, codes and verified bytes travel with swapped audio: only a
        // file proven to be the audio approved at its position publishes.
        let proof = (file.file.proof.as_ref()).ok_or(refuse("fulfilment_proof_missing"))?;
        let meta = sink_file(file);
        if let Some(serving) = self.sink.serving(meta).await? {
            return Ok((serving, None));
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
        // Every later download is held to the heard bytes.
        let heard = async || {
            let link = if file.link.is_usable((self.now_unix)() + LINK_REUSE_SECS) {
                file.link.clone()
            } else {
                self.regrant.regrant(file, &self.now_unix).await?
            };
            Ok(held_to(open(&link).await?, &verified))
        };
        let import = stored_import::import(heard().await?, &verified).await?;
        let at = file.file.disc_number.zip(file.file.track_number);
        let release = file.release_mbid.as_deref().unwrap_or_default();
        let audio = decoded(&import.audio);
        if !proof.holds(release, at.unwrap_or_default(), Some(&audio)) {
            return Err(refuse("fulfilment_proof_changed"));
        }
        let stored = stored_import::stored_digest(heard().await?, &import.storage).await?;
        let imported = Imported {
            received: verified.clone(),
            import,
            stored,
            proof: file.file.proof.clone(),
        };
        let staged = self.sink.ingest(&ticket, meta, &imported, heard).await?;
        Ok((ticket, staged))
    }

    async fn release(&self, release: &str, entries: &[Entry]) -> Result<(), HandoffError> {
        self.sink.release(release, entries).await
    }

    async fn released(&self, release: &str, entries: &[Entry]) -> Result<Released, HandoffError> {
        self.sink.released(release, entries).await
    }

    async fn playing(
        &self,
        wanted: &[(Target, Option<String>)],
        limit: usize,
    ) -> Result<Vec<Vec<String>>, HandoffError> {
        self.sink.playing(wanted, limit).await
    }

    async fn positions(
        &self,
        release: &str,
    ) -> Result<Option<BTreeMap<(u32, u32), String>>, HandoffError> {
        self.sink.positions(release).await
    }

    async fn unstage(&self, tickets: &[String]) -> Result<(), HandoffError> {
        self.sink.unstage(tickets).await
    }

    async fn link_covers(&self, entries: &[Entry]) {
        self.sink.link_covers(entries).await
    }

    async fn poll(&self, ticket: &str) -> Result<IngestStatus, HandoffError> {
        self.sink
            .status(ticket)
            .await?
            .ok_or(refuse("unknown_ticket"))
    }
}
