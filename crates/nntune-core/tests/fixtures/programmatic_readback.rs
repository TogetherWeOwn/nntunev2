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
    let plain = include_bytes!("../../../../fixtures/synthetic-flac/private-staging/tone-a.flac");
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

    let no_read =
        async |_: ReadbackPin<'_>| -> Result<ReadbackResponse<Body<'static>>, BodyReadbackError> {
            panic!("untrusted enrollment inputs reached S3");
        };
    let extra = [sums[0], [0; 32]];
    for (configuration, key, version, checksums) in [
        (provider, object_key.as_str(), None, sums.as_slice()),
        (provider, object_key.as_str(), Some("null"), sums.as_slice()),
        (
            provider,
            object_key.as_str(),
            Some("fixture-version"),
            extra.as_slice(),
        ),
        (provider, object_key.as_str(), Some("fixture-version"), &[]),
        (
            object,
            object_key.as_str(),
            Some("fixture-version"),
            sums.as_slice(),
        ),
        (
            provider,
            "media/wrong",
            Some("fixture-version"),
            sums.as_slice(),
        ),
    ] {
        let mut invalid = source(checksums, &claimed);
        invalid.media = ReadbackPin {
            configuration,
            object_key: key,
            version,
        };
        assert!(matches!(
            enroll_programmatic(invalid, envelope(), no_read).await,
            Err(EnrolledReadbackError::Body(BodyReadbackError::Inventory))
        ));
    }
    let mut different = record;
    different[229] ^= 1;
    let mut detached = envelope();
    detached.retained_record = &different;
    assert!(matches!(
        enroll_programmatic(source(&sums, &claimed), detached, no_read).await,
        Err(EnrolledReadbackError::Envelope)
    ));
    let corrupted = EnrolledEnvelope {
        trusted_record: &different,
        retained_record: &different,
        ..envelope()
    };
    assert!(matches!(
        enroll_programmatic(source(&sums, &claimed), corrupted, no_read).await,
        Err(EnrolledReadbackError::Authentication)
    ));
}

#[tokio::test]
async fn a_chunk_crossing_parts_never_releases_bytes_from_an_invalid_part() {
    let width = CIPHERTEXT_PART_BYTES as usize;
    let mut wire = vec![1; width + 16];
    wire[width..].fill(2);
    let commitments = [
        <[u8; 32]>::from(Sha256::digest(&wire[..width])),
        <[u8; 32]>::from(Sha256::digest(&wire[width..])),
    ];
    let mut changed = wire.clone();
    changed[width] ^= 1;
    for (wire, valid) in [(&wire, true), (&changed, false)] {
        let mut parts = CheckedParts {
            body: Body(wire),
            commitments: commitments.iter(),
            remaining: wire.len() as u64,
            buffer: Vec::new(),
            position: 0,
        };
        parts.fill(&mut vec![0; width - 48]).await.unwrap();
        let mut crossing = [9; 64];
        let result = parts.fill(&mut crossing).await;
        assert_eq!(&crossing[..48], &[1; 48]);
        assert_eq!(&crossing[48..], &[if valid { 2 } else { 9 }; 16]);
        assert_eq!(
            result,
            if valid {
                Ok(())
            } else {
                Err(BodyReadbackError::Content(ReadbackError::Failed))
            }
        );
    }
}
