//! Bounded new-upload sealer. Digests are trusted only when retained from this
//! origin; this module does not publish, persist, or authenticate a digest map.

use crate::media::{self, FileKey, Header, Profile, Sealer, NONCE_SIZE, PLAIN_CHUNK_SIZE};
use crate::rng::{FillRandom, SystemRng};
use sha2::{Digest, Sha256};

/// Maximum plaintext length for the new digest-map format (not a legacy read limit).
pub const MAX_NEW_PLAINTEXT: u64 = 1 << 33;

/// One exact ciphertext-and-tag chunk and its origin digest (header excluded).
pub struct SealedChunk {
    pub bytes: Vec<u8>,
    pub digest: [u8; 32],
    pub final_chunk: bool,
}

/// A single-use sequential lifecycle. Drop and start fresh after any error or
/// lost state; never reconstruct an occupied stream position using the same key.
pub struct OriginSealer {
    key: FileKey,
    sealer: Sealer,
    remaining: u64,
    failed: bool,
}

impl OriginSealer {
    /// Reject empty or oversized new inputs before drawing any key material.
    pub fn new(plaintext_len: u64) -> crate::Result<Self> {
        Self::with_rng(plaintext_len, &mut SystemRng)
    }

    fn with_rng<R: FillRandom>(plaintext_len: u64, rng: &mut R) -> crate::Result<Self> {
        validate_length(plaintext_len)?;
        let key = FileKey::generate(rng)?;
        let sealer = Sealer::random(&Profile::nntune(), &key, rng)?;
        Ok(Self::with_sealer(plaintext_len, key, sealer))
    }

    /// Start client sealing with a FileKey and header from the same fresh
    /// session. Invoke once per issuance. On a retry use retained ciphertext.
    pub fn from_session(plaintext_len: u64, key: FileKey, header: Header) -> crate::Result<Self> {
        validate_length(plaintext_len)?;
        let sealer = Sealer::random(&Profile::nntune(), &key, &mut SessionNonce(header.nonce))?;
        if sealer.header() != header {
            return Err(crate::Error::Malformed(
                "invalid session media header".into(),
            ));
        }
        Ok(Self::with_sealer(plaintext_len, key, sealer))
    }

    fn with_sealer(plaintext_len: u64, key: FileKey, sealer: Sealer) -> Self {
        Self {
            key,
            sealer,
            remaining: plaintext_len,
            failed: false,
        }
    }

    /// For trusted wrapping only; key bytes must never be logged or persisted raw.
    pub fn key(&self) -> &FileKey {
        &self.key
    }

    /// Consume the sealer to deliver its key to the client that will seal.
    pub fn into_file_key(self) -> FileKey {
        self.key
    }

    pub fn header(&self) -> Header {
        self.sealer.header()
    }

    /// Accept exactly the next full chunk or the exact remaining final chunk.
    /// Any invalid call permanently fences this lifecycle.
    pub fn seal_chunk(&mut self, plaintext: &[u8]) -> crate::Result<SealedChunk> {
        let expected = self.remaining.min(PLAIN_CHUNK_SIZE);
        if self.failed || expected == 0 || u64::try_from(plaintext.len()).ok() != Some(expected) {
            self.failed = true;
            return Err(crate::Error::Malformed(
                "invalid origin chunk length or state".into(),
            ));
        }
        let final_chunk = self.remaining == expected;
        let bytes = match self.sealer.seal_chunk(plaintext, final_chunk) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.failed = true;
                return Err(error);
            }
        };
        self.remaining -= expected;
        let digest = Sha256::digest(&bytes).into();
        Ok(SealedChunk {
            bytes,
            digest,
            final_chunk,
        })
    }
}

fn validate_length(plaintext_len: u64) -> crate::Result<()> {
    if !(1..=MAX_NEW_PLAINTEXT).contains(&plaintext_len)
        || media::ciphertext_size(plaintext_len).is_none()
    {
        return Err(crate::Error::Malformed("invalid new media length".into()));
    }
    Ok(())
}

struct SessionNonce([u8; NONCE_SIZE]);

