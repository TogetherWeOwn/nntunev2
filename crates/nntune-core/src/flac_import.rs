//! One pass verifies the FLAC, retains metadata as evidence and identifies
//! the decoded samples. The storage plan preserves the original audio frames.
//! The optional fingerprint comes from that same decode.

use std::ops::Range;

use sha2::{Digest, Sha256};

#[cfg(feature = "fingerprint")]
use crate::flac_fingerprint::FingerprintFeed;
#[cfg(feature = "fingerprint")]
pub use crate::flac_fingerprint::{AcousticFingerprint, NoFingerprint, FINGERPRINT_SECONDS};
use crate::flac_preamble::MetadataSink;
pub use crate::flac_prepare::FlacSeekIndex;
use crate::flac_prepare::{stored_preamble, CHANNEL_MASK};
use crate::flac_stream::{pcm_bytes, FlacStream, StreamObserver};

/// Metadata blocks per file, STREAMINFO included.
pub const MAX_BLOCKS: usize = 1024;
/// Metadata payload bytes held as evidence across all kept blocks.
pub const MAX_EVIDENCE_BYTES: usize = 16 << 20;
/// Fields in the comment block, so tiny fields cannot multiply memory.
pub const MAX_FIELDS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportError {
    /// Not one complete, valid native FLAC stream: framing, CRCs, frame
    /// order, a format change, truncation, trailing bytes, or samples that do
    /// not match the STREAMINFO MD5.
    InvalidStream,
    /// A comment, picture or channel mask is malformed, or there are two
    /// comment blocks.
    InvalidMetadata,
    /// More than [`MAX_BLOCKS`] blocks, [`MAX_EVIDENCE_BYTES`] of metadata or
    /// [`MAX_FIELDS`] comment fields.
    MetadataLimit,
    /// Valid, but STREAMINFO does not declare the length, or the channel mask
    /// does not name one speaker per channel, so the samples are not proven
    /// complete and in a known order.
    Unproven,
    /// The audio pushed after the stored preamble is not the received audio.
    AudioChanged,
}

/// SHA-256 and length of one whole byte stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileDigest {
    pub sha256: [u8; 32],
    pub bytes: u64,
}

/// The exact decoded audio. Two tracks may share stored audio only when
/// these are equal and both belong to the same owner, environment and
/// library. Only [`FlacImporter`] makes or changes one, so tags, a declared
/// hash or a fingerprint cannot stand in for it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ExactAudio {
    sample_rate: u32,
    bits_per_sample: u8,
    channels: u8,
    channel_mask: u32,
    samples: u64,
    decoded_sha256: [u8; 32],
}

impl ExactAudio {
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn bits_per_sample(&self) -> u8 {
        self.bits_per_sample
    }

    pub fn channels(&self) -> u8 {
        self.channels
    }

    /// WAVEFORMATEXTENSIBLE speaker mask: the declared one, otherwise the
    /// FLAC default for the channel count.
    pub fn channel_mask(&self) -> u32 {
        self.channel_mask
    }

    /// Samples per channel.
    pub fn samples(&self) -> u64 {
        self.samples
    }

    /// SHA-256 of every sample in FLAC's MD5 layout: signed little-endian,
    /// interleaved in channel order, each sample in whole bytes.
    pub fn decoded_sha256(&self) -> [u8; 32] {
        self.decoded_sha256
    }

    /// `flac-pcm.{bits}b.{rate}hz.{channels}ch.{mask:#x}.{samples}.{sha256}`.
    pub fn key(&self) -> String {
        format!(
            "flac-pcm.{}b.{}hz.{}ch.{:#x}.{}.{}",
            self.bits_per_sample,
            self.sample_rate,
            self.channels,
            self.channel_mask,
            self.samples,
            hex(&self.decoded_sha256)
        )
    }
}

