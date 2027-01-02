use futures_util::stream::{self, Stream, StreamExt};
use nntune_core::flac_import::FlacImporter;
use sha2::{Digest, Sha256};

use super::fixtures::block_on;
use super::pull::{held_to, hex};
use super::stored_import::{import, stored_digest, stored_flac, UNREADABLE_TAGS};
use super::VerifiedFile;

const TONE_A: &[u8] =
    include_bytes!("../../../../fixtures/synthetic-flac/private-staging/tone-a.flac");

fn heard(bytes: &[u8]) -> VerifiedFile {
    VerifiedFile {
        bytes: bytes.len() as u64,
        sha256: hex(&Sha256::digest(bytes)),
    }
}

fn split(bytes: &[u8], size: usize) -> impl Stream<Item = Result<Vec<u8>, ()>> {
    let parts: Vec<_> = bytes.chunks(size).map(|c| Ok(c.to_vec())).collect();
    stream::iter(parts)
}

#[test]
fn the_stored_flac_decodes_to_the_heard_audio_at_every_chunk_split() {
    let tone = heard(TONE_A);
    let first = block_on(import(split(TONE_A, 7), &tone)).unwrap();
    for size in [1, 3, 4096, TONE_A.len()] {
        let plan = &first.storage;
        let digest = block_on(stored_digest(held_to(split(TONE_A, size), &tone), plan)).unwrap();
        let body = stored_flac(held_to(split(TONE_A, size), &tone), plan, digest);
        let parts: Vec<_> = block_on(body.collect::<Vec<_>>());
        let stored = parts
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .concat();
        assert_eq!(
            (
                stored.len() as u64,
                <[u8; 32]>::from(Sha256::digest(&stored))
            ),
            (digest.bytes, digest.sha256)
        );
        let mut again = FlacImporter::new();
        again.push(&stored).unwrap();
        let again = again.finish().unwrap();
        assert_eq!(again.audio, first.audio, "split {size}");
        assert_eq!(again.storage.preamble(), plan.preamble());
    }
}

#[test]
fn a_file_whose_tags_dont_read_is_refused_for_its_tags_not_its_audio() {
    let refused = |bytes: &[u8]| {
        let error = block_on(import(split(bytes, 4096), &heard(bytes))).err();
        error.map(|e| (e.code, e.retryable))
    };
    // The vendor string is no longer UTF-8; the audio is untouched.
    let mut vendor = TONE_A.to_vec();
    assert_eq!(&vendor[50..56], b"ffmpeg");
    vendor[50] = 0xff;
    assert_eq!(refused(&vendor), Some((UNREADABLE_TAGS, false)));
    let mut damaged = TONE_A.to_vec();
    let middle = damaged.len() / 2;
    damaged[middle] ^= 0xff;
    assert_eq!(refused(&damaged), Some(("fulfilment_invalid_flac", false)));
}

#[test]
fn a_third_pass_that_is_not_the_digested_audio_ends_in_an_error() {
    let tone = heard(TONE_A);
    let first = block_on(import(split(TONE_A, 4096), &tone)).unwrap();
    let plan = &first.storage;
    let digest = block_on(stored_digest(split(TONE_A, 4096), plan)).unwrap();
    let audio = plan.source_audio();
    // Bytes in the audio frames, and bytes before them, which only the held
    // download refuses.
    for at in [audio.start as usize + 100, audio.end as usize - 1, 10] {
        let mut changed = TONE_A.to_vec();
        changed[at] ^= 1;
        for held in [false, true] {
            let body = split(&changed, 4096);
            let read: Vec<_> = match held {
                true => block_on(stored_flac(held_to(body, &tone), plan, digest).collect()),
                false => block_on(stored_flac(body, plan, digest).collect()),
            };
            let refused = read.last() == Some(&Err(()));
            let in_audio = audio.contains(&(at as u64));
            assert!(refused == (held || in_audio), "byte {at}, held {held}");
        }
    }
}