impl FillRandom for SessionNonce {
    fn fill_bytes(&mut self, dest: &mut [u8]) -> crate::Result<()> {
        dest.copy_from_slice(&self.0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(u8);
    impl FillRandom for Fixed {
        fn fill_bytes(&mut self, dest: &mut [u8]) -> crate::Result<()> {
            dest.fill(self.0);
            self.0 += 1;
            Ok(())
        }
    }

    #[test]
    fn origin_matches_pinned_sealer_and_hashes_emitted_chunks() {
        for len in [1, 65535, 65536, 65537, 131072] {
            let input = vec![0x42; len];
            let mut origin = OriginSealer::with_rng(len as u64, &mut Fixed(3)).unwrap();
            let key = FileKey::generate(&mut Fixed(3)).unwrap();
            let mut rng = Fixed(4);
            let mut reference = Sealer::random(&Profile::nntune(), &key, &mut rng).unwrap();
            assert_eq!(origin.header(), reference.header());
            let count = input.chunks(65536).len();
            for (i, chunk) in input.chunks(65536).enumerate() {
                let sealed = origin.seal_chunk(chunk).unwrap();
                assert_eq!(sealed.final_chunk, i + 1 == count);
                assert_eq!(
                    sealed.bytes,
                    reference.seal_chunk(chunk, sealed.final_chunk).unwrap()
                );
                assert_eq!(
                    sealed.digest,
                    <[u8; 32]>::from(Sha256::digest(&sealed.bytes))
                );
            }
            assert!(origin.seal_chunk(&[]).is_err());
        }
    }

    #[test]
    fn approved_wire_vectors_match_client_session_sealing() {
        let vectors = include_str!("media_envelope_vectors.txt");
        let key = || FileKey::from_bytes(std::array::from_fn(|i| i as u8));
        let nonce: [u8; 16] = std::array::from_fn(|i| 0xa0 + i as u8);
        let header = Sealer::random(&Profile::nntune(), &key(), &mut SessionNonce(nonce))
            .unwrap()
            .header();
        let mut rows = vectors
            .lines()
            .filter_map(|row| row.strip_prefix("payload "));
        for size in [1, 65_535, 65_536, 65_537] {
            let row: Vec<_> = rows.next().unwrap().split(' ').collect();
            let [declared, length, expected] = row.as_slice() else {
                panic!("invalid payload vector");
            };
            assert_eq!(declared.parse::<usize>().unwrap(), size);
            let plain: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let mut origin = OriginSealer::from_session(size as u64, key(), header).unwrap();
            let mut wire = header.to_bytes().to_vec();
            for chunk in plain.chunks(65536) {
                wire.extend(origin.seal_chunk(chunk).unwrap().bytes);
            }
            let actual: String = media::ContentIdentity::of(&wire)
                .digest()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            assert_eq!(wire.len(), length.parse::<usize>().unwrap());
            assert_eq!(&actual, expected);
        }
        assert!(rows.next().is_none());
        assert!(OriginSealer::from_session(1, FileKey::from_bytes([3; 32]), header).is_err());
        assert!(OriginSealer::from_session(0, key(), header).is_err());
    }

    #[test]
    fn entropy_failure_aborts_without_a_sealer() {
        struct FailOn(usize);
        impl FillRandom for FailOn {
            fn fill_bytes(&mut self, dest: &mut [u8]) -> crate::Result<()> {
                if self.0 == 0 {
                    return Err(crate::Error::Malformed("entropy failure".into()));
                }
                self.0 -= 1;
                dest.fill(7);
                Ok(())
            }
        }
        for draw in 0..2 {
            assert!(OriginSealer::with_rng(1, &mut FailOn(draw)).is_err());
        }
    }

    #[test]
    fn rejects_invalid_lengths_and_fences_invalid_chunk() {
        assert!(OriginSealer::with_rng(0, &mut Fixed(0)).is_err());
        assert!(OriginSealer::with_rng(MAX_NEW_PLAINTEXT + 1, &mut Fixed(0)).is_err());
        assert!(OriginSealer::with_rng(MAX_NEW_PLAINTEXT, &mut Fixed(0)).is_ok());
        let mut origin = OriginSealer::with_rng(65537, &mut Fixed(0)).unwrap();
        assert!(origin.seal_chunk(&[0]).is_err());
        assert!(origin.seal_chunk(&vec![0; 65536]).is_err());
    }
}