/// What the received file declared, kept before anything is stored.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SourceMetadata {
    /// Every metadata block in file order, STREAMINFO first.
    pub blocks: Vec<SourceBlock>,
    /// The comment block's vendor string, when there is a comment block.
    pub vendor: Option<String>,
    /// Every comment field in file order, names as written, repeats kept.
    pub fields: Vec<SourceField>,
    pub pictures: Vec<SourcePicture>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SourceBlock {
    /// RFC 9639 block type.
    pub kind: u8,
    /// Offset of the block header in the received file.
    pub offset: u64,
    pub len: u32,
    pub sha256: [u8; 32],
    /// The raw payload, except for PADDING and SEEKTABLE, and for comments
    /// and pictures, which are parsed into `fields` and `pictures`.
    pub payload: Option<Vec<u8>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SourceField {
    /// Index of the comment block in `blocks`.
    pub block: usize,
    pub name: String,
    pub value: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SourcePicture {
    /// Index of the picture block in `blocks`.
    pub block: usize,
    pub picture_type: u32,
    pub mime: String,
    pub description: String,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub colors: u32,
    pub sha256: [u8; 32],
    pub data: Vec<u8>,
}

#[derive(Debug)]
pub struct FlacImport {
    pub received: FileDigest,
    pub audio: ExactAudio,
    pub source: SourceMetadata,
    pub storage: StoragePlan,
    /// Evidence from the same decode, never identity: see [`ExactAudio`].
    #[cfg(feature = "fingerprint")]
    pub fingerprint: Result<AcousticFingerprint, NoFingerprint>,
}

/// A FLAC holding only playback information: the source STREAMINFO, the
/// declared channel mask and a seek table, then the received audio frames.
#[derive(Debug)]
pub struct StoragePlan {
    preamble: Vec<u8>,
    source_audio: Range<u64>,
    audio_sha256: [u8; 32],
    seek: FlacSeekIndex,
}

impl StoragePlan {
    pub fn preamble(&self) -> &[u8] {
        &self.preamble
    }

    /// Bytes of the received file to store after the preamble, unchanged.
    pub fn source_audio(&self) -> Range<u64> {
        self.source_audio.clone()
    }

    pub fn stored_bytes(&self) -> u64 {
        self.preamble.len() as u64 + (self.source_audio.end - self.source_audio.start)
    }

    /// Seek geometry of the stored file.
    pub fn seek(&self) -> &FlacSeekIndex {
        &self.seek
    }

    /// Digest of the stored file with the preamble already in it. Push the
    /// audio bytes as they are written after the preamble.
    pub fn stored_digest(&self) -> StoredDigest<'_> {
        StoredDigest {
            plan: self,
            stored: Sha256::new_with_prefix(&self.preamble),
            audio: Sha256::new(),
            audio_bytes: 0,
        }
    }
}

pub struct StoredDigest<'a> {
    plan: &'a StoragePlan,
    stored: Sha256,
    audio: Sha256,
    audio_bytes: u64,
}

impl StoredDigest<'_> {
    pub fn push(&mut self, audio: &[u8]) -> Result<(), ImportError> {
        let planned = self.plan.source_audio.end - self.plan.source_audio.start;
        let written = self.audio_bytes + audio.len() as u64;
        if written > planned {
            return Err(ImportError::AudioChanged);
        }
        self.stored.update(audio);
        self.audio.update(audio);
        self.audio_bytes = written;
        Ok(())
    }

    pub fn finish(self) -> Result<FileDigest, ImportError> {
        if <[u8; 32]>::from(self.audio.finalize()) != self.plan.audio_sha256 {
            return Err(ImportError::AudioChanged);
        }
        Ok(FileDigest {
            sha256: self.stored.finalize().into(),
            bytes: self.plan.stored_bytes(),
        })
    }
}

/// Push the received file in chunks of any size, then finish.
pub struct FlacImporter {
    stream: FlacStream,
    evidence: Evidence,
    received: Sha256,
    received_bytes: u64,
    failed: Option<ImportError>,
}

impl Default for FlacImporter {
    fn default() -> Self {
        Self {
            stream: FlacStream::new(true),
            evidence: Evidence::default(),
            received: Sha256::new(),
            received_bytes: 0,
            failed: None,
        }
    }
}

impl FlacImporter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<(), ImportError> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        self.received.update(chunk);
        self.received_bytes += chunk.len() as u64;
        let streamed = self.stream.push_observed(chunk, &mut self.evidence);
        let result = match (self.evidence.fault, streamed) {
            (Some(fault), _) => Err(fault),
            (None, Err(())) => Err(ImportError::InvalidStream),
            (None, Ok(())) => Ok(()),
        };
        self.failed = result.err();
        result
    }

    pub fn finish(self) -> Result<FlacImport, ImportError> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        let info = self
            .stream
            .stream_info()
            .ok_or(ImportError::InvalidStream)?;
        let mut seek = self
            .stream
            .finish_with_index()
            .ok()
            .flatten()
            .ok_or(ImportError::InvalidStream)?;
        let evidence = self.evidence;
        let channel_mask = evidence
            .mask
            .unwrap_or_else(|| default_channel_mask(info.channels));
        if info.total_samples == 0 || channel_mask.count_ones() != u32::from(info.channels) {
            return Err(ImportError::Unproven);
        }
        if evidence.values != info.total_samples * u64::from(info.channels) {
            return Err(ImportError::InvalidStream);
        }
        let stream_info = evidence.stream_info.ok_or(ImportError::InvalidStream)?;
        let preamble = stored_preamble(&stream_info, evidence.mask, &mut seek);
        Ok(FlacImport {
            received: FileDigest {
                sha256: self.received.finalize().into(),
                bytes: self.received_bytes,
            },
            audio: ExactAudio {
                sample_rate: info.sample_rate,
                bits_per_sample: info.bits_per_sample,
                channels: info.channels,
                channel_mask,
                samples: info.total_samples,
                decoded_sha256: evidence.decoded.finalize().into(),
            },
            source: evidence.source,
            storage: StoragePlan {
                preamble,
                source_audio: self.received_bytes - evidence.audio_bytes..self.received_bytes,
                audio_sha256: evidence.audio.finalize().into(),
                seek,
            },
            #[cfg(feature = "fingerprint")]
            fingerprint: evidence.fingerprint.finish(),
        })
    }
}

