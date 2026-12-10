use nntune_piece::PublicKey;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::Fault;

const LABEL: &[u8] = b"nntune-engine-key-v1";

/// A play's ephemeral key pair. The secret never leaves wasm memory.
pub struct Pending {
    pub(crate) secret: Zeroizing<[u8; 32]>,
    pub(crate) public: PublicKey,
}

impl Pending {
    /// A key pair for a known secret, for fixtures. Real plays use [`Identity::begin`].
    pub fn from_secret(secret: [u8; 32]) -> Result<Self, Fault> {
        let public = PublicKey::from_secret(&secret).map_err(|_| Fault::Auth)?;
        Ok(Self {
            secret: Zeroizing::new(secret),
            public,
        })
    }

    pub fn public(&self) -> &PublicKey {
        &self.public
    }
}

/// The worklet has no `crypto`, so the page hands it fresh random bytes and
/// this mixes them with a counter. The counter keeps keys distinct even if the
/// page ever repeats a seed; it adds no secrecy beyond the seed.
#[derive(Default)]
pub struct Identity {
    counter: u64,
}

impl Identity {
    pub fn begin(&mut self, seed: &[u8; 32]) -> Result<Pending, Fault> {
        self.counter = self.counter.wrapping_add(1);
        // A random 256-bit value is zero or at least the group order with
        // probability about 2^-32, so a retry is all the rejection needed.
        for attempt in 0u32..16 {
            let mut hasher = Sha256::new();
            hasher.update(LABEL);
            hasher.update(seed);
            hasher.update(self.counter.to_be_bytes());
            hasher.update(attempt.to_be_bytes());
            let secret: Zeroizing<[u8; 32]> = Zeroizing::new(hasher.finalize().into());
            if let Ok(public) = PublicKey::from_secret(&secret) {
                return Ok(Pending { secret, public });
            }
        }
        Err(Fault::Auth)
    }
}
