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
    let key = unwrap_scheme2(envelope.authorized_root, context, envelope.retained_record)
        .map_err(|_| EnrolledReadbackError::Envelope)?;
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
        .map_err(|_| Content(ReadbackError::Failed))?;
    let mut media = FlacStream::default();
    let mut pages = Vec::with_capacity(geometry.pages() as usize);
    for index in 0..geometry.chunks() {
        let (length, _) = geometry.chunk(index).ok_or(Inventory)?;
        let mut sealed = vec![0; length as usize];
        parts.fill(&mut sealed).await?;
        let digest = Sha256::digest(&sealed).into();
        let plaintext = reader
            .open_chunk_with_precheck(u64::from(index), sealed, |_| Ok(()))
            .map_err(|_| Content(ReadbackError::Failed))?;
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
mod tests {
    use super::*;
    use crate::{media_envelope::wrap_session_file_key, origin_sealer::OriginSealer};
    use std::io;

    struct Body<'a>(&'a [u8]);

    impl ReadbackBody for Body<'_> {
        async fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            io::Read::read(&mut self.0, dst)
        }
    }

    #[tokio::test]
    async fn enrolls_only_committed_ciphertext_and_verified_flac() {
        let plain =
            include_bytes!("../../../../fixtures/synthetic-flac/private-staging/tone-a.flac");
        let len = plain.len() as u64;
        let ids: [[u8; 16]; 7] = std::array::from_fn(|i| {
            let mut id = [i as u8 + 1; 16];
            id[6] = 0x40;
            id[8] = 0x80;
            id
        });
        let [root_version, environment, library, object, generation, provider, map_id] = ids;
        let mut sealer = OriginSealer::new(len).unwrap();
        let context = EnvelopeContext {
            identities: [
                root_version,
                environment,
                library,
                object,
                generation,
                provider,
            ],
            plaintext_len: len,
            header: sealer.header().to_bytes(),
        };
        let root = [42; 32];
        let record = wrap_session_file_key(&root, &context, sealer.key()).unwrap();
        let mut wire = context.header.to_vec();
        for input in plain.chunks(65_536) {
            wire.extend(sealer.seal_chunk(input).unwrap().bytes);
        }
        let sums: Vec<[u8; 32]> = wire
            .chunks(CIPHERTEXT_PART_BYTES as usize)
            .map(|part| Sha256::digest(part).into())
            .collect();
        let claimed = Sha256::digest(plain).into();
        let object_key = format!(
            "media/{}/{}",
            compact_uuid(&object),
            compact_uuid(&generation)
        );
        let source = |checksums, sha256| ProgrammaticReadback {
            bucket: "fixture-bucket",
            media: ReadbackPin {
                configuration: provider,
                object_key: &object_key,
                version: Some("fixture-version"),
            },
            map_id,
            plaintext_sha256: sha256,
            part_checksums: checksums,
        };
        let envelope = || EnrolledEnvelope {
            authorized_root: &root,
            context: &context,
            trusted_record: &record,
            retained_record: &record,
        };
        let open = async |pin: ReadbackPin<'_>| {
            Ok(ReadbackResponse {
                configuration: pin.configuration,
                object_key: pin.object_key.to_owned(),
                version: pin.version.map(str::to_owned),
                status: 200,
                content_length: Some(wire.len() as u64),
                has_content_range: false,
                has_content_encoding: false,
                body: Body(&wire),
            })
        };
        let result = enroll_programmatic(source(&sums, &claimed), envelope(), open)
            .await
            .unwrap();
        assert_eq!(result.manifest.plaintext_sha256(), &claimed);
        assert_eq!(
            result.pages.len(),
            DigestGeometry::new(len).unwrap().pages() as usize
        );
        let mut changed = sums.clone();
        changed[0][0] ^= 1;
        assert!(matches!(
            enroll_programmatic(source(&changed, &claimed), envelope(), open).await,
            Err(EnrolledReadbackError::Body(BodyReadbackError::Content(
                ReadbackError::Failed
            )))
        ));
        assert!(matches!(
            enroll_programmatic(source(&sums, &[9; 32]), envelope(), open).await,
            Err(EnrolledReadbackError::Body(BodyReadbackError::Content(
                ReadbackError::PlaintextDigest
            )))
        ));
    }
}