/// RFC 9639 §9.1.3 channel order as WAVEFORMATEXTENSIBLE speakers.
fn default_channel_mask(channels: u8) -> u32 {
    match channels {
        1 => 0x4,
        2 => 0x3,
        3 => 0x7,
        4 => 0x33,
        5 => 0x37,
        6 => 0x3f,
        7 => 0x70f,
        _ => 0x63f,
    }
}

#[derive(Default)]
struct Evidence {
    source: SourceMetadata,
    open: Option<OpenBlock>,
    next_offset: u64,
    kept: usize,
    stream_info: Option<[u8; 34]>,
    mask: Option<u32>,
    fault: Option<ImportError>,
    decoded: Sha256,
    values: u64,
    audio: Sha256,
    audio_bytes: u64,
    #[cfg(feature = "fingerprint")]
    fingerprint: FingerprintFeed,
}

struct OpenBlock {
    kind: u8,
    offset: u64,
    len: u32,
    left: u32,
    sha256: Sha256,
    payload: Option<Vec<u8>>,
}

impl Evidence {
    fn fail(&mut self, error: ImportError) {
        self.fault.get_or_insert(error);
    }

    fn close(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        let mut payload = open.payload;
        if let Err(error) = self.parse(open.kind, &mut payload) {
            return self.fail(error);
        }
        self.source.blocks.push(SourceBlock {
            kind: open.kind,
            offset: open.offset,
            len: open.len,
            sha256: open.sha256.finalize().into(),
            payload,
        });
    }

    /// Moves a comment or picture payload into its parsed form.
    fn parse(&mut self, kind: u8, payload: &mut Option<Vec<u8>>) -> Result<(), ImportError> {
        let malformed = ImportError::InvalidMetadata;
        let block = self.source.blocks.len();
        match kind {
            0 => {
                let info = payload.as_deref().and_then(|info| info.try_into().ok());
                self.stream_info = Some(info.ok_or(malformed)?);
            }
            4 => {
                if self.source.vendor.is_some() {
                    return Err(malformed);
                }
                let (vendor, fields) = parse_comment(&payload.take().ok_or(malformed)?, block)?;
                self.mask = channel_mask(&fields).ok_or(malformed)?;
                self.source.vendor = Some(vendor);
                self.source.fields = fields;
            }
            6 => {
                let picture = parse_picture(payload.take().ok_or(malformed)?, block);
                self.source.pictures.push(picture.ok_or(malformed)?);
            }
            _ => {}
        }
        Ok(())
    }
}

impl MetadataSink for Evidence {
    fn block(&mut self, kind: u8, len: u32) {
        if self.fault.is_some() {
            return;
        }
        if self.source.blocks.len() == MAX_BLOCKS {
            return self.fail(ImportError::MetadataLimit);
        }
        let payload = if matches!(kind, 1 | 3) {
            None
        } else {
            let size = len as usize;
            let mut payload = Vec::new();
            if size > MAX_EVIDENCE_BYTES - self.kept || payload.try_reserve_exact(size).is_err() {
                return self.fail(ImportError::MetadataLimit);
            }
            self.kept += size;
            Some(payload)
        };
        let offset = self.next_offset.max(4);
        self.next_offset = offset + 4 + u64::from(len);
        self.open = Some(OpenBlock {
            kind,
            offset,
            len,
            left: len,
            sha256: Sha256::new(),
            payload,
        });
        if len == 0 {
            self.close();
        }
    }

    fn payload(&mut self, bytes: &[u8]) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(left) = u32::try_from(bytes.len())
            .ok()
            .and_then(|n| open.left.checked_sub(n))
        else {
            return self.fail(ImportError::InvalidStream);
        };
        open.left = left;
        open.sha256.update(bytes);
        if let Some(payload) = &mut open.payload {
            payload.extend_from_slice(bytes);
        }
        if left == 0 && !bytes.is_empty() {
            self.close();
        }
    }
}

