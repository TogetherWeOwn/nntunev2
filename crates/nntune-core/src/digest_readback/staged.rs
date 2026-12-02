//! Enroll version-pinned ciphertext using checksums committed before presigning.

use super::*;
use crate::{
    digest_enrollment::DigestMap,
    digest_geometry::{DigestGeometry, CIPHERTEXT_PART_BYTES},
    media::{Header, KeyMode, Profile, VerifiedHeader},
    media_envelope::unwrap_scheme2,
    s3_locator::S3MediaMetadata,
};

/// Inputs resolved together from current, authorized session custody.
pub struct ProgrammaticReadback<'a> {
    pub bucket: &'a str,
    pub media: ReadbackPin<'a>,
    pub map_id: [u8; 16],
    pub plaintext_sha256: &'a [u8; 32],
    /// Application commitments in part-number order, written before signing.
    pub part_checksums: &'a [[u8; 32]],
}

pub struct ProgrammaticOrigin {
    pub manifest: OriginManifest,
    /// Canonical page bytes. At most 512 pages of at most 8,284 bytes each.
    pub pages: Vec<Vec<u8>>,
}

/// Verify the exact completed object, including each registered ciphertext
/// checksum before any chunk decryption. The caller supplies a version from
/// trusted completion and binds the opener to the trusted bucket and provider.
/// Store validation failure as a terminal outcome before accepting retries.
pub async fn enroll_programmatic<'a, B: ReadbackBody>(
    source: ProgrammaticReadback<'a>,
    envelope: EnrolledEnvelope<'_>,
    mut open: impl AsyncFnMut(ReadbackPin<'a>) -> Result<ReadbackResponse<B>, BodyReadbackError>,
) -> Result<ProgrammaticOrigin, EnrolledReadbackError> {
    use BodyReadbackError::{Content, Inventory};
    let context = envelope.context;
    let geometry = DigestGeometry::new(context.plaintext_len).ok_or(Inventory)?;
    let [_, environment, library, object, generation, provider] = context.identities;
    if source.media.configuration != provider
        || !source.media.version.is_some_and(valid_version_id)
        || !S3MediaMetadata::matches_target(source.bucket, source.media.object_key, context)
        || source.part_checksums.len() as u64
            != geometry.sealed_len().div_ceil(CIPHERTEXT_PART_BYTES)
    {
        return Err(Inventory.into());
    }
    let mut map = DigestMap::new(
        geometry,
        &[environment, library, object, generation, provider],
        source.map_id,
        context.header,
    )
    .map_err(|_| Inventory)?;
    if envelope.retained_record != envelope.trusted_record {
        return Err(EnrolledReadbackError::Envelope);
    }
    let key = unwrap_scheme2(envelope.authorized_root, context, envelope.retained_record).map_err(
        |error| match error {
            EnvelopeError::Authentication => EnrolledReadbackError::Authentication,
            _ => EnrolledReadbackError::Envelope,
        },
    )?;
    let key = FileKey::from_bytes(*key);
    let header = Header::from_bytes(&context.header);
    let verified = VerifiedHeader::verify(&Profile::nntune(), KeyMode::Random, &key, &header)
        .map_err(|_| EnrolledReadbackError::Envelope)?;
    let reader = verified
        .reader(context.plaintext_len)
        .map_err(|_| Inventory)?;
    let body = open_pinned(&mut open, source.media, geometry.sealed_len()).await?;
    let mut parts = CheckedParts {
        body,
        commitments: source.part_checksums.iter(),
        remaining: geometry.sealed_len(),
        buffer: Vec::new(),
        position: 0,
    };
    let mut wire_header = [0; 48];
    parts.fill(&mut wire_header).await?;
    reader
        .check_wire_header(&wire_header)
        .map_err(|_| Content(ReadbackError::Frame(RangeError::Header)))?;
    let mut media = FlacStream::default();
    let mut pages = Vec::with_capacity(geometry.pages() as usize);
    for index in 0..geometry.chunks() {
        let (length, _) = geometry.chunk(index).ok_or(Inventory)?;
        let mut sealed = vec![0; length as usize];
        parts.fill(&mut sealed).await?;
        let digest = Sha256::digest(&sealed).into();
        let plaintext = reader
            .open_chunk_with_precheck(u64::from(index), sealed, |_| Ok(()))
            .map_err(|_| EnrolledReadbackError::Authentication)?;
        media
            .push(&plaintext)
            .map_err(|_| Content(ReadbackError::MediaValidation))?;
        pages.extend(map.add(&plaintext, digest).map_err(|_| Inventory)?);
    }
    require_eof(&mut parts.body).await?;
    media
        .finish_with_index()
        .map_err(|_| Content(ReadbackError::MediaValidation))?;
    let manifest = map.finish().map_err(|_| Inventory)?;
    if manifest.plaintext_sha256() != source.plaintext_sha256 {
        return Err(Content(ReadbackError::PlaintextDigest).into());
    }
    Ok(ProgrammaticOrigin { manifest, pages })
}

impl From<BodyReadbackError> for EnrolledReadbackError {
    fn from(value: BodyReadbackError) -> Self {
        Self::Body(value)
    }
}

struct CheckedParts<'a, B> {
    body: B,
    commitments: std::slice::Iter<'a, [u8; 32]>,
    remaining: u64,
    buffer: Vec<u8>,
    position: usize,
}

impl<B: ReadbackBody> CheckedParts<'_, B> {
    async fn fill(&mut self, mut dest: &mut [u8]) -> Result<(), BodyReadbackError> {
        while !dest.is_empty() {
            if self.position == self.buffer.len() {
                let expected = self
                    .commitments
                    .next()
                    .ok_or(BodyReadbackError::Inventory)?;
                let length = self.remaining.min(CIPHERTEXT_PART_BYTES) as usize;
                if length == 0 {
                    return Err(BodyReadbackError::Inventory);
                }
                self.buffer.resize(length, 0);
                read_exact(&mut self.body, &mut self.buffer).await?;
                if <[u8; 32]>::from(Sha256::digest(&self.buffer)) != *expected {
                    return Err(BodyReadbackError::Content(ReadbackError::Failed));
                }
                self.remaining -= length as u64;
                self.position = 0;
            }
            let available = &self.buffer[self.position..];
            let length = dest.len().min(available.len());
            dest[..length].copy_from_slice(&available[..length]);
            self.position += length;
            dest = &mut dest[length..];
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/fixtures/programmatic_readback.rs"]
mod tests;
