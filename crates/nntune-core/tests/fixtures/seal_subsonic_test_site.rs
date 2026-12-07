//! Seal disposable Subsonic test-site media with the production crypto primitives.

use nntune_core::{
    digest_enrollment::DigestEnrollment,
    media::PLAIN_CHUNK_SIZE,
    media_envelope::{wrap_scheme2, EnvelopeContext},
};
use std::{env, fs, path::PathBuf};

fn decode<const N: usize>(value: &str) -> [u8; N] {
    assert_eq!(value.len(), N * 2);
    std::array::from_fn(|i| u8::from_str_radix(&value[2 * i..2 * i + 2], 16).unwrap())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let input = PathBuf::from(args.next().expect("fixture file"));
    let output = PathBuf::from(args.next().expect("fixture output directory"));
    let mut ids = args.map(|id| decode::<16>(id.to_str().expect("compact UUID")));
    let identities = std::array::from_fn(|_| ids.next().expect("media identity"));
    let map = ids.next().expect("digest map identity");
    let root_version = ids.next().expect("root identity");
    assert!(ids.next().is_none());
    let root = decode::<32>(&env::var("TEST_SITE_MEDIA_ROOT")?);
    let plaintext = fs::read(input)?;
    assert_eq!(plaintext.len(), 177_175);
    let mut enrollment = DigestEnrollment::new(plaintext.len() as u64, identities, map)?;
    let header = enrollment.header().to_bytes();
    let [environment, library, object, generation, configuration] = identities;
    let context = EnvelopeContext {
        identities: [
            root_version,
            environment,
            library,
            object,
            generation,
            configuration,
        ],
        plaintext_len: plaintext.len() as u64,
        header,
    };
    fs::write(
        output.join("record"),
        wrap_scheme2(&root, &context, enrollment.key().expose_secret())
            .map_err(|_| std::io::Error::other("failed to wrap test-site media"))?,
    )?;
    let mut media = header.to_vec();
    for chunk in plaintext.chunks(PLAIN_CHUNK_SIZE as usize) {
        let sealed = enrollment.seal_chunk(chunk)?;
        media.extend_from_slice(&sealed.bytes);
        if let Some(page) = sealed.page {
            fs::write(output.join("page"), page)?;
        }
    }
    let manifest = enrollment.finish()?;
    let [page_hash] = manifest
        .candidate_page_hashes(&identities, plaintext.len() as u64, &map, &header)
        .expect("generated fixture must match the enrollment")
    else {
        panic!("expected one digest page");
    };
    fs::write(output.join("page-hash"), page_hash)?;
    fs::write(output.join("media"), media)?;
    Ok(())
}