impl StreamObserver for Evidence {
    #[cfg(feature = "fingerprint")]
    fn stream(&mut self, info: &crate::flac_preamble::StreamInfo) {
        self.fingerprint.start(info);
    }

    fn wants_pcm(&self) -> bool {
        true
    }

    fn audio(&mut self, bytes: &[u8]) {
        self.audio.update(bytes);
        self.audio_bytes += bytes.len() as u64;
    }

    fn frame(&mut self, depth: u8, pcm: &[i32]) {
        let decoded = &mut self.decoded;
        pcm_bytes(depth, pcm, |bytes| decoded.update(bytes));
        self.values += pcm.len() as u64;
        #[cfg(feature = "fingerprint")]
        self.fingerprint.frame(depth, pcm);
    }
}

fn take<'a>(bytes: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (head, rest) = bytes.split_at_checked(len)?;
    *bytes = rest;
    Some(head)
}

fn be32(bytes: &mut &[u8]) -> Option<u32> {
    let (word, rest) = bytes.split_first_chunk::<4>()?;
    *bytes = rest;
    Some(u32::from_be_bytes(*word))
}

fn le32(bytes: &mut &[u8]) -> Option<u32> {
    let (word, rest) = bytes.split_first_chunk::<4>()?;
    *bytes = rest;
    Some(u32::from_le_bytes(*word))
}

fn utf8(bytes: &[u8]) -> Option<String> {
    str::from_utf8(bytes).ok().map(String::from)
}

fn parse_comment(
    mut bytes: &[u8],
    block: usize,
) -> Result<(String, Vec<SourceField>), ImportError> {
    let malformed = ImportError::InvalidMetadata;
    let len = le32(&mut bytes).ok_or(malformed)? as usize;
    let vendor = take(&mut bytes, len).and_then(utf8).ok_or(malformed)?;
    let count = le32(&mut bytes).ok_or(malformed)? as usize;
    if count > MAX_FIELDS {
        return Err(ImportError::MetadataLimit);
    }
    let fields = (0..count)
        .map(|_| field(&mut bytes, block).ok_or(malformed))
        .collect::<Result<Vec<_>, _>>()?;
    if !bytes.is_empty() {
        return Err(malformed);
    }
    Ok((vendor, fields))
}

fn field(bytes: &mut &[u8], block: usize) -> Option<SourceField> {
    let len = le32(bytes)? as usize;
    let (name, value) = str::from_utf8(take(bytes, len)?).ok()?.split_once('=')?;
    if name.is_empty() || !name.bytes().all(|b| (0x20..=0x7d).contains(&b)) {
        return None;
    }
    Some(SourceField {
        block,
        name: name.into(),
        value: value.into(),
    })
}

/// `Some(None)` when no field declares a mask; `None` when one is malformed
/// or repeated.
fn channel_mask(fields: &[SourceField]) -> Option<Option<u32>> {
    let mut mask = None;
    for field in fields {
        if !field.name.eq_ignore_ascii_case(CHANNEL_MASK) {
            continue;
        }
        let hex = field
            .value
            .strip_prefix("0x")
            .or_else(|| field.value.strip_prefix("0X"))?;
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let value = u32::from_str_radix(hex, 16).ok().filter(|&v| v < 1 << 18)?;
        if mask.replace(value).is_some() {
            return None;
        }
    }
    Some(mask)
}

fn parse_picture(mut payload: Vec<u8>, block: usize) -> Option<SourcePicture> {
    let mut bytes = payload.as_slice();
    let picture_type = be32(&mut bytes)?;
    let len = be32(&mut bytes)? as usize;
    let mime = take(&mut bytes, len)?;
    if !mime.iter().all(|b| (0x20..=0x7e).contains(b)) {
        return None;
    }
    let mime = utf8(mime)?;
    let len = be32(&mut bytes)? as usize;
    let description = utf8(take(&mut bytes, len)?)?;
    let [width, height, depth, colors, len] = [(); 5].map(|()| be32(&mut bytes));
    if bytes.len() != len? as usize {
        return None;
    }
    let start = payload.len() - bytes.len();
    payload.drain(..start);
    Some(SourcePicture {
        block,
        picture_type,
        mime,
        description,
        width: width?,
        height: height?,
        depth: depth?,
        colors: colors?,
        sha256: Sha256::digest(&payload).into(),
        data: payload,
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
#[path = "flac_import_tests.rs"]
mod tests;
