//! Pin every pass to the received SHA-256. Decode and plan first, verify the
//! stored FLAC digest before recording anything, then require the upload
//! stream to match that digest again.

use std::ops::Range;

use futures_util::{Stream, StreamExt};
use nntune_core::flac_import::{
    ExactAudio, FileDigest, FlacImport, FlacImporter, ImportError, StoragePlan,
};

use super::import::Decoded;
use super::placement::{Delivered, Proof};
use super::pull::{hex, refuse, retry};
use super::{HandoffError, VerifiedFile};

/// A heard file decoded, with the digest its stored FLAC must have and the
/// proof, if any, that its exact samples are the audio approved at its position.
pub struct Imported {
    pub received: VerifiedFile,
    pub import: FlacImport,
    pub stored: FileDigest,
    pub proof: Option<Proof>,
}

/// A file whose comments or pictures don't read whole. Its tags are refused
/// before its audio is decoded, so this says nothing about the audio.
pub const UNREADABLE_TAGS: &str = "fulfilment_unreadable_tags";

fn import_error(error: ImportError) -> HandoffError {
    match error {
        ImportError::Unproven => refuse("fulfilment_audio_unproven"),
        ImportError::MetadataLimit => refuse("fulfilment_flac_metadata_limit"),
        ImportError::AudioChanged => changed(),
        ImportError::InvalidStream => refuse("fulfilment_invalid_flac"),
        ImportError::InvalidMetadata => refuse(UNREADABLE_TAGS),
    }
}

fn changed() -> HandoffError {
    retry("fulfilment_download_changed")
}

pub fn decoded(audio: &ExactAudio) -> Decoded {
    Decoded {
        sha256: audio.decoded_sha256(),
        sample_rate: audio.sample_rate(),
        bits_per_sample: audio.bits_per_sample(),
        channels: audio.channels(),
        channel_mask: Some(audio.channel_mask()),
        samples: audio.samples(),
    }
}

/// What a file the core import read whole shows about itself: its exact
/// samples, every comment in file order, repeats kept, and their length.
pub fn delivered(import: &FlacImport) -> Delivered {
    let audio = decoded(&import.audio);
    let fields = import.source.fields.iter();
    let ms = (audio.samples > 0).then(|| audio.samples * 1000);
    let ms = ms.and_then(|ms| ms.checked_div(u64::from(audio.sample_rate)));
    Delivered {
        audio: Some(audio),
        tags: fields.map(|f| (f.name.clone(), f.value.clone())).collect(),
        length_ms: ms.and_then(|ms| u32::try_from(ms).ok()),
        sounds_like: None,
    }
}

/// First pass: the whole file through the core import.
pub async fn import<B: Stream<Item = Result<Vec<u8>, ()>>>(
    body: B,
    received: &VerifiedFile,
) -> Result<FlacImport, HandoffError> {
    let mut body = std::pin::pin!(body);
    let (mut importer, mut failed) = (FlacImporter::new(), Ok(()));
    // Read to the end even after a failure: bytes that are not the heard file
    // are a changed download, not an invalid one.
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|()| changed())?;
        if failed.is_ok() {
            failed = importer.push(&chunk);
        }
    }
    failed.map_err(import_error)?;
    let import = importer.finish().map_err(import_error)?;
    let heard = (import.received.bytes, hex(&import.received.sha256));
    if heard != (received.bytes, received.sha256.clone()) {
        return Err(changed());
    }
    Ok(import)
}

/// The part of a chunk at `at` that lies in the audio range.
fn audio_part<'a>(chunk: &'a [u8], at: u64, audio: &Range<u64>) -> &'a [u8] {
    let len = chunk.len() as u64;
    let start = audio.start.saturating_sub(at).min(len);
    let end = audio.end.saturating_sub(at).clamp(start, len);
    &chunk[start as usize..end as usize]
}

/// Second pass: the stored FLAC's digest, proving the audio is unchanged.
pub async fn stored_digest<B: Stream<Item = Result<Vec<u8>, ()>>>(
    body: B,
    plan: &StoragePlan,
) -> Result<FileDigest, HandoffError> {
    let mut body = std::pin::pin!(body);
    let (audio, mut digest, mut at) = (plan.source_audio(), plan.stored_digest(), 0);
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|()| changed())?;
        digest
            .push(audio_part(&chunk, at, &audio))
            .map_err(import_error)?;
        at += chunk.len() as u64;
    }
    digest.finish().map_err(import_error)
}

/// Third pass: the stored FLAC, its preamble then the received audio. It ends
/// in an error unless the audio is exactly what the second pass digested.
#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
pub fn stored_flac<'a, B>(
    body: B,
    plan: &'a StoragePlan,
    stored: FileDigest,
) -> impl Stream<Item = Result<Vec<u8>, ()>> + 'a
where
    B: Stream<Item = Result<Vec<u8>, ()>> + 'a,
{
    let preamble = Ok(plan.preamble().to_vec());
    let start = (Box::pin(body), plan.stored_digest(), 0);
    let audio = futures_util::stream::unfold(Some(start), move |state| async move {
        let (mut body, mut digest, mut at) = state?;
        loop {
            let chunk = match body.next().await {
                Some(Ok(chunk)) => chunk,
                Some(Err(())) => return Some((Err(()), None)),
                // Only the audio the second pass digested ends cleanly.
                None => return (digest.finish() != Ok(stored)).then_some((Err(()), None)),
            };
            let part = audio_part(&chunk, at, &plan.source_audio()).to_vec();
            at += chunk.len() as u64;
            if digest.push(&part).is_err() {
                return Some((Err(()), None));
            }
            if !part.is_empty() {
                return Some((Ok(part), Some((body, digest, at))));
            }
        }
    });
    futures_util::stream::once(async { preamble }).chain(audio)
}
